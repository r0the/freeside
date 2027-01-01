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
    Conflict(String),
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
            Self::Conflict(_) => StatusCode::CONFLICT,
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
            Self::Conflict(_) => "conflict",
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
            Self::Conflict(message) => message.clone(),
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
    hugging_face_id: String,
    name: String,
    aliases: Vec<String>,
    default: bool,
    generation_defaults: Option<catalog::GenerationDefaults>,
    lora: Option<catalog::Lora>,
    created_at: Option<String>,
    availability: Option<serde_json::Value>,
}

impl ModelView {
    fn from_info(info: catalog::ModelInfo) -> Self {
        Self {
            key: info.key,
            id: info.id,
            hugging_face_id: info.hugging_face_id,
            name: info.name,
            aliases: info.aliases,
            default: info.is_default,
            generation_defaults: info.generation_defaults,
            lora: info.lora,
            created_at: info.created_at,
            availability: None,
        }
    }

    fn with_availability(mut self, availability: serde_json::Value) -> Self {
        self.availability = Some(availability);
        self
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateModelRequest {
    id: Option<String>,
    hugging_face_id: Option<String>,
    preset: Option<String>,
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
struct WeightDeleteRequest {
    confirm: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateModelRequest {
    id: Option<String>,
    name: Option<String>,
    aliases: Option<Vec<String>>,
    generation_defaults: Option<Option<catalog::GenerationDefaults>>,
    lora: Option<Option<catalog::Lora>>,
    default: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RemoveModelRequest {
    new_default: Option<String>,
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
        .route("/api/admin/catalog", get(admin_catalog))
        .route("/api/admin/models", get(list_models).post(create_model))
        .route("/api/admin/models/presets", get(model_presets))
        .route(
            "/api/admin/models/{key}",
            axum::routing::patch(update_model).delete(remove_model),
        )
        .route("/api/admin/models/{key}/default", put(set_default_model))
        .route(
            "/api/admin/models/{key}/download",
            post(start_download).delete(cancel_download),
        )
        .route("/api/admin/models/{key}/switch", post(switch_model))
        .route("/api/admin/models/{key}/lora", get(lora_availability))
        .route("/api/admin/models/{key}/lora/download", post(download_lora))
        .route(
            "/api/admin/models/{key}/weights",
            delete(delete_model_weights),
        )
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
                "id": model.id,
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
    if request.preset.is_some() && request.hugging_face_id.is_some() {
        return Err(ApiError::BadRequest(
            "preset and huggingFaceId are mutually exclusive".to_string(),
        ));
    }
    let preset = match request.preset.as_deref() {
        Some(id) => Some(
            crate::model_presets::preset_by_hugging_face_id(id)
                .ok_or_else(|| ApiError::BadRequest("Unknown model preset".to_string()))?,
        ),
        None => None,
    };
    let hugging_face_id = request
        .hugging_face_id
        .or_else(|| preset.as_ref().map(|preset| preset.hugging_face_id.clone()))
        .ok_or_else(|| ApiError::BadRequest("huggingFaceId is required".to_string()))?;
    validate_model_id(&hugging_face_id, "huggingFaceId")?;
    if let Some(id) = &request.id {
        validate_model_id(id, "id")?;
    }
    let name = request
        .name
        .or_else(|| preset.as_ref().map(|preset| preset.name.clone()))
        .unwrap_or_else(|| hugging_face_id.clone());
    validate_name(&name, "name")?;
    let aliases = request
        .aliases
        .or_else(|| preset.as_ref().map(|preset| preset.aliases.clone()))
        .unwrap_or_default();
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
            hugging_face_id,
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

async fn admin_catalog(
    State(pool): State<SqlitePool>,
    Extension(manager): Extension<Arc<SplashManager>>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    require_role(&pool, &headers, Role::Admin).await?;
    let models = catalog::list(&pool).await?;
    let removed = catalog::list_removed(&pool).await?;
    let default_model = models
        .iter()
        .find(|model| model.is_default)
        .map(|model| model.name.clone());
    let models: Vec<ModelView> = models
        .into_iter()
        .map(|model| {
            let availability = manager.model_availability(&model.key, &model.hugging_face_id);
            ModelView::from_info(model).with_availability(availability)
        })
        .collect();
    Ok(Json(json!({
        "object": "model.catalog",
        "defaultModel": default_model,
        "models": models,
        "removed": removed,
    })))
}

async fn model_presets(
    State(pool): State<SqlitePool>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    require_role(&pool, &headers, Role::Admin).await?;
    Ok(Json(json!({
        "object": "model.presets",
        "models": crate::model_presets::curated_models(),
    })))
}

async fn update_model(
    State(pool): State<SqlitePool>,
    Path(key): Path<String>,
    headers: HeaderMap,
    Json(request): Json<UpdateModelRequest>,
) -> ApiResult<Json<ModelView>> {
    require_role(&pool, &headers, Role::Admin).await?;
    let resolved = catalog::resolve_key(&pool, &key)
        .await?
        .ok_or(ApiError::NotFound)?;
    let current = catalog::get(&pool, &resolved)
        .await?
        .ok_or(ApiError::NotFound)?;
    let update = catalog::ModelUpdate {
        id: request.id,
        name: request.name,
        aliases: request.aliases,
        generation_defaults: request.generation_defaults,
        lora: request.lora,
    };
    if update.is_empty() && request.default.is_none() {
        return Err(ApiError::BadRequest(
            "At least one field is required".to_string(),
        ));
    }
    if let Some(id) = &update.id {
        validate_model_id(id, "id")?;
    }
    if let Some(name) = &update.name {
        validate_name(name, "name")?;
    }
    if let Some(aliases) = &update.aliases {
        for alias in aliases {
            validate_name(alias, "alias")?;
        }
    }
    if let Some(Some(defaults)) = &update.generation_defaults {
        defaults
            .validate()
            .map_err(|error| ApiError::BadRequest(format!("{error:#}")))?;
    }
    if let Some(Some(lora)) = &update.lora {
        lora.validate()
            .map_err(|error| ApiError::BadRequest(format!("{error:#}")))?;
    }
    if request.default == Some(false) && current.is_default {
        return Err(ApiError::BadRequest(
            "A default model must remain selected; choose another default model instead"
                .to_string(),
        ));
    }
    let updated = catalog::update(&pool, &resolved, update)
        .await
        .map_err(|error| ApiError::BadRequest(format!("{error:#}")))?
        .ok_or(ApiError::NotFound)?;
    if request.default == Some(true) && !catalog::set_default(&pool, &resolved).await? {
        return Err(ApiError::NotFound);
    }
    let updated = if request.default == Some(true) {
        catalog::get(&pool, &resolved)
            .await?
            .ok_or(ApiError::NotFound)?
    } else {
        updated
    };
    Ok(Json(ModelView::from_info(updated)))
}

async fn remove_model(
    State(pool): State<SqlitePool>,
    Extension(manager): Extension<Arc<SplashManager>>,
    Path(key): Path<String>,
    headers: HeaderMap,
    request: Request,
) -> ApiResult<Json<serde_json::Value>> {
    require_role(&pool, &headers, Role::Admin).await?;
    let resolved = catalog::resolve_key(&pool, &key)
        .await?
        .ok_or(ApiError::NotFound)?;
    if manager.loaded_model_key().as_deref() == Some(resolved.as_str()) {
        return Err(ApiError::Conflict(
            "Model is currently loaded; switch to another model first".to_string(),
        ));
    }
    if manager.has_active_requests_for(&resolved) {
        return Err(ApiError::Conflict(
            "Requests for this model are still running".to_string(),
        ));
    }
    if manager.is_download_active(&resolved) {
        return Err(ApiError::Conflict(
            "A download for this model is still running".to_string(),
        ));
    }
    let body = read_optional_json::<RemoveModelRequest>(request).await?;
    let new_default = body.and_then(|body| body.new_default);
    let removed = catalog::remove(&pool, &resolved, new_default.as_deref())
        .await
        .map_err(|error| ApiError::BadRequest(format!("{error:#}")))?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(json!({
        "object": "model.remove",
        "key": removed.key,
        "removed": removed,
    })))
}

async fn start_download(
    State(pool): State<SqlitePool>,
    Extension(manager): Extension<Arc<SplashManager>>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    require_role(&pool, &headers, Role::Admin).await?;
    let model = require_model(&pool, &key).await?;
    let value = manager
        .start_download(model)
        .await
        .map_err(|error| ApiError::Conflict(format!("{error:#}")))?;
    Ok(Json(value))
}

async fn cancel_download(
    State(pool): State<SqlitePool>,
    Extension(manager): Extension<Arc<SplashManager>>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    require_role(&pool, &headers, Role::Admin).await?;
    let model = require_model(&pool, &key).await?;
    let value = manager
        .cancel_download(&model)
        .await
        .map_err(|error| ApiError::Conflict(format!("{error:#}")))?;
    Ok(Json(value))
}

async fn switch_model(
    State(pool): State<SqlitePool>,
    Extension(manager): Extension<Arc<SplashManager>>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    require_role(&pool, &headers, Role::Admin).await?;
    let model = require_model(&pool, &key).await?;
    let value = manager
        .switch_model(model)
        .await
        .map_err(|error| ApiError::Conflict(format!("{error:#}")))?;
    Ok(Json(value))
}

async fn lora_availability(
    State(pool): State<SqlitePool>,
    Extension(manager): Extension<Arc<SplashManager>>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    require_role(&pool, &headers, Role::Admin).await?;
    let model = require_model(&pool, &key).await?;
    let value = manager
        .lora_availability(&model)
        .await
        .map_err(|error| ApiError::Conflict(format!("{error:#}")))?;
    Ok(Json(value))
}

async fn download_lora(
    State(pool): State<SqlitePool>,
    Extension(manager): Extension<Arc<SplashManager>>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    require_role(&pool, &headers, Role::Admin).await?;
    let model = require_model(&pool, &key).await?;
    let value = manager
        .download_lora(&model)
        .await
        .map_err(|error| ApiError::Conflict(format!("{error:#}")))?;
    Ok(Json(value))
}

async fn delete_model_weights(
    State(pool): State<SqlitePool>,
    Extension(manager): Extension<Arc<SplashManager>>,
    Path(key): Path<String>,
    headers: HeaderMap,
    Json(request): Json<WeightDeleteRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    require_role(&pool, &headers, Role::Admin).await?;
    let removed = catalog::list_removed(&pool)
        .await?
        .into_iter()
        .find(|model| model.key == key)
        .ok_or(ApiError::NotFound)?;
    if request.confirm.trim() != removed.key {
        return Err(ApiError::BadRequest(format!(
            "To delete the weights, confirm with the model key \"{}\"",
            removed.key
        )));
    }
    let active = catalog::list(&pool).await?;
    if active
        .iter()
        .any(|model| model.hugging_face_id == removed.hugging_face_id)
    {
        return Err(ApiError::Conflict(
            "Weights are still used by an active catalog model".to_string(),
        ));
    }
    if manager.loaded_model_key().as_deref() == Some(removed.key.as_str())
        || manager.is_download_active(&removed.key)
    {
        return Err(ApiError::Conflict(
            "Model is currently loaded or downloading".to_string(),
        ));
    }
    let model_id = removed.hugging_face_id.clone();
    let removal = tokio::task::spawn_blocking(move || crate::weights::remove_model(&model_id))
        .await
        .map_err(|_| ApiError::Internal)?
        .map_err(|error| ApiError::Conflict(format!("{error:#}")))?;
    Ok(Json(json!({
        "object": "model.weights.delete",
        "key": removed.key,
        "id": removed.id,
        "huggingFaceId": removed.hugging_face_id,
        "name": removed.name,
        "pinOwnersRemoved": removal.pin_owners_removed,
        "pinsRemoved": removal.pins_removed,
        "snapshotsRemoved": removal.snapshots_removed,
        "blobsRemoved": removal.blobs_removed,
        "bytesFreed": removal.bytes_freed,
        "resolvedRemoved": removal.resolved_removed,
    })))
}

async fn require_model(pool: &SqlitePool, key: &str) -> ApiResult<catalog::Model> {
    let resolved = catalog::resolve_key(pool, key)
        .await?
        .ok_or(ApiError::NotFound)?;
    let info = catalog::get(pool, &resolved)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(catalog::Model {
        key: info.key,
        hugging_face_id: info.hugging_face_id,
        name: info.name,
    })
}

async fn read_optional_json<T: serde::de::DeserializeOwned>(
    request: Request,
) -> ApiResult<Option<T>> {
    let bytes = to_bytes(request.into_body(), 1024 * 1024)
        .await
        .map_err(|_| ApiError::BadRequest("Invalid or oversized request body".to_string()))?;
    if bytes.is_empty() {
        return Ok(None);
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| ApiError::BadRequest("Request body must be valid JSON".to_string()))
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
    let info = catalog::get(&pool, &model.key).await?;
    let defaults = info
        .as_ref()
        .and_then(|info| info.generation_defaults.as_ref());
    let body = catalog::rewrite_model_body_with_defaults(&body, &model.key, defaults)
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

fn validate_model_id(value: &str, field: &str) -> Result<(), ApiError> {
    if value.is_empty()
        || value.len() > 256
        || value.trim() != value
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(ApiError::BadRequest(format!(
            "{field} must contain 1 to 256 printable non-whitespace characters"
        )));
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

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    #[tokio::test]
    async fn router_builds_with_all_routes() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::db::init(&pool).await.unwrap();
        let stats = Arc::new(crate::stats::Stats::load(pool.clone()).await);
        let manager = Arc::new(SplashManager::new(
            pool.clone(),
            crate::splash::SplashConfig {
                command: "splash".into(),
                port: 18001,
                api_key: "test-key".into(),
                start_timeout: std::time::Duration::from_secs(1),
                shutdown_timeout: std::time::Duration::from_secs(1),
            },
            stats,
        ));
        let _router = router(pool, manager);
    }
}
