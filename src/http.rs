use crate::body::{ReceivedRequest, read_request_body};
use crate::config::is_valid_splash_alias_name;
use crate::error::ApiError;
use crate::manager::{Lease, Manager, MetricsPatch, QueueKind};
use crate::shutdown::{ShutdownPhase, shutting_down_error, wait_for_forced};
use crate::transform::{JsonModelRewriter, ResponseObserver, SseLineRewriter};
use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Query, State};
use axum::http::header::{
    ACCEPT, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, HeaderName, HeaderValue,
};
use axum::http::{HeaderMap, Method, Request, Response, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::routing::any;
use bytes::Bytes;
use futures_util::Stream;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Instant;
use tokio::sync::watch;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "proxy-connection",
];

/// Client request headers that Freeside forwards to Splash.
///
/// Splash 1.9.1 reads only these client-supplied headers on its API routes:
/// `Content-Type` (validated as JSON) and `Content-Encoding` (only absent or
/// `identity` is accepted; anything else yields 415). All other client
/// headers are ignored by Splash or are unsafe to forward (`Host`, `Origin`,
/// `Cookie`, credentials, forwarding headers, hop-by-hop headers, etc.).
/// See `docs/header-forwarding.md` for the full rationale.
pub(crate) const FORWARDED_CLIENT_HEADERS: &[&str] = &["content-type", "content-encoding"];

/// Build the exact set of headers Freeside attaches to an upstream Splash
/// request.
///
/// This is the single place that decides request-header forwarding:
///
/// - Only names in [`FORWARDED_CLIENT_HEADERS`] are copied from the client.
///   Each is forwarded only when the client sent exactly one header field.
///   Duplicate `Content-Type`/`Content-Encoding` fields are omitted entirely
///   rather than forwarding an ambiguous or combined value (Splash requires
///   at most one of each).
/// - `Content-Length` is always generated from `body_len`, the exact final
///   (possibly rewritten/spooled) body length, never taken from the client.
/// - `Authorization: Bearer <api_key>` is generated only when Freeside has an
///   internal `splash.apiKey` configured. Client `Authorization`/`x-api-key`
///   are never copied.
/// - `Host` is intentionally not set here; reqwest derives it from the
///   loopback upstream URL. Reqwest also adds its built-in default
///   `Accept: */*`; a client `Accept` header is never copied.
pub(crate) fn build_upstream_headers(
    client_headers: &HeaderMap,
    body_len: usize,
    api_key: Option<&str>,
) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for name in FORWARDED_CLIENT_HEADERS {
        let mut values = client_headers.get_all(*name).iter();
        if let (Some(value), None) = (values.next(), values.next()) {
            headers.insert(HeaderName::from_static(name), value.clone());
        }
    }
    if let Ok(value) = HeaderValue::from_str(&body_len.to_string()) {
        headers.insert(CONTENT_LENGTH, value);
    }
    if let Some(key) = api_key
        && let Ok(value) = HeaderValue::from_str(&format!("Bearer {key}"))
    {
        headers.insert(axum::http::header::AUTHORIZATION, value);
    }
    headers
}

pub struct AppState {
    pub manager: Arc<Manager>,
    pub require_allowlist: bool,
    pub allow_control: bool,
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .fallback(any(handle))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            allowlist_middleware,
        ))
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

async fn allowlist_middleware(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    req: Request<Body>,
    next: Next,
) -> Response<Body> {
    if state.require_allowlist
        && !state
            .manager
            .cfg
            .wireguard
            .allowed
            .iter()
            .any(|c| c.contains(addr.ip()))
    {
        return ApiError::new(403, "forbidden", "source address is not allowed").into_response();
    }
    next.run(req).await
}

