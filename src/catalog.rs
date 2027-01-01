use std::env;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

#[derive(Debug, Clone)]
pub struct Model {
    pub key: String,
    /// Upstream model id used by Splash and the Hugging Face cache.
    pub hugging_face_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GenerationDefaults {
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<u64>,
}

impl GenerationDefaults {
    pub fn validate(&self) -> Result<()> {
        if let Some(value) = self.temperature
            && (!value.is_finite() || !(0.0..=2.0).contains(&value))
        {
            bail!("generationDefaults.temperature must be between 0 and 2");
        }
        if let Some(value) = self.top_p
            && (!value.is_finite() || !(0.0..=1.0).contains(&value))
        {
            bail!("generationDefaults.topP must be between 0 and 1");
        }
        Ok(())
    }

    fn is_empty(&self) -> bool {
        self.temperature.is_none() && self.top_p.is_none() && self.top_k.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Lora {
    pub id: String,
    pub revision: Option<String>,
    pub path: Option<String>,
}

impl Lora {
    pub fn validate(&self) -> Result<()> {
        if self.id.trim().is_empty() || self.id.trim() != self.id {
            bail!("lora.id must be a non-empty value without surrounding whitespace");
        }
        validate_lora_location(&self.id, "lora.id")?;
        if let Some(revision) = &self.revision {
            if revision.trim().is_empty() || revision.trim() != revision {
                bail!("lora.revision must be non-empty without surrounding whitespace");
            }
            validate_lora_location(revision, "lora.revision")?;
        }
        if let Some(path) = &self.path {
            if path.trim().is_empty() || path.trim() != path {
                bail!("lora.path must be non-empty without surrounding whitespace");
            }
            validate_lora_location(path, "lora.path")?;
        }
        Ok(())
    }
}

fn validate_lora_location(value: &str, field: &str) -> Result<()> {
    let lower = value.to_ascii_lowercase();
    if lower.contains("://")
        || ["http:", "https:", "file:", "ftp:", "mailto:", "data:"]
            .iter()
            .any(|scheme| lower.starts_with(scheme))
    {
        bail!("{field} must not be a URL");
    }
    if value.replace('\\', "/").split('/').any(|part| part == "..") {
        bail!("{field} must not contain path traversal");
    }
    Ok(())
}

/// Model metadata observed from Splash and published via the OpenAI-compatible
/// `/v1/models` endpoint (in OpenRouter shape). Stored as JSON in the catalog.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelCapabilities {
    pub context_length: Option<u64>,
    pub input_modalities: Option<Vec<String>>,
    pub reasoning: Option<ReasoningCapabilities>,
}

impl ModelCapabilities {
    pub fn is_empty(&self) -> bool {
        self.context_length.is_none() && self.input_modalities.is_none() && self.reasoning.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReasoningCapabilities {
    pub default_enabled: bool,
    pub mandatory: bool,
    pub supported_efforts: Vec<String>,
    pub default_effort: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ModelInput {
    /// OpenAI-compatible model id; defaults to `hugging_face_id` when absent.
    pub id: Option<String>,
    pub hugging_face_id: String,
    pub name: String,
    pub generation_defaults: Option<GenerationDefaults>,
    pub lora: Option<Lora>,
    pub max_completion_tokens: Option<u64>,
    pub active: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub key: String,
    pub id: String,
    pub hugging_face_id: String,
    pub name: String,
    pub is_default: bool,
    pub active: bool,
    pub generation_defaults: Option<GenerationDefaults>,
    pub lora: Option<Lora>,
    pub capabilities: Option<ModelCapabilities>,
    pub max_completion_tokens: Option<u64>,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ModelUpdate {
    pub id: Option<String>,
    pub name: Option<String>,
    pub active: Option<bool>,
    pub generation_defaults: Option<Option<GenerationDefaults>>,
    pub lora: Option<Option<Lora>>,
    pub max_completion_tokens: Option<Option<u64>>,
}

impl ModelUpdate {
    pub fn is_empty(&self) -> bool {
        self.id.is_none()
            && self.name.is_none()
            && self.active.is_none()
            && self.generation_defaults.is_none()
            && self.lora.is_none()
            && self.max_completion_tokens.is_none()
    }

    fn validate(&self) -> Result<()> {
        if let Some(id) = &self.id
            && (id.trim().is_empty() || id.trim() != id)
        {
            bail!("id must be a non-empty value without surrounding whitespace");
        }
        if let Some(name) = &self.name
            && (name.trim().is_empty() || name.trim() != name)
        {
            bail!("name must be a non-empty value without surrounding whitespace");
        }
        if let Some(Some(defaults)) = &self.generation_defaults {
            defaults.validate()?;
        }
        if let Some(Some(lora)) = &self.lora {
            lora.validate()?;
        }
        if let Some(Some(value)) = self.max_completion_tokens {
            validate_max_completion_tokens(value)?;
        }
        Ok(())
    }
}

pub const MAX_COMPLETION_TOKENS_LIMIT: u64 = 10_000_000;

pub fn validate_max_completion_tokens(value: u64) -> Result<()> {
    if value == 0 || value > MAX_COMPLETION_TOKENS_LIMIT {
        bail!("maxCompletionTokens must be between 1 and {MAX_COMPLETION_TOKENS_LIMIT}");
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovedModel {
    pub key: String,
    pub id: String,
    pub hugging_face_id: String,
    pub name: String,
    pub deleted_at: String,
}

fn validate_input(input: &ModelInput) -> Result<()> {
    if let Some(id) = &input.id
        && (id.trim().is_empty() || id.trim() != id)
    {
        bail!("id must be a non-empty value without surrounding whitespace");
    }
    if input.hugging_face_id.trim().is_empty()
        || input.hugging_face_id.trim() != input.hugging_face_id
    {
        bail!("huggingFaceId must be a non-empty value without surrounding whitespace");
    }
    if input.name.trim().is_empty() || input.name.trim() != input.name {
        bail!("name must be a non-empty value without surrounding whitespace");
    }
    if let Some(defaults) = &input.generation_defaults {
        defaults.validate()?;
    }
    if let Some(lora) = &input.lora {
        lora.validate()?;
    }
    if let Some(value) = input.max_completion_tokens {
        validate_max_completion_tokens(value)?;
    }
    Ok(())
}

fn parse_generation_defaults(raw: Option<String>) -> Result<Option<GenerationDefaults>> {
    raw.map(|value| serde_json::from_str(&value))
        .transpose()
        .map_err(Into::into)
}

fn parse_lora(raw: Option<String>) -> Result<Option<Lora>> {
    raw.map(|value| serde_json::from_str(&value))
        .transpose()
        .map_err(Into::into)
}

fn parse_capabilities(raw: Option<String>) -> Result<Option<ModelCapabilities>> {
    raw.map(|value| serde_json::from_str(&value))
        .transpose()
        .map_err(Into::into)
}

type ModelRow = (
    String,
    String,
    String,
    String,
    i64,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
);

fn info_from_row(row: ModelRow) -> Result<ModelInfo> {
    let (
        key,
        id,
        hugging_face_id,
        name,
        is_default,
        active,
        generation_defaults,
        lora,
        created_at,
        capabilities,
        max_completion_tokens,
    ) = row;
    Ok(ModelInfo {
        key,
        id,
        hugging_face_id,
        name,
        is_default: is_default != 0,
        active: active != 0,
        generation_defaults: parse_generation_defaults(generation_defaults)?,
        lora: parse_lora(lora)?,
        capabilities: parse_capabilities(capabilities)?,
        max_completion_tokens: max_completion_tokens.map(|value| value.max(0) as u64),
        created_at,
    })
}

pub async fn ensure_default_from_env(pool: &SqlitePool) -> Result<()> {
    let Some(model) = env::var("FREESIDE_SPLASH_MODEL").ok() else {
        return Ok(());
    };
    if model.is_empty() {
        bail!("FREESIDE_SPLASH_MODEL must not be empty");
    }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM models")
        .fetch_one(pool)
        .await?;
    if count == 0 {
        sqlx::query(
            "INSERT INTO models (key, id, hugging_face_id, name, is_default, created_at)
             VALUES (?, ?, ?, ?, 1, ?)",
        )
        .bind("model-1")
        .bind(&model)
        .bind(&model)
        .bind(&model)
        .bind(crate::stats::now_iso())
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Resolves an OpenAI API `model` value. Precedence: `id`, then `name`.
/// Inactive models are not valid request targets.
pub async fn resolve_key(pool: &SqlitePool, requested: &str) -> Result<Option<String>> {
    resolve_key_with_status(pool, requested, true).await
}

async fn resolve_key_with_status(
    pool: &SqlitePool,
    requested: &str,
    active_only: bool,
) -> Result<Option<String>> {
    let by_id: Option<String> = if active_only {
        sqlx::query_scalar("SELECT key FROM models WHERE id = ? AND active = 1 LIMIT 1")
            .bind(requested)
            .fetch_optional(pool)
            .await?
    } else {
        sqlx::query_scalar("SELECT key FROM models WHERE id = ? LIMIT 1")
            .bind(requested)
            .fetch_optional(pool)
            .await?
    };
    if by_id.is_some() {
        return Ok(by_id);
    }
    let by_name: Option<String> = if active_only {
        sqlx::query_scalar("SELECT key FROM models WHERE name = ? AND active = 1 LIMIT 1")
            .bind(requested)
            .fetch_optional(pool)
            .await?
    } else {
        sqlx::query_scalar("SELECT key FROM models WHERE name = ? LIMIT 1")
            .bind(requested)
            .fetch_optional(pool)
            .await?
    };
    Ok(by_name)
}

/// Resolves an administration path segment: internal key first, then OpenAI
/// `id` and display `name`. Inactive models remain manageable here.
pub async fn resolve_admin_key(pool: &SqlitePool, requested: &str) -> Result<Option<String>> {
    let by_key: Option<String> = sqlx::query_scalar("SELECT key FROM models WHERE key = ? LIMIT 1")
        .bind(requested)
        .fetch_optional(pool)
        .await?;
    if by_key.is_some() {
        return Ok(by_key);
    }
    resolve_key_with_status(pool, requested, false).await
}

pub async fn resolve(pool: &SqlitePool, requested: Option<&str>) -> Result<Model> {
    let key = match requested {
        Some(requested) if !requested.is_empty() => resolve_key(pool, requested).await?,
        _ => {
            sqlx::query_scalar("SELECT key FROM models WHERE is_default = 1 AND active = 1 LIMIT 1")
                .fetch_optional(pool)
                .await?
        }
    };
    let Some(key) = key else {
        bail!("Model not found");
    };
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT hugging_face_id, name FROM models WHERE key = ? AND active = 1")
            .bind(&key)
            .fetch_optional(pool)
            .await?;
    let Some((hugging_face_id, name)) = row else {
        bail!("Model not found");
    };
    Ok(Model {
        key,
        hugging_face_id,
        name,
    })
}

pub async fn get(pool: &SqlitePool, key: &str) -> Result<Option<ModelInfo>> {
    let row = sqlx::query_as::<_, ModelRow>(
        "SELECT key, id, hugging_face_id, name, is_default, active, generation_defaults, lora, created_at,
                capabilities, max_completion_tokens
         FROM models WHERE key = ?",
    )
    .bind(key)
    .fetch_optional(pool)
    .await?;
    match row {
        Some(row) => Ok(Some(info_from_row(row)?)),
        None => Ok(None),
    }
}

pub async fn list(pool: &SqlitePool) -> Result<Vec<ModelInfo>> {
    let rows = sqlx::query_as::<_, ModelRow>(
        "SELECT key, id, hugging_face_id, name, is_default, active, generation_defaults, lora, created_at,
                capabilities, max_completion_tokens
         FROM models ORDER BY name",
    )
    .fetch_all(pool)
    .await?;
    let mut models = Vec::with_capacity(rows.len());
    for row in rows {
        models.push(info_from_row(row)?);
    }
    Ok(models)
}

pub async fn list_removed(pool: &SqlitePool) -> Result<Vec<RemovedModel>> {
    let rows: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT key, id, hugging_face_id, name, deleted_at
         FROM removed_models ORDER BY deleted_at DESC, name",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(key, id, hugging_face_id, name, deleted_at)| RemovedModel {
                key,
                id,
                hugging_face_id,
                name,
                deleted_at,
            },
        )
        .collect())
}

/// Ensures the OpenAI model id does not collide with another catalog model.
async fn ensure_model_id_available(pool: &SqlitePool, own_key: &str, id: &str) -> Result<()> {
    let other: Option<String> = sqlx::query_scalar(
        "SELECT key FROM models
         WHERE key != ? AND (key = ? OR name = ? OR id = ?)
         LIMIT 1",
    )
    .bind(own_key)
    .bind(id)
    .bind(id)
    .bind(id)
    .fetch_optional(pool)
    .await?;
    if other.is_some() {
        bail!("id \"{id}\" is already used by another model");
    }
    Ok(())
}

/// Ensures a display name does not shadow another model's OpenAI id.
async fn ensure_name_available(pool: &SqlitePool, own_key: &str, name: &str) -> Result<()> {
    let other: Option<String> =
        sqlx::query_scalar("SELECT key FROM models WHERE key != ? AND id = ? LIMIT 1")
            .bind(own_key)
            .bind(name)
            .fetch_optional(pool)
            .await?;
    if other.is_some() {
        bail!("name \"{name}\" conflicts with another model's id");
    }
    Ok(())
}

pub async fn add(pool: &SqlitePool, input: ModelInput, make_default: bool) -> Result<ModelInfo> {
    validate_input(&input)?;
    let key = format!("model-{}", crate::auth::random_token());
    let id = input
        .id
        .clone()
        .unwrap_or_else(|| input.hugging_face_id.clone());
    ensure_model_id_available(pool, &key, &id).await?;
    ensure_name_available(pool, &key, &input.name).await?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM models")
        .fetch_one(pool)
        .await?;
    let is_default = make_default || count == 0;
    let active = input.active.unwrap_or(true);
    let generation_defaults = input
        .generation_defaults
        .as_ref()
        .filter(|defaults| !defaults.is_empty())
        .map(serde_json::to_string)
        .transpose()?;
    let lora = input.lora.as_ref().map(serde_json::to_string).transpose()?;

    let mut transaction = pool.begin().await?;
    if is_default && count > 0 {
        sqlx::query("UPDATE models SET is_default = 0 WHERE is_default = 1")
            .execute(&mut *transaction)
            .await?;
    }
    sqlx::query(
        "INSERT INTO models
         (key, id, hugging_face_id, name, is_default, active, generation_defaults, lora, created_at,
          max_completion_tokens)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&key)
    .bind(&id)
    .bind(&input.hugging_face_id)
    .bind(&input.name)
    .bind(if is_default { 1 } else { 0 })
    .bind(if active { 1 } else { 0 })
    .bind(&generation_defaults)
    .bind(&lora)
    .bind(crate::stats::now_iso())
    .bind(input.max_completion_tokens.map(|value| value as i64))
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    get(pool, &key)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Added model disappeared"))
}

pub async fn set_default(pool: &SqlitePool, key: &str) -> Result<bool> {
    let exists: Option<String> = sqlx::query_scalar("SELECT key FROM models WHERE key = ?")
        .bind(key)
        .fetch_optional(pool)
        .await?;
    if exists.is_none() {
        return Ok(false);
    }
    let mut transaction = pool.begin().await?;
    sqlx::query("UPDATE models SET is_default = 0 WHERE is_default = 1")
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE models SET is_default = 1 WHERE key = ?")
        .bind(key)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(true)
}

pub async fn update(
    pool: &SqlitePool,
    key: &str,
    update: ModelUpdate,
) -> Result<Option<ModelInfo>> {
    update.validate()?;
    let Some(current) = get(pool, key).await? else {
        return Ok(None);
    };
    let next_id = update.id.clone().unwrap_or_else(|| current.id.clone());
    ensure_model_id_available(pool, key, &next_id).await?;
    if let Some(name) = &update.name {
        ensure_name_available(pool, key, name).await?;
    }
    let generation_defaults: Option<Option<String>> = match &update.generation_defaults {
        None => None,
        Some(None) => Some(None),
        Some(Some(defaults)) if defaults.is_empty() => Some(None),
        Some(Some(defaults)) => Some(Some(serde_json::to_string(defaults)?)),
    };
    let lora: Option<Option<String>> = match &update.lora {
        None => None,
        Some(None) => Some(None),
        Some(Some(lora)) => Some(Some(serde_json::to_string(lora)?)),
    };

    let mut transaction = pool.begin().await?;
    if let Some(id) = &update.id {
        sqlx::query("UPDATE models SET id = ? WHERE key = ?")
            .bind(id)
            .bind(key)
            .execute(&mut *transaction)
            .await?;
    }
    if let Some(name) = &update.name {
        sqlx::query("UPDATE models SET name = ? WHERE key = ?")
            .bind(name)
            .bind(key)
            .execute(&mut *transaction)
            .await?;
    }
    if let Some(active) = update.active {
        sqlx::query("UPDATE models SET active = ? WHERE key = ?")
            .bind(if active { 1 } else { 0 })
            .bind(key)
            .execute(&mut *transaction)
            .await?;
    }
    if let Some(value) = generation_defaults {
        sqlx::query("UPDATE models SET generation_defaults = ? WHERE key = ?")
            .bind(value)
            .bind(key)
            .execute(&mut *transaction)
            .await?;
    }
    if let Some(value) = lora {
        sqlx::query("UPDATE models SET lora = ? WHERE key = ?")
            .bind(value)
            .bind(key)
            .execute(&mut *transaction)
            .await?;
    }
    if let Some(value) = update.max_completion_tokens {
        sqlx::query("UPDATE models SET max_completion_tokens = ? WHERE key = ?")
            .bind(value.map(|value| value as i64))
            .bind(key)
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    get(pool, key).await
}

/// Stores metadata observed from Splash for a catalog model.
pub async fn set_capabilities(
    pool: &SqlitePool,
    key: &str,
    capabilities: &ModelCapabilities,
) -> Result<()> {
    let value = serde_json::to_string(capabilities)?;
    sqlx::query("UPDATE models SET capabilities = ? WHERE key = ?")
        .bind(value)
        .bind(key)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn remove(
    pool: &SqlitePool,
    key: &str,
    new_default: Option<&str>,
) -> Result<Option<RemovedModel>> {
    let Some(current) = get(pool, key).await? else {
        return Ok(None);
    };
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM models")
        .fetch_one(pool)
        .await?;
    if count <= 1 {
        bail!("The last model cannot be removed");
    }
    let replacement = if current.is_default {
        let Some(requested) = new_default.filter(|value| !value.trim().is_empty()) else {
            bail!("A new default model is required when removing the default model");
        };
        let Some(target) = resolve_admin_key(pool, requested).await? else {
            bail!("New default model not found");
        };
        if target == key {
            bail!("The new default model must differ from the removed model");
        }
        Some(target)
    } else {
        None
    };

    let mut transaction = pool.begin().await?;
    sqlx::query(
        "INSERT INTO removed_models (key, id, hugging_face_id, name)
         VALUES (?, ?, ?, ?)",
    )
    .bind(&current.key)
    .bind(&current.id)
    .bind(&current.hugging_face_id)
    .bind(&current.name)
    .execute(&mut *transaction)
    .await?;
    sqlx::query("DELETE FROM models WHERE key = ?")
        .bind(key)
        .execute(&mut *transaction)
        .await?;
    if let Some(target) = &replacement {
        sqlx::query("UPDATE models SET is_default = 0 WHERE is_default = 1")
            .execute(&mut *transaction)
            .await?;
        sqlx::query("UPDATE models SET is_default = 1 WHERE key = ?")
            .bind(target)
            .execute(&mut *transaction)
            .await?;
    }
    let deleted_at: String =
        sqlx::query_scalar("SELECT deleted_at FROM removed_models WHERE key = ?")
            .bind(key)
            .fetch_one(&mut *transaction)
            .await?;
    transaction.commit().await?;
    Ok(Some(RemovedModel {
        key: current.key,
        id: current.id,
        hugging_face_id: current.hugging_face_id,
        name: current.name,
        deleted_at,
    }))
}

#[allow(dead_code)]
pub fn rewrite_model_body(body: &[u8], key: &str) -> Result<Vec<u8>> {
    rewrite_model_body_with_defaults(body, key, None)
}

pub fn rewrite_model_body_with_defaults(
    body: &[u8],
    key: &str,
    defaults: Option<&GenerationDefaults>,
) -> Result<Vec<u8>> {
    let mut value: serde_json::Value = serde_json::from_slice(body)?;
    value["model"] = serde_json::json!(key);
    if let Some(defaults) = defaults
        && let Some(object) = value.as_object_mut()
    {
        if let Some(temperature) = defaults.temperature
            && !object.contains_key("temperature")
        {
            object.insert("temperature".into(), serde_json::json!(temperature));
        }
        if let Some(top_p) = defaults.top_p
            && !object.contains_key("top_p")
        {
            object.insert("top_p".into(), serde_json::json!(top_p));
        }
        if let Some(top_k) = defaults.top_k
            && !object.contains_key("top_k")
        {
            object.insert("top_k".into(), serde_json::json!(top_k));
        }
    }
    Ok(serde_json::to_vec(&value)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn test_pool() -> Result<SqlitePool> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        crate::db::init(&pool).await?;
        Ok(pool)
    }

    fn input(hugging_face_id: &str, name: &str) -> ModelInput {
        ModelInput {
            id: None,
            hugging_face_id: hugging_face_id.into(),
            name: name.into(),
            generation_defaults: None,
            lora: None,
            max_completion_tokens: None,
            active: None,
        }
    }

    #[tokio::test]
    async fn resolves_default_and_rewrites_model() -> Result<()> {
        let pool = test_pool().await?;
        sqlx::query(
            "INSERT INTO models (key, id, hugging_face_id, name, is_default)
             VALUES ('model-1', 'org/model', 'org/model', 'Model', 1)",
        )
        .execute(&pool)
        .await?;

        let model = resolve(&pool, Some("Model")).await?;
        assert_eq!(model.key, "model-1");
        assert_eq!(model.hugging_face_id, "org/model");
        let info = get(&pool, "model-1").await?.unwrap();
        assert_eq!(info.id, "org/model");
        assert_eq!(
            resolve_key(&pool, "Model").await?.as_deref(),
            Some("model-1")
        );
        assert_eq!(
            resolve_key(&pool, "org/model").await?.as_deref(),
            Some("model-1")
        );
        // Internal key and Hugging Face id are not OpenAI request names.
        assert!(resolve_key(&pool, "model-1").await?.is_none());
        assert_eq!(
            resolve_admin_key(&pool, "model-1").await?.as_deref(),
            Some("model-1")
        );
        let rewritten = rewrite_model_body(br#"{"model":"Model","messages":[]}"#, &model.key)?;
        let value: serde_json::Value = serde_json::from_slice(&rewritten)?;
        assert_eq!(value["model"], "model-1");
        Ok(())
    }

    #[tokio::test]
    async fn defaults_openai_id_and_resolves_by_id_then_name() -> Result<()> {
        let pool = test_pool().await?;
        let created = add(&pool, input("org/upstream", "Upstream"), true).await?;
        assert_eq!(created.id, "org/upstream");
        assert_eq!(created.hugging_face_id, "org/upstream");

        let mut custom = input("org/other", "Custom");
        custom.id = Some("custom-id".into());
        let custom = add(&pool, custom, false).await?;
        assert_eq!(custom.id, "custom-id");
        assert_eq!(custom.hugging_face_id, "org/other");
        assert_eq!(
            resolve_key(&pool, "custom-id").await?.as_deref(),
            Some(custom.key.as_str())
        );
        assert_eq!(
            resolve_key(&pool, "Custom").await?.as_deref(),
            Some(custom.key.as_str())
        );
        // Only id and name resolve; the Hugging Face id does not.
        assert!(resolve_key(&pool, "org/other").await?.is_none());
        assert_eq!(
            resolve_admin_key(&pool, "org/other").await?.as_deref(),
            None
        );

        // Editing the OpenAI id keeps the upstream id stable.
        let renamed = update(
            &pool,
            &custom.key,
            ModelUpdate {
                id: Some("renamed-id".into()),
                ..ModelUpdate::default()
            },
        )
        .await?
        .unwrap();
        assert_eq!(renamed.id, "renamed-id");
        assert_eq!(renamed.hugging_face_id, "org/other");
        assert!(resolve_key(&pool, "custom-id").await?.is_none());
        assert_eq!(
            resolve_key(&pool, "renamed-id").await?.as_deref(),
            Some(custom.key.as_str())
        );
        Ok(())
    }

    #[tokio::test]
    async fn inactive_models_are_excluded_from_requests_but_remain_admin_manageable() -> Result<()>
    {
        let pool = test_pool().await?;
        let first = add(&pool, input("org/one", "One"), true).await?;
        let mut second_input = input("org/two", "Two");
        second_input.active = Some(false);
        let second = add(&pool, second_input, false).await?;
        assert!(!second.active);
        assert_eq!(list(&pool).await?.len(), 2);

        assert!(resolve_key(&pool, "org/two").await?.is_none());
        assert!(resolve_key(&pool, "Two").await?.is_none());
        assert!(resolve(&pool, Some("Two")).await.is_err());
        assert_eq!(
            resolve_admin_key(&pool, "Two").await?.as_deref(),
            Some(second.key.as_str())
        );
        assert_eq!(
            resolve_admin_key(&pool, "org/two").await?.as_deref(),
            Some(second.key.as_str())
        );

        let reactivated = update(
            &pool,
            &second.key,
            ModelUpdate {
                active: Some(true),
                ..ModelUpdate::default()
            },
        )
        .await?
        .unwrap();
        assert!(reactivated.active);
        assert_eq!(
            resolve_key(&pool, "Two").await?.as_deref(),
            Some(second.key.as_str())
        );

        let deactivated = update(
            &pool,
            &first.key,
            ModelUpdate {
                active: Some(false),
                ..ModelUpdate::default()
            },
        )
        .await?
        .unwrap();
        assert!(!deactivated.active);
        assert!(resolve(&pool, None).await.is_err());
        assert_eq!(resolve(&pool, Some("Two")).await?.key, second.key);
        Ok(())
    }

    #[tokio::test]
    async fn rejects_colliding_identifiers() -> Result<()> {
        let pool = test_pool().await?;
        let first = add(&pool, input("org/one", "One"), true).await?;
        let _second = add(&pool, input("org/two", "Two"), false).await?;
        let mut duplicate = input("org/three", "Three");
        duplicate.id = Some("org/two".into());
        assert!(add(&pool, duplicate, false).await.is_err());
        let mut duplicate_name = input("org/four", "Two");
        duplicate_name.id = Some("four".into());
        assert!(add(&pool, duplicate_name, false).await.is_err());
        assert!(
            update(
                &pool,
                &first.key,
                ModelUpdate {
                    id: Some("Two".into()),
                    ..ModelUpdate::default()
                },
            )
            .await
            .is_err()
        );
        assert!(
            update(
                &pool,
                &first.key,
                ModelUpdate {
                    name: Some("org/two".into()),
                    ..ModelUpdate::default()
                },
            )
            .await
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn applies_generation_defaults_without_overriding_explicit_values() -> Result<()> {
        let defaults = GenerationDefaults {
            temperature: Some(0.7),
            top_p: Some(0.9),
            top_k: Some(40),
        };
        let rewritten = rewrite_model_body_with_defaults(
            br#"{"model":"alias","temperature":0.2,"messages":[]}"#,
            "model-1",
            Some(&defaults),
        )?;
        let value: serde_json::Value = serde_json::from_slice(&rewritten)?;
        assert_eq!(value["model"], "model-1");
        assert_eq!(value["temperature"], 0.2);
        assert_eq!(value["top_p"], 0.9);
        assert_eq!(value["top_k"], 40);
        Ok(())
    }

    #[tokio::test]
    async fn adds_lists_and_selects_default_models() -> Result<()> {
        let pool = test_pool().await?;
        let first = add(&pool, input("org/one", "One"), false).await?;
        let second = add(&pool, input("org/two", "Two"), false).await?;
        assert!(first.is_default);
        assert!(!second.is_default);
        assert!(set_default(&pool, &second.key).await?);

        let models = list(&pool).await?;
        assert_eq!(models.len(), 2);
        assert!(
            models
                .iter()
                .any(|model| model.key == second.key && model.is_default)
        );
        Ok(())
    }

    #[tokio::test]
    async fn stores_typed_fields_and_renames_with_stable_key() -> Result<()> {
        let pool = test_pool().await?;
        let mut new_model = input("org/typed", "Typed");
        new_model.generation_defaults = Some(GenerationDefaults {
            temperature: Some(0.7),
            top_p: Some(0.9),
            top_k: Some(40),
        });
        new_model.lora = Some(Lora {
            id: "owner/adapter".into(),
            revision: Some("main".into()),
            path: Some("~/loras/adapter".into()),
        });
        let created = add(&pool, new_model, true).await?;
        assert_eq!(
            created.generation_defaults.as_ref().unwrap().top_k,
            Some(40)
        );
        assert_eq!(
            created.lora.as_ref().unwrap().revision.as_deref(),
            Some("main")
        );

        let renamed = update(
            &pool,
            &created.key,
            ModelUpdate {
                name: Some("Renamed".into()),
                ..ModelUpdate::default()
            },
        )
        .await?
        .unwrap();
        assert_eq!(renamed.key, created.key);
        assert_eq!(renamed.name, "Renamed");
        assert_eq!(
            resolve_key(&pool, "Renamed").await?.as_deref(),
            Some(created.key.as_str())
        );
        assert!(resolve_key(&pool, "Typed").await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn updates_and_clears_all_editable_fields() -> Result<()> {
        let pool = test_pool().await?;
        let mut new_model = input("org/typed", "Typed");
        new_model.generation_defaults = Some(GenerationDefaults {
            temperature: Some(0.7),
            top_p: Some(0.9),
            top_k: Some(40),
        });
        new_model.lora = Some(Lora {
            id: "owner/adapter".into(),
            revision: Some("main".into()),
            path: Some("~/loras/adapter".into()),
        });
        let created = add(&pool, new_model, true).await?;

        let updated = update(
            &pool,
            &created.key,
            ModelUpdate {
                id: Some("org/edited".into()),
                name: Some("Edited".into()),
                generation_defaults: Some(Some(GenerationDefaults {
                    temperature: Some(0.2),
                    top_p: None,
                    top_k: None,
                })),
                lora: Some(Some(Lora {
                    id: "owner/other-adapter".into(),
                    revision: None,
                    path: None,
                })),
                ..ModelUpdate::default()
            },
        )
        .await?
        .unwrap();
        assert_eq!(updated.id, "org/edited");
        assert_eq!(updated.hugging_face_id, created.hugging_face_id);
        assert_eq!(updated.name, "Edited");
        assert_eq!(
            updated.generation_defaults.as_ref().unwrap().temperature,
            Some(0.2)
        );
        assert_eq!(updated.lora.as_ref().unwrap().id, "owner/other-adapter");

        let cleared = update(
            &pool,
            &created.key,
            ModelUpdate {
                generation_defaults: Some(None),
                lora: Some(None),
                ..ModelUpdate::default()
            },
        )
        .await?
        .unwrap();
        assert!(cleared.generation_defaults.is_none());
        assert!(cleared.lora.is_none());
        assert!(
            update(&pool, "missing", ModelUpdate::default())
                .await?
                .is_none()
        );
        Ok(())
    }

    #[tokio::test]
    async fn stores_and_clears_max_completion_tokens_and_capabilities() -> Result<()> {
        let pool = test_pool().await?;
        let mut created = input("org/one", "One");
        created.max_completion_tokens = Some(32768);
        let created = add(&pool, created, true).await?;
        assert_eq!(created.max_completion_tokens, Some(32768));

        let capabilities = ModelCapabilities {
            context_length: Some(131072),
            input_modalities: Some(vec!["text".into(), "image".into()]),
            reasoning: Some(ReasoningCapabilities {
                default_enabled: true,
                mandatory: false,
                supported_efforts: vec!["none".into(), "low".into()],
                default_effort: Some("low".into()),
            }),
        };
        set_capabilities(&pool, &created.key, &capabilities).await?;
        let stored = get(&pool, &created.key).await?.unwrap();
        assert_eq!(stored.capabilities.as_ref(), Some(&capabilities));

        let updated = update(
            &pool,
            &created.key,
            ModelUpdate {
                max_completion_tokens: Some(Some(8192)),
                ..ModelUpdate::default()
            },
        )
        .await?
        .unwrap();
        assert_eq!(updated.max_completion_tokens, Some(8192));

        let cleared = update(
            &pool,
            &created.key,
            ModelUpdate {
                max_completion_tokens: Some(None),
                ..ModelUpdate::default()
            },
        )
        .await?
        .unwrap();
        assert_eq!(cleared.max_completion_tokens, None);
        assert_eq!(cleared.capabilities.as_ref(), Some(&capabilities));

        let mut invalid = input("org/two", "Two");
        invalid.max_completion_tokens = Some(0);
        assert!(add(&pool, invalid, false).await.is_err());
        let mut too_large = input("org/three", "Three");
        too_large.max_completion_tokens = Some(MAX_COMPLETION_TOKENS_LIMIT + 1);
        assert!(add(&pool, too_large, false).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn removes_to_tombstone_and_reassigns_default() -> Result<()> {
        let pool = test_pool().await?;
        let first = add(&pool, input("org/one", "One"), false).await?;
        let second = add(&pool, input("org/two", "Two"), false).await?;
        let removed = remove(&pool, &first.key, Some(&second.key)).await?.unwrap();
        assert_eq!(removed.key, first.key);
        assert_eq!(removed.id, "org/one");
        assert_eq!(removed.hugging_face_id, "org/one");
        assert!(!removed.deleted_at.is_empty());
        let active = list(&pool).await?;
        assert_eq!(active.len(), 1);
        assert!(active[0].is_default);
        let tombstones = list_removed(&pool).await?;
        assert_eq!(tombstones.len(), 1);
        assert_eq!(tombstones[0].key, first.key);
        assert!(resolve_admin_key(&pool, "org/one").await?.is_none());
        assert!(remove(&pool, &second.key, None).await.is_err());
        Ok(())
    }
}
