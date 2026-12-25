use crate::config::is_valid_splash_alias_name;
use crate::error::ApiError;
use crate::manager::{Lease, Manager, MetricsPatch, QueueKind};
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
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Instant;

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
        let action = headers
            .get("x-freeside-action")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if action != "download" {
            return Err(ApiError::new(
                403,
                "forbidden",
                "missing X-Freeside-Action header",
            ));
        }
        let limit = cfg.max_body_bytes.min(1024 * 1024);
        let body_bytes = read_body(body, limit).await?;
        let payload: Value = if body_bytes.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&body_bytes)
                .map_err(|_| ApiError::new(400, "invalid_request_error", "invalid JSON body"))?
        };
        let requested = payload
            .get("model")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cfg.models[cfg.default_model].name.clone());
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
        let action = headers
            .get("x-freeside-action")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if action != "cancel" {
            return Err(ApiError::new(
                403,
                "forbidden",
                "missing X-Freeside-Action header",
            ));
        }
        let limit = cfg.max_body_bytes.min(1024 * 1024);
        let body_bytes = read_body(body, limit).await?;
        let payload: Value = if body_bytes.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&body_bytes)
                .map_err(|_| ApiError::new(400, "invalid_request_error", "invalid JSON body"))?
        };
        let requested = payload
            .get("model")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cfg.models[cfg.default_model].name.clone());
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
        let action = headers
            .get("x-freeside-action")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if action != "switch" {
            return Err(ApiError::new(
                403,
                "forbidden",
                "missing X-Freeside-Action header",
            ));
        }
        let limit = cfg.max_body_bytes.min(1024 * 1024);
        let body_bytes = read_body(body, limit).await?;
        let payload: Value = if body_bytes.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&body_bytes)
                .map_err(|_| ApiError::new(400, "invalid_request_error", "invalid JSON body"))?
        };
        let requested = payload
            .get("model")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cfg.models[cfg.default_model].name.clone());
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
    let body_bytes = read_body(body, cfg.max_body_bytes).await?;
    let mut body_bytes = body_bytes.to_vec();
    let mut requested_model: Option<String> = None;
    let mut parsed_body: Option<Value> = None;
    let content_type = header_str(&headers, "content-type")
        .unwrap_or("")
        .to_lowercase();
    if !body_bytes.is_empty()
        && content_type.contains("json")
        && let Ok(parsed) = serde_json::from_slice::<Value>(&body_bytes)
        && let Some(obj) = parsed.as_object()
        && let Some(m) = obj.get("model").and_then(|v| v.as_str())
        && !m.trim().is_empty()
    {
        requested_model = Some(m.to_string());
        parsed_body = Some(parsed);
    }

    let mut response_model_name: Option<String> = None;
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
        if !is_valid_splash_alias_name(requested)
            && let Some(mut parsed) = parsed_body.clone()
            && let Some(obj) = parsed.as_object_mut()
        {
            obj.insert("model".into(), Value::String(cfg.models[key].id.clone()));
            if let Ok(bytes) = serde_json::to_vec(&parsed) {
                body_bytes = bytes;
            }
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

    let streaming = parsed_body
        .as_ref()
        .and_then(|v| v.get("stream"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || content_type.contains("text/event-stream");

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
        )
        .await;

    let guard = FinishGuard::new(manager.clone(), request_id, None, true);
    forward(
        manager.clone(),
        &method,
        &uri,
        &headers,
        body_bytes,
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
    body: Vec<u8>,
    model_key: usize,
    response_model_name: Option<String>,
    request_id: u64,
    lease: Lease,
    mut guard: FinishGuard,
) -> Result<Response<Body>, ApiError> {
    let cfg = manager.cfg.clone();
    let upstream_model_id = cfg.models[model_key].id.clone();
    let pq = uri.path_and_query().map(|v| v.as_str()).unwrap_or("/");
    let url = format!("http://127.0.0.1:{}{pq}", cfg.splash.port);
    let mut req_builder = manager
        .client
        .request(
            reqwest::Method::from_bytes(method.as_str().as_bytes())
                .map_err(|_| ApiError::new(400, "invalid_request_error", "invalid method"))?,
            url,
        )
        .body(body);
    for (name, value) in headers.iter() {
        let lower = name.as_str().to_lowercase();
        if HOP_BY_HOP.contains(&lower.as_str())
            || lower == "host"
            || lower == "content-length"
            || lower == "authorization"
            || lower == "x-api-key"
        {
            continue;
        }
        if let Ok(v) = value.to_str() {
            req_builder = req_builder.header(name.as_str(), v);
        }
    }
    if let Some(key) = &cfg.splash.api_key {
        req_builder = req_builder.bearer_auth(key);
    }

    let upstream_started = Instant::now();
    let response = match req_builder.send().await {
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

    let resp_headers = response.headers().clone();
    if renaming && content_type.contains("json") && !is_sse {
        let bytes = response.bytes().await;
        let bytes = match bytes {
            Ok(b) => b,
            Err(e) => {
                guard
                    .finish(Some(status_code), "aborted", None, Some(e.to_string()))
                    .await;
                return Err(ApiError::new(502, "upstream_error", e.to_string()));
            }
        };
        let mut observer =
            ResponseObserver::new(manager.clone(), request_id, upstream_started, false);
        observer.on_chunk(&bytes);
        let mut out = bytes.to_vec();
        if let Some(to) = &response_model_name {
            let text = String::from_utf8_lossy(&bytes);
            let replaced = rewrite_model_names(&text, &upstream_model_id, to);
            out = replaced.into_bytes();
        }
        let patch = observer.finish();
        manager.update_metrics(request_id, patch).await;
        guard.set_status(status_code, status.is_success());
        guard.complete(MetricsPatch::default());
        let out_len = out.len();
        let mut res = Response::builder()
            .status(StatusCode::from_u16(status_code).unwrap_or(StatusCode::BAD_GATEWAY))
            .body(Body::from(out))
            .unwrap();
        copy_response_headers(&resp_headers, res.headers_mut(), Some(out_len));
        return Ok(res);
    }

    guard.set_status(status_code, status.is_success());
    let observer = ResponseObserver::new(manager.clone(), request_id, upstream_started, is_sse);
    let inner = response.bytes_stream();
    let rename = if renaming && is_sse {
        response_model_name
            .clone()
            .map(|to| (upstream_model_id.clone(), to))
    } else {
        None
    };
    let stream = ObservedStream {
        inner: Box::pin(inner),
        guard: Some(guard),
        observer,
        rename,
        pending: Vec::new(),
        _lease: Some(lease),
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

async fn read_body(body: Body, limit: usize) -> Result<Vec<u8>, ApiError> {
    match axum::body::to_bytes(body, limit).await {
        Ok(b) => Ok(b.to_vec()),
        Err(_) => Err(ApiError::body_too_large(limit)),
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

fn rewrite_model_names(text: &str, from: &str, to: &str) -> String {
    let from_json = serde_json::to_string(from).unwrap_or_default();
    let from_inner = &from_json[1..from_json.len().saturating_sub(1)];
    let to_json = serde_json::to_string(to).unwrap_or_default();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 16);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' && text[i..].starts_with("\"model\"") {
            let mut j = i + "\"model\"".len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b':' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    let start_val = j + 1;
                    let mut k = start_val;
                    let mut escaped = false;
                    while k < bytes.len() {
                        let c = bytes[k];
                        if escaped {
                            escaped = false;
                        } else if c == b'\\' {
                            escaped = true;
                        } else if c == b'"' {
                            break;
                        }
                        k += 1;
                    }
                    if k < bytes.len() && &text[start_val..k] == from_inner {
                        out.push_str(&text[i..i + 7]);
                        out.push(':');
                        out.push_str(&to_json);
                        i = k + 1;
                        continue;
                    }
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

struct ResponseObserver {
    manager: Arc<Manager>,
    request_id: u64,
    started: Instant,
    is_sse: bool,
    buffer: Vec<u8>,
    json_chunks: Vec<u8>,
    json_size: usize,
    first_token_at: Option<Instant>,
    last_token_at: Option<Instant>,
    patch: MetricsPatch,
}

impl ResponseObserver {
    fn new(manager: Arc<Manager>, request_id: u64, started: Instant, is_sse: bool) -> Self {
        Self {
            manager,
            request_id,
            started,
            is_sse,
            buffer: Vec::new(),
            json_chunks: Vec::new(),
            json_size: 0,
            first_token_at: None,
            last_token_at: None,
            patch: MetricsPatch::default(),
        }
    }

    fn on_chunk(&mut self, chunk: &[u8]) {
        if self.is_sse {
            self.buffer.extend_from_slice(chunk);
            while let Some(pos) = self.buffer.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line);
                let line = line.trim_end_matches(['\r', '\n']);
                self.process_sse_line(line);
            }
        } else if self.json_size <= 16 * 1024 * 1024 {
            self.json_chunks.extend_from_slice(chunk);
            self.json_size += chunk.len();
        }
    }

    fn process_sse_line(&mut self, line: &str) {
        let Some(rest) = line.strip_prefix("data:") else {
            return;
        };
        let data = rest.trim();
        if data.is_empty() || data == "[DONE]" {
            return;
        }
        if let Ok(obj) = serde_json::from_str::<Value>(data) {
            self.handle_object(&obj);
        }
    }

    fn handle_object(&mut self, obj: &Value) {
        if let Some(patch) = extract_usage_patch(obj) {
            merge_patch(&mut self.patch, patch);
        }
        if is_content_delta(obj) {
            let now = Instant::now();
            if self.first_token_at.is_none() {
                self.first_token_at = Some(now);
            }
            self.last_token_at = Some(now);
        }
    }

    fn finish(mut self) -> MetricsPatch {
        if self.is_sse {
            if !self.buffer.is_empty() {
                let line = String::from_utf8_lossy(&self.buffer).into_owned();
                self.process_sse_line(&line);
            }
            if let Some(first) = self.first_token_at {
                self.patch.ttft_ms = Some(first.duration_since(self.started).as_millis() as f64);
                if let Some(last) = self.last_token_at {
                    self.patch.decode_ms = Some(last.duration_since(first).as_millis() as f64);
                }
            }
        } else if self.json_size > 0
            && self.json_size <= 16 * 1024 * 1024
            && let Ok(obj) = serde_json::from_slice::<Value>(&self.json_chunks)
            && let Some(patch) = extract_usage_patch(&obj)
        {
            merge_patch(&mut self.patch, patch);
        }
        let _ = &self.manager;
        let _ = self.request_id;
        std::mem::take(&mut self.patch)
    }
}

fn merge_patch(dst: &mut MetricsPatch, src: MetricsPatch) {
    if src.tokens_in.is_some() {
        dst.tokens_in = src.tokens_in;
    }
    if src.tokens_out.is_some() {
        dst.tokens_out = src.tokens_out;
    }
    if src.cached_tokens.is_some() {
        dst.cached_tokens = src.cached_tokens;
    }
    if src.ttft_ms.is_some() {
        dst.ttft_ms = src.ttft_ms;
    }
    if src.prefill_ms.is_some() {
        dst.prefill_ms = src.prefill_ms;
    }
    if src.decode_ms.is_some() {
        dst.decode_ms = src.decode_ms;
    }
    if src.decode_tok_per_sec.is_some() {
        dst.decode_tok_per_sec = src.decode_tok_per_sec;
    }
}

fn finite(v: Option<&Value>) -> Option<f64> {
    v.and_then(|x| x.as_f64()).filter(|f| f.is_finite())
}

fn extract_usage_patch(obj: &Value) -> Option<MetricsPatch> {
    if !obj.is_object() {
        return None;
    }
    let u = obj
        .get("usage")
        .filter(|v| v.is_object())
        .or_else(|| {
            obj.get("message")
                .and_then(|m| m.get("usage"))
                .filter(|v| v.is_object())
        })
        .or_else(|| {
            obj.get("response")
                .and_then(|m| m.get("usage"))
                .filter(|v| v.is_object())
        });
    let u = u?;
    let tokens_in = finite(u.get("prompt_tokens").or_else(|| u.get("input_tokens")));
    let tokens_out = finite(
        u.get("completion_tokens")
            .or_else(|| u.get("output_tokens")),
    );
    let cached = finite(
        u.pointer("/prompt_tokens_details/cached_tokens")
            .or_else(|| u.pointer("/input_tokens_details/cached_tokens"))
            .or_else(|| u.get("cache_read_input_tokens"))
            .or_else(|| u.get("cached_tokens")),
    );
    if tokens_in.is_none() && tokens_out.is_none() && cached.is_none() {
        return None;
    }
    Some(MetricsPatch {
        tokens_in,
        tokens_out,
        cached_tokens: cached,
        ..Default::default()
    })
}

fn is_content_delta(obj: &Value) -> bool {
    if let Some(choice) = obj
        .get("choices")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
    {
        if let Some(delta) = choice.get("delta") {
            if delta
                .get("content")
                .and_then(|v| v.as_str())
                .map(|s| !s.is_empty())
                .unwrap_or(false)
            {
                return true;
            }
            if delta
                .get("reasoning_content")
                .and_then(|v| v.as_str())
                .map(|s| !s.is_empty())
                .unwrap_or(false)
            {
                return true;
            }
            if delta
                .get("reasoning")
                .and_then(|v| v.as_str())
                .map(|s| !s.is_empty())
                .unwrap_or(false)
            {
                return true;
            }
            if delta
                .get("tool_calls")
                .and_then(|v| v.as_array())
                .map(|a| !a.is_empty())
                .unwrap_or(false)
            {
                return true;
            }
            if delta
                .get("function_call")
                .map(|v| v.is_object())
                .unwrap_or(false)
            {
                return true;
            }
        }
        if choice
            .get("text")
            .and_then(|v| v.as_str())
            .map(|s| !s.is_empty())
            .unwrap_or(false)
        {
            return true;
        }
    }
    if obj
        .get("type")
        .and_then(|v| v.as_str())
        .map(|t| t.ends_with(".delta"))
        .unwrap_or(false)
    {
        if obj
            .get("delta")
            .and_then(|d| d.as_str())
            .map(|s| !s.is_empty())
            .unwrap_or(false)
        {
            return true;
        }
        if obj.get("delta").map(|d| d.is_object()).unwrap_or(false) {
            return true;
        }
    }
    false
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
    fn is_empty(&self) -> bool {
        self.tokens_in.is_none()
            && self.tokens_out.is_none()
            && self.cached_tokens.is_none()
            && self.ttft_ms.is_none()
            && self.prefill_ms.is_none()
            && self.decode_ms.is_none()
            && self.decode_tok_per_sec.is_none()
    }
}

struct ObservedStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    guard: Option<FinishGuard>,
    observer: ResponseObserver,
    rename: Option<(String, String)>,
    pending: Vec<u8>,
    _lease: Option<Lease>,
}

impl Stream for ObservedStream {
    type Item = Result<Bytes, reqwest::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            match self.inner.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(chunk))) => {
                    self.observer.on_chunk(&chunk);
                    if let Some((from, to)) = &self.rename {
                        let from = from.clone();
                        let to = to.clone();
                        let mut out: Vec<u8> = Vec::new();
                        self.pending.extend_from_slice(&chunk);
                        while let Some(pos) = self.pending.iter().position(|b| *b == b'\n') {
                            let line: Vec<u8> = self.pending.drain(..=pos).collect();
                            let text = String::from_utf8_lossy(&line);
                            let rewritten = rewrite_model_names(&text, &from, &to);
                            out.extend_from_slice(rewritten.as_bytes());
                        }
                        if out.is_empty() {
                            continue;
                        }
                        return Poll::Ready(Some(Ok(Bytes::from(out))));
                    }
                    return Poll::Ready(Some(Ok(chunk)));
                }
                Poll::Ready(Some(Err(e))) => {
                    if let Some(guard) = self.guard.take() {
                        drop(guard);
                    }
                    return Poll::Ready(Some(Err(e)));
                }
                Poll::Ready(None) => {
                    if let Some((from, to)) = self.rename.take()
                        && !self.pending.is_empty()
                    {
                        let text = String::from_utf8_lossy(&self.pending);
                        let rewritten = rewrite_model_names(&text, &from, &to);
                        let guard = self.guard.take();
                        let patch = replace_observer(&mut self.observer);
                        if let Some(g) = guard {
                            g.complete(patch);
                        }
                        return Poll::Ready(Some(Ok(Bytes::from(rewritten.into_bytes()))));
                    }
                    let guard = self.guard.take();
                    let patch = replace_observer(&mut self.observer);
                    if let Some(g) = guard {
                        g.complete(patch);
                    }
                    return Poll::Ready(None);
                }
            }
        }
    }
}

fn replace_observer(observer: &mut ResponseObserver) -> MetricsPatch {
    let dummy = ResponseObserver::new(
        observer.manager.clone(),
        observer.request_id,
        observer.started,
        observer.is_sse,
    );
    let old = std::mem::replace(observer, dummy);
    old.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_model_names_in_json_and_sse_lines() {
        let input = r#"{"id":"x","model":"owner/Model","choices":[]}"#;
        let out = rewrite_model_names(input, "owner/Model", "A Alias");
        assert!(out.contains(r#""model":"A Alias""#));
        assert!(out.contains(r#""id":"x""#));

        let input = r#"data: {"model": "owner/Model", "choices": []}"#;
        let out = rewrite_model_names(input, "owner/Model", "b");
        assert!(out.contains(r#""model":"b""#));

        // Other model names remain unchanged.
        let input = r#"{"model":"other"}"#;
        assert_eq!(rewrite_model_names(input, "owner/Model", "b"), input);
    }

    #[test]
    fn percent_decodes_model_ids() {
        assert_eq!(percent_decode("A%20Alias"), "A Alias");
        assert_eq!(percent_decode("plain"), "plain");
    }
}