async fn security_headers(req: Request<Body>, next: Next) -> Response<Body> {
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers
        .entry("x-content-type-options")
        .or_insert(HeaderValue::from_static("nosniff"));
    headers
        .entry("referrer-policy")
        .or_insert(HeaderValue::from_static("no-referrer"));
    headers.entry("content-security-policy").or_insert(HeaderValue::from_static(
        "default-src 'self'; connect-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; frame-ancestors 'none'",
    ));
    headers
        .entry("x-frame-options")
        .or_insert(HeaderValue::from_static("DENY"));
    if !headers.contains_key(CACHE_CONTROL) {
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    res
}

fn json_response(status: StatusCode, value: Value) -> Response<Body> {
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    let mut res = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/json; charset=utf-8")
        .header(CONTENT_LENGTH, body.len().to_string())
        .body(Body::from(body))
        .unwrap();
    res.headers_mut().insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    res
}

fn has_action_header(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get("x-freeside-action")
        .and_then(|v| v.to_str().ok())
        .map(|action| action == expected)
        .unwrap_or(false)
}

async fn read_control_payload(
    body: Body,
    limit: usize,
    shutdown: watch::Receiver<ShutdownPhase>,
) -> Result<Value, ApiError> {
    let body_bytes = read_request_body(body, limit, false, shutdown)
        .await?
        .into_bytes()
        .await?;
    if body_bytes.is_empty() {
        Ok(json!({}))
    } else {
        serde_json::from_slice(&body_bytes)
            .map_err(|_| ApiError::new(400, "invalid_request_error", "invalid JSON body"))
    }
}

fn control_model_name(payload: &Value, default_name: &str) -> String {
    payload
        .get("model")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_name.to_string())
}

fn normalize_stats_range(value: Option<&String>) -> String {
    match value.map(|s| s.as_str()) {
        Some("day") => "day".into(),
        Some("week") => "week".into(),
        Some("month") => "month".into(),
        _ => "all".into(),
    }
}

