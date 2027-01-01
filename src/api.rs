use std::{str::FromStr, sync::Arc};

use axum::{
    Extension, Json, Router,
    body::to_bytes,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header::SET_COOKIE},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::SqlitePool;

use crate::{
    auth::{self, Principal, Role},
    catalog,
    splash::SplashManager,
};

#[derive(Debug)]
enum ApiError {
    Unauthorized,
    Forbidden,
    BadRequest(String),
    NotFound,
    BadGateway,
    Internal,
}

impl ApiError {
    fn status_code(&self) -> StatusCode {
        match self {
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::BadGateway => StatusCode::BAD_GATEWAY,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn code(&self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::BadRequest(_) => "bad_request",
            Self::NotFound => "not_found",
            Self::BadGateway => "bad_gateway",
            Self::Internal => "internal_error",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Unauthorized => "Authentication required".to_string(),
            Self::Forbidden => "Role permission denied".to_string(),
            Self::BadRequest(message) => message.clone(),
            Self::NotFound => "Resource not found".to_string(),
            Self::BadGateway => "Splash request failed".to_string(),
            Self::Internal => "Internal server error".to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status_code();
        let code = self.code();
        let message = self.message();
        (
            status,
            Json(json!({"error": {"code": code, "message": message}})),
        )
            .into_response()
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(_: sqlx::Error) -> Self {
        Self::Internal
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(_: anyhow::Error) -> Self {
        Self::Internal
    }
}

type ApiResult<T> = Result<T, ApiError>;

#[derive(Serialize)]
struct UserView {
    id: i64,
    username: String,
    roles: Vec<String>,
}

#[derive(Serialize)]
struct AuthView {
    id: i64,
    name: String,
    kind: &'static str,
    roles: Vec<String>,
}

#[derive(Serialize)]
struct ApiKeyView {
    id: i64,
    name: String,
    roles: Vec<String>,
}

#[derive(Serialize)]
struct CreatedApiKeyView {
    id: i64,
    name: String,
    roles: Vec<String>,
    key: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelView {
    key: String,
    id: String,
    name: String,
    aliases: Vec<String>,
    default: bool,
    generation_defaults: Option<catalog::GenerationDefaults>,
    lora: Option<catalog::Lora>,
    created_at: Option<String>,
}

impl ModelView {
    fn from_info(info: catalog::ModelInfo) -> Self {
        Self {
            key: info.key,
            id: info.id,
            name: info.name,
            aliases: info.aliases,
            default: info.is_default,
            generation_defaults: info.generation_defaults,
            lora: info.lora,
            created_at: info.created_at,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateModelRequest {
    id: String,
    name: Option<String>,
    aliases: Option<Vec<String>>,
    generation_defaults: Option<catalog::GenerationDefaults>,
    lora: Option<catalog::Lora>,
    default: Option<bool>,
}

#[derive(Deserialize)]
struct StatusQuery {
    format: Option<String>,
    range: Option<String>,
}

#[derive(Deserialize)]
struct LogQuery {
    after: Option<u64>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct LoginRequest {
    username: String,
    password: String,
}

#[derive(Deserialize)]
struct CreateUserRequest {
    username: String,
    password: String,
    roles: Vec<String>,
}

#[derive(Deserialize)]
struct RolesRequest {
    roles: Vec<String>,
}

#[derive(Deserialize)]
struct CreateApiKeyRequest {
    name: String,
    roles: Vec<String>,
}

pub fn router(pool: SqlitePool, splash: Arc<SplashManager>) -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/me", get(me))
        .route("/api/admin/users", get(list_users).post(create_user))
        .route("/api/admin/users/{id}/roles", put(update_user_roles))
        .route(
            "/api/admin/api-keys",
            get(list_api_keys).post(create_api_key),
        )
        .route("/api/admin/api-keys/{id}", delete(delete_api_key))
        .route("/v1/models", get(public_models))
        .route("/status", get(status_snapshot))
        .route("/v1/proxy/stats", get(proxy_stats))
        .route("/v1/proxy/log", get(proxy_log))
        .route("/v1/proxy/deps", get(proxy_deps))
        .route("/api/admin/models", get(list_models).post(create_model))
        .route("/api/admin/models/{key}/default", put(set_default_model))
        .route("/v1/chat/completions", post(chat_completions))
        .route("/api/chat", post(gui_chat))
        .layer(Extension(splash))
        .with_state(pool)
}

async fn require_role(
    pool: &SqlitePool,
    headers: &HeaderMap,
    required: Role,
) -> Result<Principal, ApiError> {
    let principal = auth::authenticate(pool, headers)
        .await?
        .ok_or(ApiError::Unauthorized)?;
    if !principal.allows(required) {
        return Err(ApiError::Forbidden);
    }
    Ok(principal)
}

async fn login(
    State(pool): State<SqlitePool>,
    Json(request): Json<LoginRequest>,
) -> Result<Response, ApiError> {
    let row = sqlx::query_as::<_, (i64, String, String)>(
        "SELECT id, username, password_hash FROM users WHERE username = ?",
    )
    .bind(&request.username)
    .fetch_optional(&pool)
    .await?;
    let Some((id, username, password_hash)) = row else {
        return Err(ApiError::Unauthorized);
    };
    if !auth::verify_password(&request.password, &password_hash)? {
        return Err(ApiError::Unauthorized);
    }

    let roles = auth::user_roles(&pool, id).await?;
    let token = auth::random_token();
    let expires_at = auth::unix_time()? + 28_800;
    let mut transaction = pool.begin().await?;
    sqlx::query("INSERT INTO sessions (user_id, token_hash, expires_at) VALUES (?, ?, ?)")
        .bind(id)
        .bind(auth::hash_token(&token))
        .bind(expires_at)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;

    let cookie = format!("freeside_session={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=28800");
    let mut response = Json(UserView {
        id,
        username,
        roles: role_names(&roles),
    })
    .into_response();
    response.headers_mut().insert(
        SET_COOKIE,
        HeaderValue::from_str(&cookie).map_err(|_| ApiError::Internal)?,
    );
    Ok(response)
}

async fn logout(State(pool): State<SqlitePool>, headers: HeaderMap) -> Result<Response, ApiError> {
    if let Some(token) = auth::session_token(&headers) {
        auth::delete_session(&pool, &token).await?;
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().insert(
        SET_COOKIE,
        HeaderValue::from_static("freeside_session=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0"),
    );
    Ok(response)
}

async fn me(State(pool): State<SqlitePool>, headers: HeaderMap) -> ApiResult<Json<AuthView>> {
    let principal = auth::authenticate(&pool, &headers)
        .await?
        .ok_or(ApiError::Unauthorized)?;
    let Principal { kind, name, roles } = principal;
    Ok(Json(AuthView {
        id: kind.id(),
        name,
        kind: kind.as_str(),
        roles: role_names(&roles),
    }))
}

async fn create_user(
    State(pool): State<SqlitePool>,
    headers: HeaderMap,
    Json(request): Json<CreateUserRequest>,
) -> ApiResult<Json<UserView>> {
    require_role(&pool, &headers, Role::Admin).await?;
    validate_name(&request.username, "username")?;
    validate_password(&request.password)?;
    let roles = parse_roles(request.roles)?;
    let password_hash = auth::hash_password(&request.password)?;

    let mut transaction = pool.begin().await?;
    let id = sqlx::query("INSERT INTO users (username, password_hash) VALUES (?, ?)")
        .bind(&request.username)
        .bind(password_hash)
        .execute(&mut *transaction)
        .await?
        .last_insert_rowid();
    for role in &roles {
        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES (?, ?)")
            .bind(id)
            .bind(role.as_str())
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;

    Ok(Json(UserView {
        id,
        username: request.username,
        roles: role_names(&roles),
    }))
}

async fn list_users(
    State(pool): State<SqlitePool>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<UserView>>> {
    require_role(&pool, &headers, Role::Admin).await?;
    let rows =
        sqlx::query_as::<_, (i64, String)>("SELECT id, username FROM users ORDER BY username")
            .fetch_all(&pool)
            .await?;
    let mut users = Vec::new();
    for (id, username) in rows {
        let roles = auth::user_roles(&pool, id).await?;
        users.push(UserView {
            id,
            username,
            roles: role_names(&roles),
        });
    }
    Ok(Json(users))
}

async fn update_user_roles(
    State(pool): State<SqlitePool>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<RolesRequest>,
) -> ApiResult<Json<UserView>> {
    require_role(&pool, &headers, Role::Admin).await?;
    let roles = parse_roles(request.roles)?;
    let username: Option<String> = sqlx::query_scalar("SELECT username FROM users WHERE id = ?")
        .bind(id)
        .fetch_optional(&pool)
        .await?;
    let Some(username) = username else {
        return Err(ApiError::NotFound);
    };

    let current_roles = auth::user_roles(&pool, id).await?;
    if current_roles.contains(&Role::Admin) && !roles.contains(&Role::Admin) {
        let other_admins: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM user_roles WHERE role = 'admin' AND user_id != ?",
        )
        .bind(id)
        .fetch_one(&pool)
        .await?;
        if other_admins == 0 {
            return Err(ApiError::BadRequest(
                "At least one administrator role is required".to_string(),
            ));
        }
    }

    let mut transaction = pool.begin().await?;
    sqlx::query("DELETE FROM user_roles WHERE user_id = ?")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    for role in &roles {
        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES (?, ?)")
            .bind(id)
            .bind(role.as_str())
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;

    Ok(Json(UserView {
        id,
        username,
        roles: role_names(&roles),
    }))
}

async fn create_api_key(
    State(pool): State<SqlitePool>,
    headers: HeaderMap,
    Json(request): Json<CreateApiKeyRequest>,
) -> ApiResult<Json<CreatedApiKeyView>> {
    require_role(&pool, &headers, Role::Admin).await?;
    validate_name(&request.name, "name")?;
    let roles = parse_roles(request.roles)?;
    let raw_key = auth::random_token();
    let key_hash = auth::hash_token(&raw_key);

    let mut transaction = pool.begin().await?;
    let id = sqlx::query("INSERT INTO api_keys (name, key_hash) VALUES (?, ?)")
        .bind(&request.name)
        .bind(key_hash)
        .execute(&mut *transaction)
        .await?
        .last_insert_rowid();
    for role in &roles {
        sqlx::query("INSERT INTO api_key_roles (api_key_id, role) VALUES (?, ?)")
            .bind(id)
            .bind(role.as_str())
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;

    Ok(Json(CreatedApiKeyView {
        id,
        name: request.name,
        roles: role_names(&roles),
        key: raw_key,
    }))
}

async fn list_api_keys(
    State(pool): State<SqlitePool>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<ApiKeyView>>> {
    require_role(&pool, &headers, Role::Admin).await?;
    let rows = sqlx::query_as::<_, (i64, String)>("SELECT id, name FROM api_keys ORDER BY name")
        .fetch_all(&pool)
        .await?;
    let mut keys = Vec::new();
    for (id, name) in rows {
        let roles = auth::api_key_roles(&pool, id).await?;
        keys.push(ApiKeyView {
            id,
            name,
            roles: role_names(&roles),
        });
    }
    Ok(Json(keys))
}

async fn delete_api_key(
    State(pool): State<SqlitePool>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    require_role(&pool, &headers, Role::Admin).await?;
    let result = sqlx::query("DELETE FROM api_keys WHERE id = ?")
        .bind(id)
        .execute(&pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

fn normalize_stats_range(value: Option<&str>) -> String {
    match value {
        Some("day") => "day".to_string(),
        Some("week") => "week".to_string(),
        Some("month") => "month".to_string(),
        Some("session") => "session".to_string(),
        _ => "all".to_string(),
    }
}

async fn status_snapshot(
    State(pool): State<SqlitePool>,
    Extension(manager): Extension<Arc<SplashManager>>,
    headers: HeaderMap,
    Query(query): Query<StatusQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    require_role(&pool, &headers, Role::Chat).await?;
    let _ = query.format;
    let range = normalize_stats_range(query.range.as_deref());
    Ok(Json(manager.status_snapshot(&range).await))
}

async fn proxy_stats(
    State(pool): State<SqlitePool>,
    Extension(manager): Extension<Arc<SplashManager>>,
    headers: HeaderMap,
    Query(query): Query<StatusQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    require_role(&pool, &headers, Role::Chat).await?;
    let range = normalize_stats_range(query.range.as_deref());
    Ok(Json(manager.stats_snapshot(&range)))
}

async fn proxy_log(
    State(pool): State<SqlitePool>,
    Extension(manager): Extension<Arc<SplashManager>>,
    headers: HeaderMap,
    Query(query): Query<LogQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    require_role(&pool, &headers, Role::Chat).await?;
    let after = query.after.unwrap_or(0);
    let limit = query.limit.unwrap_or(5000).clamp(1, 20_000);
    Ok(Json(manager.log_page(after, limit)))
}

async fn proxy_deps(
    State(pool): State<SqlitePool>,
    Extension(manager): Extension<Arc<SplashManager>>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    require_role(&pool, &headers, Role::Chat).await?;
    Ok(Json(
        crate::dependencies::report(&pool, manager.splash_command()).await,
    ))
}

async fn public_models(
    State(pool): State<SqlitePool>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    require_role(&pool, &headers, Role::Api).await?;
    let models = catalog::list(&pool).await?;
    let data = models
        .into_iter()
        .map(|model| {
            json!({
                "id": model.key,
                "object": "model",
                "name": model.name,
                "aliases": model.aliases
            })
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({"object": "list", "data": data})))
}

async fn list_models(
    State(pool): State<SqlitePool>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<ModelView>>> {
    require_role(&pool, &headers, Role::Admin).await?;
    let models = catalog::list(&pool).await?;
    Ok(Json(models.into_iter().map(ModelView::from_info).collect()))
}

async fn create_model(
    State(pool): State<SqlitePool>,
    headers: HeaderMap,
    Json(request): Json<CreateModelRequest>,
) -> ApiResult<Json<ModelView>> {
    require_role(&pool, &headers, Role::Admin).await?;
    validate_model_id(&request.id)?;
    let name = request.name.unwrap_or_else(|| request.id.clone());
    validate_name(&name, "name")?;
    let aliases = request.aliases.unwrap_or_default();
    for alias in &aliases {
        validate_name(alias, "alias")?;
    }
    if let Some(defaults) = &request.generation_defaults {
        defaults
            .validate()
            .map_err(|error| ApiError::BadRequest(format!("{error:#}")))?;
    }
    if let Some(lora) = &request.lora {
        lora.validate()
            .map_err(|error| ApiError::BadRequest(format!("{error:#}")))?;
    }
    let model = catalog::add(
        &pool,
        catalog::ModelInput {
            id: request.id,
            name,
            aliases,
            generation_defaults: request.generation_defaults,
            lora: request.lora,
        },
        request.default.unwrap_or(false),
    )
    .await
    .map_err(|error| ApiError::BadRequest(format!("{error:#}")))?;
    Ok(Json(ModelView::from_info(model)))
}

async fn set_default_model(
    State(pool): State<SqlitePool>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    require_role(&pool, &headers, Role::Admin).await?;
    if !catalog::set_default(&pool, &key).await? {
        return Err(ApiError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn chat_completions(
    State(pool): State<SqlitePool>,
    Extension(manager): Extension<Arc<SplashManager>>,
    request: Request,
) -> Result<Response, ApiError> {
    require_role(&pool, request.headers(), Role::Api).await?;
    chat(request, pool, manager).await
}

async fn gui_chat(
    State(pool): State<SqlitePool>,
    Extension(manager): Extension<Arc<SplashManager>>,
    request: Request,
) -> Result<Response, ApiError> {
    require_role(&pool, request.headers(), Role::Chat).await?;
    chat(request, pool, manager).await
}

async fn chat(
    request: Request,
    pool: SqlitePool,
    manager: Arc<SplashManager>,
) -> Result<Response, ApiError> {
    let path = request.uri().path().to_string();
    let body = to_bytes(request.into_body(), 16 * 1024 * 1024)
        .await
        .map_err(|_| ApiError::BadRequest("Invalid or oversized request body".to_string()))?;
    let value: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::BadRequest("Request body must be JSON".to_string()))?;
    let streaming = value
        .get("stream")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let requested = value.get("model").and_then(serde_json::Value::as_str);
    let model = catalog::resolve(&pool, requested)
        .await
        .map_err(|_| ApiError::BadRequest("Model not found".to_string()))?;
    let body = catalog::rewrite_model_body(&body, &model.key)
        .map_err(|_| ApiError::BadRequest("Could not rewrite request body".to_string()))?;
    manager
        .forward_request(model, body, path, streaming)
        .await
        .map_err(|_| ApiError::BadGateway)
}

fn parse_roles(values: Vec<String>) -> Result<Vec<Role>, ApiError> {
    if values.is_empty() {
        return Err(ApiError::BadRequest(
            "At least one role is required".to_string(),
        ));
    }
    let mut roles = Vec::new();
    for value in values {
        let role = Role::from_str(&value)
            .map_err(|_| ApiError::BadRequest(format!("Unknown role: {value}")))?;
        if !roles.contains(&role) {
            roles.push(role);
        }
    }
    Ok(roles)
}

fn role_names(roles: &[Role]) -> Vec<String> {
    roles.iter().map(|role| role.as_str().to_string()).collect()
}

fn validate_name(value: &str, field: &str) -> Result<(), ApiError> {
    if value.is_empty() || value.len() > 64 || value.chars().any(|c| c.is_control()) {
        return Err(ApiError::BadRequest(format!(
            "{field} must contain 1 to 64 printable characters"
        )));
    }
    Ok(())
}

fn validate_model_id(value: &str) -> Result<(), ApiError> {
    if value.is_empty()
        || value.len() > 256
        || value.trim() != value
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(ApiError::BadRequest(
            "id must contain 1 to 256 printable non-whitespace characters".to_string(),
        ));
    }
    Ok(())
}

fn validate_password(value: &str) -> Result<(), ApiError> {
    if value.len() < 12 {
        return Err(ApiError::BadRequest(
            "Password must contain at least 12 characters".to_string(),
        ));
    }
    Ok(())
}