async fn handle(
    State(state): State<Arc<AppState>>,
    ConnectInfo(_addr): ConnectInfo<SocketAddr>,
    req: Request<Body>,
) -> Response<Body> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let headers = req.headers().clone();
    let query: HashMap<String, String> = Query::<HashMap<String, String>>::try_from_uri(&uri)
        .map(|q| q.0)
        .unwrap_or_default();
    let path = uri.path().to_string();
    let manager = state.manager.clone();
    let allow_control = state.allow_control;
    let started = Instant::now();
    match handle_inner(
        manager.clone(),
        allow_control,
        method.clone(),
        uri,
        path.clone(),
        headers,
        query,
        req.into_body(),
        _addr,
    )
    .await
    {
        Ok(res) => res,
        Err(err) => {
            // Errors detected while forwarding already finish their request
            // record inside the handler; log all other rejections here.
            let already_logged = matches!(
                err.code.as_deref(),
                Some("upstream_unavailable" | "upstream_error")
            );
            if !already_logged {
                let duration_ms = started.elapsed().as_millis() as u64;
                let error_code = err.code.clone();
                let status = err.status;
                let message = format!("{} {} -> - ({status}, {duration_ms} ms)", method, path);
                manager.logger.event(
                    "info",
                    "request.finish",
                    &message,
                    crate::logger::Logger::with_fields(vec![
                        ("requestId", json!(null)),
                        ("method", json!(method.as_str())),
                        ("path", json!(path)),
                        ("model", json!(null)),
                        ("upstreamModel", json!(null)),
                        ("statusCode", json!(status)),
                        ("outcome", json!("error")),
                        ("errorCode", json!(error_code)),
                        ("streaming", json!(false)),
                        ("durationMs", json!(duration_ms)),
                        ("queueWaitMs", json!(null)),
                    ]),
                );
                manager.logger.warn(
                    "request.error",
                    &format!("{} {} -> -: {}", method, path, err.message),
                    crate::logger::Logger::with_fields(vec![
                        ("requestId", json!(null)),
                        ("method", json!(method.as_str())),
                        ("path", json!(path)),
                        ("model", json!(null)),
                        ("statusCode", json!(status)),
                        ("errorCode", json!(error_code)),
                        ("error", json!(err.message)),
                    ]),
                );
            }
            err.into_response()
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_inner(
    manager: Arc<Manager>,
    allow_control: bool,
    method: Method,
    uri: Uri,
    path: String,
    headers: HeaderMap,
    query: HashMap<String, String>,
    body: Body,
    addr: SocketAddr,
) -> Result<Response<Body>, ApiError> {
    let cfg = manager.cfg.clone();
    let is_get = method == Method::GET || method == Method::HEAD;

    if path == "/health" && is_get {
        let (ready_info, phase) = {
            let (ready, phase, _model) = manager.ready_info().await;
            (ready, phase)
        };
        let status = if phase == "shutting_down" {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::OK
        };
        return Ok(json_response(
            status,
            json!({
                "status": if status == StatusCode::OK { "ok" } else { "shutting_down" },
                "proxy": "freeside",
                "version": VERSION,
                "ready": ready_info,
            }),
        ));
    }

    if path == "/ready" && is_get {
        let (ready, phase, model) = manager.ready_info().await;
        let status = if ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        };
        return Ok(json_response(
            status,
            json!({
                "status": if ready { "ready".to_string() } else { phase },
                "model": model,
            }),
        ));
    }

    if matches!(
        path.as_str(),
        "/favicon.svg" | "/apple-touch-icon.svg" | "/app-icon.svg"
    ) && is_get
    {
        let icon = include_bytes!("../app-icon.svg");
        return Ok(Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "image/svg+xml; charset=utf-8")
            .header(CONTENT_LENGTH, icon.len().to_string())
            .header(CACHE_CONTROL, "public, max-age=86400")
            .body(Body::from(icon.to_vec()))
            .unwrap());
    }

    if (path == "/status" || path == "/status/" || path == "/") && method == Method::GET {
        let format = query.get("format").map(|s| s.as_str());
        let accept = headers
            .get(ACCEPT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        let wants_html =
            format == Some("html") || (format != Some("json") && accept.contains("text/html"));
        if wants_html {
            let html = include_str!("status.html");
            return Ok(Response::builder()
                .status(StatusCode::OK)
                .header(CONTENT_TYPE, "text/html; charset=utf-8")
                .header(CONTENT_LENGTH, html.len().to_string())
                .header(CACHE_CONTROL, "no-store")
                .body(Body::from(html))
                .unwrap());
        }
        let range = normalize_stats_range(query.get("range"));
        let mut snap = manager.status_snapshot(&range).await;
        if let Some(proxy) = snap.get_mut("proxy").and_then(|v| v.as_object_mut()) {
            proxy.insert("controlEnabled".into(), json!(allow_control));
        }
        return Ok(json_response(StatusCode::OK, snap));
    }

    if path == "/v1/proxy/stats" && method == Method::GET {
        let range = normalize_stats_range(query.get("range"));
        let snap = manager.stats_snapshot(&range).await;
        return Ok(json_response(
            StatusCode::OK,
            json!({
                "session": snap.get("session").cloned().unwrap_or(Value::Null),
                "overall": snap.get("overall").cloned().unwrap_or(Value::Null),
            }),
        ));
    }

    if path == "/v1/proxy/log" && method == Method::GET {
        let after = query
            .get("after")
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(0) as u64;
        let limit = query
            .get("limit")
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|v| *v > 0)
            .map(|v| (v as usize).min(20_000))
            .unwrap_or(5000);
        let snap = manager.splash_log_snapshot(after, limit).await;
        return Ok(json_response(StatusCode::OK, snap));
    }

    if path == "/v1/models" && method == Method::GET {
        let entries = manager.model_entries_for_http().await;
        return Ok(json_response(
            StatusCode::OK,
            json!({"object": "list", "data": entries}),
        ));
    }

    if let Some(raw) = path.strip_prefix("/v1/models/")
        && method == Method::GET
    {
        let decoded = percent_decode(raw);
        let Some(model_key) = cfg.resolve(&decoded).or_else(|| cfg.resolve(raw)) else {
            return Err(ApiError::new(
                404,
                "model_not_found",
                format!("model '{decoded}' is not configured in freeside"),
            ));
        };
        let entries = manager.model_entries_for_http().await;
        let entry = entries
            .iter()
            .find(|e| {
                e.get("id").and_then(|v| v.as_str()) == Some(decoded.as_str())
                    || e.get("id").and_then(|v| v.as_str()) == Some(raw)
            })
            .or_else(|| {
                entries.iter().find(|e| {
                    e.get("id").and_then(|v| v.as_str())
                        == Some(cfg.models[model_key].name.as_str())
                })
            })
            .cloned()
            .unwrap_or(Value::Null);
        return Ok(json_response(StatusCode::OK, entry));
    }

    if path == "/v1/proxy/download" && method == Method::POST {
        if !allow_control {
            return Err(ApiError::new(
                403,
                "forbidden",
                "model downloads are disabled on this listener",
            ));
        }
        // A custom header cannot be sent by a cross-origin HTML form and
        // forces a CORS preflight, which this server never allows.
        if !has_action_header(&headers, "download") {
            return Err(ApiError::new(
                403,
                "forbidden",
                "missing X-Freeside-Action header",
            ));
        }
        let limit = cfg.max_body_bytes.min(1024 * 1024);
        let payload = read_control_payload(body, limit, manager.subscribe_shutdown()).await?;
        let requested = control_model_name(&payload, &cfg.models[cfg.default_model].name);
        let Some(model_key) = cfg.resolve(&requested) else {
            return Err(ApiError::model_not_found(&requested));
        };
        let result = manager.start_download(model_key).await?;
        return Ok(json_response(StatusCode::ACCEPTED, result));
    }

    if path == "/v1/proxy/download/cancel" && method == Method::POST {
        if !allow_control {
            return Err(ApiError::new(
                403,
                "forbidden",
                "model downloads are disabled on this listener",
            ));
        }
        if !has_action_header(&headers, "cancel") {
            return Err(ApiError::new(
                403,
                "forbidden",
                "missing X-Freeside-Action header",
            ));
        }
        let limit = cfg.max_body_bytes.min(1024 * 1024);
        let payload = read_control_payload(body, limit, manager.subscribe_shutdown()).await?;
        let requested = control_model_name(&payload, &cfg.models[cfg.default_model].name);
        let Some(model_key) = cfg.resolve(&requested) else {
            return Err(ApiError::model_not_found(&requested));
        };
        let result = manager.cancel_download(model_key).await?;
        return Ok(json_response(StatusCode::ACCEPTED, result));
    }

    if path == "/v1/proxy/switch" && method == Method::POST {
        if !allow_control {
            return Err(ApiError::new(
                403,
                "forbidden",
                "model control is disabled on this listener",
            ));
        }
        if !has_action_header(&headers, "switch") {
            return Err(ApiError::new(
                403,
                "forbidden",
                "missing X-Freeside-Action header",
            ));
        }
        let limit = cfg.max_body_bytes.min(1024 * 1024);
        let payload = read_control_payload(body, limit, manager.subscribe_shutdown()).await?;
        let requested = control_model_name(&payload, &cfg.models[cfg.default_model].name);
        let Some(model_key) = cfg.resolve(&requested) else {
            return Err(ApiError::model_not_found(&requested));
        };
        let grant = manager.acquire(model_key, QueueKind::Switch).await?;
        drop(grant.lease);
        let model = &cfg.models[model_key];
        return Ok(json_response(
            StatusCode::OK,
            json!({
                "object": "proxy.switch",
                "model": model.name,
                "upstreamModel": model.id,
                "previousModel": grant.previous_model,
                "phase": manager.phase().await.as_str(),
            }),
        ));
    }

    // Explicit API routes (OpenAI). Everything else is 404.
    let is_generation = method == Method::POST
        && matches!(
            path.as_str(),
            "/v1/chat/completions" | "/v1/completions" | "/v1/responses"
        );
    let is_response_id = path
        .strip_prefix("/v1/responses/")
        .map(|id| !id.is_empty() && !id.contains('/'))
        .unwrap_or(false)
        && (method == Method::GET || method == Method::DELETE);
    if !is_generation && !is_response_id {
        return Err(ApiError::new(
            404,
            "not_found",
            format!("route not found: {} {}", method, path),
        ));
    }

    let received = Instant::now();
    if manager.shutdown_phase().is_shutting_down() {
        return Err(shutting_down_error());
    }
    let content_type = header_str(&headers, "content-type")
        .unwrap_or("")
        .to_lowercase();
    if let Some(declared) = headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        && declared > cfg.max_body_bytes as u64
    {
        return Err(ApiError::body_too_large(cfg.max_body_bytes));
    }
    let received_body = read_request_body(
        body,
        cfg.max_body_bytes,
        content_type.contains("json"),
        manager.subscribe_shutdown(),
    )
    .await?;
    let requested_model = received_body.scan.model.clone();
    let streaming_body = received_body.scan.stream;
    let estimated_prompt_tokens = received_body.scan.estimated_prompt_tokens;

    let mut response_model_name: Option<String> = None;
    let mut request_rewrite: Option<String> = None;
    let model_key;
    if let Some(requested) = &requested_model {
        let Some(key) = cfg.resolve(requested) else {
            let available = cfg
                .models
                .iter()
                .map(|m| {
                    if m.aliases.is_empty() {
                        m.name.clone()
                    } else {
                        format!("{} (Aliase: {})", m.name, m.aliases.join(", "))
                    }
                })
                .collect::<Vec<_>>()
                .join("; ");
            return Err(ApiError::new(
                404,
                "model_not_found",
                format!(
                    "model '{requested}' is not configured in freeside; available models: {available}"
                ),
            ));
        };
        model_key = key;
        response_model_name = Some(requested.clone());
        if !is_valid_splash_alias_name(requested) {
            request_rewrite = Some(cfg.models[key].id.clone());
        }
    } else {
        let current = {
            // current model if available, otherwise default
            let inner_phase = manager.phase().await;
            let _ = inner_phase;
            let (_, _, model) = manager.ready_info().await;
            model
                .and_then(|name| cfg.resolve(&name))
                .unwrap_or(cfg.default_model)
        };
        model_key = current;
    }

    if let Some(err) = manager.model_unavailable_error(model_key).await {
        return Err(err);
    }

    let streaming = streaming_body || content_type.contains("text/event-stream");

    let grant = manager.acquire(model_key, QueueKind::Request).await?;
    let lease = grant
        .lease
        .ok_or_else(|| ApiError::new(500, "internal_error", "missing request lease"))?;
    let queue_wait_ms = received.elapsed().as_millis() as f64;
    if queue_wait_ms >= 5.0 {
        manager.logger.event(
            "info",
            "queue.wait",
            &format!(
                "{} {} waited {} ms for {}",
                method, path, queue_wait_ms as u64, cfg.models[model_key].name
            ),
            crate::logger::Logger::with_fields(vec![
                ("method", json!(method.as_str())),
                ("path", json!(path)),
                ("model", json!(cfg.models[model_key].name)),
                ("waitMs", json!(queue_wait_ms)),
            ]),
        );
    }

    let upstream_model_id = cfg.models[model_key].id.clone();
    let request_id = manager
        .begin_request(
            method.as_str(),
            &path,
            &upstream_model_id,
            model_key,
            Some(addr.ip().to_string()),
            streaming,
            Some(queue_wait_ms),
            is_generation,
            estimated_prompt_tokens,
        )
        .await;

    let guard = FinishGuard::new(manager.clone(), request_id, None, true);
    forward(
        manager.clone(),
        &method,
        &uri,
        &headers,
        received_body,
        request_rewrite,
        model_key,
        response_model_name,
        request_id,
        lease,
        guard,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn forward(
    manager: Arc<Manager>,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: ReceivedRequest,
    request_rewrite: Option<String>,
    model_key: usize,
    response_model_name: Option<String>,
    request_id: u64,
    lease: Lease,
    mut guard: FinishGuard,
) -> Result<Response<Body>, ApiError> {
    let cfg = manager.cfg.clone();
    let upstream_model_id = cfg.models[model_key].id.clone();
    let (forward_body, body_len) = body.into_forward_body(request_rewrite.as_deref()).await?;
    let pq = uri.path_and_query().map(|v| v.as_str()).unwrap_or("/");
    let url = format!("http://127.0.0.1:{}{pq}", cfg.splash.port);
    let mut req_builder = manager
        .client
        .request(
            reqwest::Method::from_bytes(method.as_str().as_bytes())
                .map_err(|_| ApiError::new(400, "invalid_request_error", "invalid method"))?,
            url,
        )
        .body(forward_body);
    let upstream_headers = build_upstream_headers(headers, body_len, cfg.splash.api_key.as_deref());
    for (name, value) in upstream_headers.iter() {
        req_builder = req_builder.header(name, value);
    }

    let upstream_started = Instant::now();
    let response = tokio::select! {
        res = req_builder.send() => match res {
            Ok(r) => r,
            Err(e) => {
                let message = format!("Splash is not reachable: {e}");
                guard
                    .finish(
                        Some(503),
                        "error",
                        Some("upstream_unavailable".into()),
                        Some(message.clone()),
                    )
                    .await;
                return Err(ApiError::new(503, "upstream_unavailable", message));
            }
        },
        _ = manager.wait_forced() => {
            guard
                .finish(
                    Some(503),
                    "error",
                    Some("shutting_down".into()),
                    Some("freeside is shutting down".into()),
                )
                .await;
            return Err(shutting_down_error());
        }
    };

    let status = response.status();
    let status_code = status.as_u16();
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    let is_sse = content_type.contains("event-stream");
    let renaming = response_model_name
        .as_deref()
        .map(|n| n != upstream_model_id)
        .unwrap_or(false);

    let rewrite = if renaming {
        response_model_name.as_ref().and_then(|to| {
            if is_sse {
                Some(ResponseRewrite::Sse(SseLineRewriter::new(
                    &upstream_model_id,
                    to,
                )))
            } else if content_type.contains("json") {
                Some(ResponseRewrite::Json(JsonModelRewriter::replace_if_equals(
                    &upstream_model_id,
                    to,
                )))
            } else {
                None
            }
        })
    } else {
        None
    };

    let resp_headers = response.headers().clone();
    guard.set_status(status_code, status.is_success());
    let observer = ResponseObserver::new(manager.clone(), request_id, upstream_started, is_sse);
    let inner = response.bytes_stream();
    let shutdown = manager.subscribe_shutdown();
    let mut forced_rx = shutdown.clone();
    let forced_wait: Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(async move {
        wait_for_forced(&mut forced_rx).await;
    });
    let stream = ObservedStream {
        inner: Box::pin(inner),
        guard: Some(guard),
        observer: Some(observer),
        rewrite,
        lease: Some(lease),
        shutdown,
        forced_wait: Some(forced_wait),
        ended: false,
    };
    let mut res = Response::builder()
        .status(StatusCode::from_u16(status_code).unwrap_or(StatusCode::BAD_GATEWAY))
        .body(Body::from_stream(stream))
        .unwrap();
    copy_response_headers(&resp_headers, res.headers_mut(), None);
    Ok(res)
}

fn copy_response_headers(
    src: &reqwest::header::HeaderMap,
    dst: &mut HeaderMap,
    content_length: Option<usize>,
) {
    for (name, value) in src.iter() {
        let lower = name.as_str().to_lowercase();
        if HOP_BY_HOP.contains(&lower.as_str()) || lower == "content-length" {
            continue;
        }
        if let (Ok(hn), Ok(hv)) = (
            HeaderName::from_bytes(name.as_str().as_bytes()),
            HeaderValue::from_str(value.to_str().unwrap_or("")),
        ) {
            dst.insert(hn, hv);
        }
    }
    if let Some(len) = content_length
        && let Ok(v) = HeaderValue::from_str(&len.to_string())
    {
        dst.insert(CONTENT_LENGTH, v);
    }
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

struct FinishGuard {
    manager: Arc<Manager>,
    request_id: u64,
    status_code: Option<u16>,
    success: bool,
    finished: Arc<AtomicBool>,
}

impl FinishGuard {
    fn new(
        manager: Arc<Manager>,
        request_id: u64,
        status_code: Option<u16>,
        success: bool,
    ) -> Self {
        Self {
            manager,
            request_id,
            status_code,
            success,
            finished: Arc::new(AtomicBool::new(false)),
        }
    }

    fn set_status(&mut self, status_code: u16, success: bool) {
        self.status_code = Some(status_code);
        self.success = success;
    }

    fn complete(self, patch: MetricsPatch) {
        self.finished.store(true, Ordering::SeqCst);
        let mgr = self.manager.clone();
        let id = self.request_id;
        let status = self.status_code;
        let success = self.success;
        tokio::spawn(async move {
            if !patch.is_empty() {
                mgr.update_metrics(id, patch).await;
            }
            let outcome = if success { "ok" } else { "error" };
            mgr.finish_request(
                id,
                status,
                outcome,
                if success {
                    None
                } else {
                    Some("upstream_error".into())
                },
                None,
            )
            .await;
        });
    }

    fn abort_shutdown(self, patch: MetricsPatch) {
        self.finished.store(true, Ordering::SeqCst);
        let mgr = self.manager.clone();
        let id = self.request_id;
        let status = self.status_code;
        tokio::spawn(async move {
            if !patch.is_empty() {
                mgr.update_metrics(id, patch).await;
            }
            mgr.finish_request(
                id,
                status,
                "aborted",
                Some("shutting_down".into()),
                Some("freeside is shutting down".into()),
            )
            .await;
        });
    }

    async fn finish(
        self,
        status_code: Option<u16>,
        outcome: &str,
        error_code: Option<String>,
        error_message: Option<String>,
    ) {
        self.finished.store(true, Ordering::SeqCst);
        self.manager
            .finish_request(
                self.request_id,
                status_code,
                outcome,
                error_code,
                error_message,
            )
            .await;
    }
}

impl Drop for FinishGuard {
    fn drop(&mut self) {
        if self.finished.swap(true, Ordering::SeqCst) {
            return;
        }
        let mgr = self.manager.clone();
        let id = self.request_id;
        let status = self.status_code;
        tokio::spawn(async move {
            mgr.finish_request(
                id,
                status,
                "aborted",
                Some("client_aborted".into()),
                Some("client disconnected".into()),
            )
            .await;
        });
    }
}

impl MetricsPatch {
    pub(crate) fn is_empty(&self) -> bool {
        self.tokens_in.is_none()
            && self.tokens_out.is_none()
            && self.cached_tokens.is_none()
            && self.ttft_ms.is_none()
            && self.prefill_ms.is_none()
            && self.decode_ms.is_none()
            && self.decode_tok_per_sec.is_none()
    }
}

enum ResponseRewrite {
    Sse(SseLineRewriter),
    Json(JsonModelRewriter),
}

impl ResponseRewrite {
    fn feed(&mut self, chunk: &[u8], out: &mut Vec<u8>) {
        match self {
            ResponseRewrite::Sse(rw) => rw.feed(chunk, out),
            ResponseRewrite::Json(rw) => rw.feed(chunk, out),
        }
    }

    fn finish(&mut self, out: &mut Vec<u8>) {
        match self {
            ResponseRewrite::Sse(rw) => rw.finish(out),
            ResponseRewrite::Json(rw) => rw.finish(out),
        }
    }
}

struct ObservedStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    guard: Option<FinishGuard>,
    observer: Option<ResponseObserver>,
    rewrite: Option<ResponseRewrite>,
    lease: Option<Lease>,
    shutdown: watch::Receiver<ShutdownPhase>,
    forced_wait: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
    ended: bool,
}

impl ObservedStream {
    fn terminate_forced(&mut self) -> Poll<Option<Result<Bytes, reqwest::Error>>> {
        self.ended = true;
        let patch = self
            .observer
            .take()
            .map(|observer| observer.finish())
            .unwrap_or_default();
        if let Some(guard) = self.guard.take() {
            guard.abort_shutdown(patch);
        }
        self.lease.take();
        self.rewrite = None;
        self.forced_wait = None;
        Poll::Ready(None)
    }
}

impl Stream for ObservedStream {
    type Item = Result<Bytes, reqwest::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.ended {
            return Poll::Ready(None);
        }
        if this.shutdown.borrow().is_forced() {
            return this.terminate_forced();
        }
        if let Some(fut) = this.forced_wait.as_mut() {
            match fut.as_mut().poll(cx) {
                Poll::Ready(()) => {
                    this.forced_wait = None;
                    return this.terminate_forced();
                }
                Poll::Pending => {}
            }
        }
        loop {
            if this.ended {
                return Poll::Ready(None);
            }
            match this.inner.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(chunk))) => {
                    if let Some(observer) = this.observer.as_mut() {
                        observer.on_chunk(&chunk);
                    }
                    if let Some(rewrite) = this.rewrite.as_mut() {
                        let mut out = Vec::new();
                        rewrite.feed(&chunk, &mut out);
                        if out.is_empty() {
                            continue;
                        }
                        return Poll::Ready(Some(Ok(Bytes::from(out))));
                    }
                    return Poll::Ready(Some(Ok(chunk)));
                }
                Poll::Ready(Some(Err(e))) => {
                    this.ended = true;
                    this.lease.take();
                    if let Some(guard) = this.guard.take() {
                        drop(guard);
                    }
                    this.rewrite = None;
                    return Poll::Ready(Some(Err(e)));
                }
                Poll::Ready(None) => {
                    this.ended = true;
                    let mut tail = Vec::new();
                    if let Some(rewrite) = this.rewrite.as_mut() {
                        rewrite.finish(&mut tail);
                    }
                    let patch = this
                        .observer
                        .take()
                        .map(|observer| observer.finish())
                        .unwrap_or_default();
                    if let Some(guard) = this.guard.take() {
                        guard.complete(patch);
                    }
                    this.lease.take();
                    this.rewrite = None;
                    if !tail.is_empty() {
                        return Poll::Ready(Some(Ok(Bytes::from(tail))));
                    }
                    return Poll::Ready(None);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header_names(headers: &HeaderMap) -> Vec<String> {
        let mut names: Vec<String> = headers
            .keys()
            .map(|name| name.as_str().to_string())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn percent_decodes_model_ids() {
        assert_eq!(percent_decode("A%20Alias"), "A Alias");
        assert_eq!(percent_decode("plain"), "plain");
    }

    #[test]
    fn upstream_headers_forward_only_allowlisted_client_headers() {
        let mut client = HeaderMap::new();
        client.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        client.insert("content-encoding", HeaderValue::from_static("identity"));
        for (name, value) in [
            ("host", "client.example:8000"),
            ("content-length", "9999"),
            ("authorization", "Bearer client-key"),
            ("x-api-key", "client-x-key"),
            ("origin", "http://127.0.0.1:8000"),
            ("cookie", "session=secret"),
            ("referer", "http://127.0.0.1:8000/status"),
            ("user-agent", "client-agent"),
            ("accept", "application/json"),
            ("accept-encoding", "gzip"),
            ("x-forwarded-for", "203.0.113.9"),
            ("x-forwarded-host", "example.com"),
            ("forwarded", "for=203.0.113.9"),
            ("openai-organization", "org"),
            ("anthropic-version", "2023-06-01"),
            ("x-request-id", "abc"),
            ("connection", "keep-alive"),
            ("transfer-encoding", "chunked"),
            ("x-custom", "drop-me"),
        ] {
            client.insert(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_static(value),
            );
        }
        let upstream = build_upstream_headers(&client, 42, Some("internal-secret"));
        assert_eq!(
            header_names(&upstream),
            vec![
                "authorization",
                "content-encoding",
                "content-length",
                "content-type"
            ]
        );
        assert_eq!(upstream[CONTENT_TYPE], "application/json");
        assert_eq!(upstream["content-encoding"], "identity");
        assert_eq!(upstream[CONTENT_LENGTH], "42");
        assert_eq!(upstream["authorization"], "Bearer internal-secret");
        assert!(!upstream.contains_key("host"));
        assert!(!upstream.contains_key("x-api-key"));
    }

    #[test]
    fn upstream_headers_omit_internal_auth_without_configured_key() {
        let mut client = HeaderMap::new();
        client.insert("authorization", HeaderValue::from_static("Bearer client"));
        client.insert("x-api-key", HeaderValue::from_static("client-key"));
        let upstream = build_upstream_headers(&client, 0, None);
        assert_eq!(header_names(&upstream), vec!["content-length"]);
        assert_eq!(upstream[CONTENT_LENGTH], "0");
    }

    #[test]
    fn upstream_headers_drop_duplicate_content_type_and_encoding() {
        let mut client = HeaderMap::new();
        client.append(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        client.append(CONTENT_TYPE, HeaderValue::from_static("text/plain"));
        client.append("content-encoding", HeaderValue::from_static("identity"));
        client.append("content-encoding", HeaderValue::from_static("gzip"));
        let upstream = build_upstream_headers(&client, 7, None);
        assert_eq!(header_names(&upstream), vec!["content-length"]);
    }

    #[test]
    fn upstream_headers_keep_single_content_type_and_encoding_case_insensitively() {
        let mut client = HeaderMap::new();
        client.insert(
            HeaderName::from_bytes(b"Content-Type").unwrap(),
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
        client.insert(
            HeaderName::from_bytes(b"Content-Encoding").unwrap(),
            HeaderValue::from_static("identity"),
        );
        let upstream = build_upstream_headers(&client, 11, Some("key"));
        assert_eq!(upstream[CONTENT_TYPE], "application/json; charset=utf-8");
        assert_eq!(upstream["content-encoding"], "identity");
        assert_eq!(upstream[CONTENT_LENGTH], "11");
        assert_eq!(upstream["authorization"], "Bearer key");
    }
}
