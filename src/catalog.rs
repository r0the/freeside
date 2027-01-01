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

#[derive(Debug, Clone)]
pub struct ModelInput {
    /// OpenAI-compatible model id; defaults to `hugging_face_id` when absent.
    pub id: Option<String>,
    pub hugging_face_id: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub generation_defaults: Option<GenerationDefaults>,
    pub lora: Option<Lora>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub key: String,
    pub id: String,
    pub hugging_face_id: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub is_default: bool,
    pub generation_defaults: Option<GenerationDefaults>,
    pub lora: Option<Lora>,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ModelUpdate {
    pub id: Option<String>,
    pub name: Option<String>,
    pub aliases: Option<Vec<String>>,
    pub generation_defaults: Option<Option<GenerationDefaults>>,
    pub lora: Option<Option<Lora>>,
}

impl ModelUpdate {
    pub fn is_empty(&self) -> bool {
        self.id.is_none()
            && self.name.is_none()
            && self.aliases.is_none()
            && self.generation_defaults.is_none()
            && self.lora.is_none()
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
        if let Some(aliases) = &self.aliases {
            for alias in aliases {
                if alias.trim().is_empty() || alias.trim() != alias {
                    bail!("aliases must be non-empty values without surrounding whitespace");
                }
            }
        }
        if let Some(Some(defaults)) = &self.generation_defaults {
            defaults.validate()?;
        }
        if let Some(Some(lora)) = &self.lora {
            lora.validate()?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovedModel {
    pub key: String,
    pub id: String,
    pub hugging_face_id: String,
    pub name: String,
    pub aliases: Vec<String>,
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
    for alias in &input.aliases {
        if alias.trim().is_empty() || alias.trim() != alias {
            bail!("aliases must be non-empty values without surrounding whitespace");
        }
    }
    if let Some(defaults) = &input.generation_defaults {
        defaults.validate()?;
    }
    if let Some(lora) = &input.lora {
        lora.validate()?;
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

async fn aliases_for(pool: &SqlitePool, key: &str) -> Result<Vec<String>> {
    Ok(
        sqlx::query_scalar("SELECT alias FROM model_aliases WHERE model_key = ? ORDER BY alias")
            .bind(key)
            .fetch_all(pool)
            .await?,
    )
}

type ModelRow = (
    String,
    String,
    String,
    String,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
);

async fn info_from_row(pool: &SqlitePool, row: ModelRow) -> Result<ModelInfo> {
    let (key, id, hugging_face_id, name, is_default, generation_defaults, lora, created_at) = row;
    Ok(ModelInfo {
        aliases: aliases_for(pool, &key).await?,
        key,
        id,
        hugging_face_id,
        name,
        is_default: is_default != 0,
        generation_defaults: parse_generation_defaults(generation_defaults)?,
        lora: parse_lora(lora)?,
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

/// Resolves a requested model name. Precedence:
/// 1. the OpenAI-compatible model id (`models.id`),
/// 2. a configured alias,
/// 3. legacy fallbacks: internal key, display name, Hugging Face id.
pub async fn resolve_key(pool: &SqlitePool, requested: &str) -> Result<Option<String>> {
    let by_id: Option<String> = sqlx::query_scalar("SELECT key FROM models WHERE id = ? LIMIT 1")
        .bind(requested)
        .fetch_optional(pool)
        .await?;
    if by_id.is_some() {
        return Ok(by_id);
    }
    let alias: Option<String> = sqlx::query_scalar(
        "SELECT m.key FROM models m
         JOIN model_aliases a ON a.model_key = m.key
         WHERE a.alias = ? LIMIT 1",
    )
    .bind(requested)
    .fetch_optional(pool)
    .await?;
    if alias.is_some() {
        return Ok(alias);
    }
    let fallback: Option<String> = sqlx::query_scalar(
        "SELECT key FROM models WHERE key = ? OR name = ? OR hugging_face_id = ? LIMIT 1",
    )
    .bind(requested)
    .bind(requested)
    .bind(requested)
    .fetch_optional(pool)
    .await?;
    Ok(fallback)
}

pub async fn resolve(pool: &SqlitePool, requested: Option<&str>) -> Result<Model> {
    let key = match requested {
        Some(requested) if !requested.is_empty() => resolve_key(pool, requested).await?,
        _ => {
            sqlx::query_scalar("SELECT key FROM models WHERE is_default = 1 LIMIT 1")
                .fetch_optional(pool)
                .await?
        }
    };
    let Some(key) = key else {
        bail!("Model not found");
    };
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT hugging_face_id, name FROM models WHERE key = ?")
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
        "SELECT key, id, hugging_face_id, name, is_default, generation_defaults, lora, created_at
         FROM models WHERE key = ?",
    )
    .bind(key)
    .fetch_optional(pool)
    .await?;
    match row {
        Some(row) => Ok(Some(info_from_row(pool, row).await?)),
        None => Ok(None),
    }
}

pub async fn list(pool: &SqlitePool) -> Result<Vec<ModelInfo>> {
    let rows = sqlx::query_as::<_, ModelRow>(
        "SELECT key, id, hugging_face_id, name, is_default, generation_defaults, lora, created_at
         FROM models ORDER BY name",
    )
    .fetch_all(pool)
    .await?;
    let mut models = Vec::with_capacity(rows.len());
    for row in rows {
        models.push(info_from_row(pool, row).await?);
    }
    Ok(models)
}

pub async fn list_removed(pool: &SqlitePool) -> Result<Vec<RemovedModel>> {
    let rows: Vec<(String, String, String, String, String, String)> = sqlx::query_as(
        "SELECT key, id, hugging_face_id, name, aliases, deleted_at
         FROM removed_models ORDER BY deleted_at DESC, name",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(key, id, hugging_face_id, name, aliases, deleted_at)| RemovedModel {
                key,
                id,
                hugging_face_id,
                name,
                aliases: serde_json::from_str(&aliases).unwrap_or_default(),
                deleted_at,
            },
        )
        .collect())
}

/// Ensures an identifier does not collide with another catalog model.
async fn ensure_identifier_available(
    pool: &SqlitePool,
    own_key: &str,
    identifier: &str,
    field: &str,
) -> Result<()> {
    let other: Option<String> = sqlx::query_scalar(
        "SELECT key FROM models
         WHERE key != ? AND (key = ? OR name = ? OR id = ? OR hugging_face_id = ?)
         LIMIT 1",
    )
    .bind(own_key)
    .bind(identifier)
    .bind(identifier)
    .bind(identifier)
    .bind(identifier)
    .fetch_optional(pool)
    .await?;
    let alias_owner: Option<String> = sqlx::query_scalar(
        "SELECT model_key FROM model_aliases WHERE model_key != ? AND alias = ? LIMIT 1",
    )
    .bind(own_key)
    .bind(identifier)
    .fetch_optional(pool)
    .await?;
    if other.is_some() || alias_owner.is_some() {
        bail!("{field} \"{identifier}\" is already used by another model");
    }
    Ok(())
}

async fn ensure_identifiers_available(
    pool: &SqlitePool,
    own_key: &str,
    id: &str,
    aliases: &[String],
) -> Result<()> {
    ensure_identifier_available(pool, own_key, id, "id").await?;
    for alias in aliases {
        ensure_identifier_available(pool, own_key, alias, "alias").await?;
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
    ensure_identifiers_available(pool, &key, &id, &input.aliases).await?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM models")
        .fetch_one(pool)
        .await?;
    let is_default = make_default || count == 0;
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
         (key, id, hugging_face_id, name, is_default, generation_defaults, lora, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&key)
    .bind(&id)
    .bind(&input.hugging_face_id)
    .bind(&input.name)
    .bind(if is_default { 1 } else { 0 })
    .bind(&generation_defaults)
    .bind(&lora)
    .bind(crate::stats::now_iso())
    .execute(&mut *transaction)
    .await?;
    for alias in &input.aliases {
        sqlx::query("INSERT INTO model_aliases (model_key, alias) VALUES (?, ?)")
            .bind(&key)
            .bind(alias)
            .execute(&mut *transaction)
            .await?;
    }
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
    let next_aliases = update
        .aliases
        .clone()
        .unwrap_or_else(|| current.aliases.clone());
    ensure_identifiers_available(pool, key, &next_id, &next_aliases).await?;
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
    if let Some(aliases) = &update.aliases {
        sqlx::query("DELETE FROM model_aliases WHERE model_key = ?")
            .bind(key)
            .execute(&mut *transaction)
            .await?;
        for alias in aliases {
            sqlx::query("INSERT INTO model_aliases (model_key, alias) VALUES (?, ?)")
                .bind(key)
                .bind(alias)
                .execute(&mut *transaction)
                .await?;
        }
    }
    transaction.commit().await?;
    get(pool, key).await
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
        let Some(target) = resolve_key(pool, requested).await? else {
            bail!("New default model not found");
        };
        if target == key {
            bail!("The new default model must differ from the removed model");
        }
        Some(target)
    } else {
        None
    };

    let aliases = serde_json::to_string(&current.aliases)?;
    let mut transaction = pool.begin().await?;
    sqlx::query(
        "INSERT INTO removed_models (key, id, hugging_face_id, name, aliases)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&current.key)
    .bind(&current.id)
    .bind(&current.hugging_face_id)
    .bind(&current.name)
    .bind(&aliases)
    .execute(&mut *transaction)
    .await?;
    sqlx::query("DELETE FROM model_aliases WHERE model_key = ?")
        .bind(key)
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
        aliases: current.aliases,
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

    fn input(hugging_face_id: &str, name: &str, aliases: &[&str]) -> ModelInput {
        ModelInput {
            id: None,
            hugging_face_id: hugging_face_id.into(),
            name: name.into(),
            aliases: aliases.iter().map(|alias| alias.to_string()).collect(),
            generation_defaults: None,
            lora: None,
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
        sqlx::query("INSERT INTO model_aliases (model_key, alias) VALUES ('model-1', 'alias')")
            .execute(&pool)
            .await?;

        let model = resolve(&pool, Some("alias")).await?;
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
        let rewritten = rewrite_model_body(br#"{"model":"alias","messages":[]}"#, &model.key)?;
        let value: serde_json::Value = serde_json::from_slice(&rewritten)?;
        assert_eq!(value["model"], "model-1");
        Ok(())
    }

    #[tokio::test]
    async fn defaults_openai_id_and_resolves_by_id_then_alias() -> Result<()> {
        let pool = test_pool().await?;
        let created = add(&pool, input("org/upstream", "Upstream", &["up"]), true).await?;
        assert_eq!(created.id, "org/upstream");
        assert_eq!(created.hugging_face_id, "org/upstream");

        let mut custom = input("org/other", "Custom", &["other-alias"]);
        custom.id = Some("custom-id".into());
        let custom = add(&pool, custom, false).await?;
        assert_eq!(custom.id, "custom-id");
        assert_eq!(custom.hugging_face_id, "org/other");
        assert_eq!(
            resolve_key(&pool, "custom-id").await?.as_deref(),
            Some(custom.key.as_str())
        );
        assert_eq!(
            resolve_key(&pool, "other-alias").await?.as_deref(),
            Some(custom.key.as_str())
        );
        // Legacy fallbacks still work.
        assert_eq!(
            resolve_key(&pool, "org/other").await?.as_deref(),
            Some(custom.key.as_str())
        );
        assert_eq!(
            resolve_key(&pool, &custom.key).await?.as_deref(),
            Some(custom.key.as_str())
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
    async fn rejects_colliding_identifiers() -> Result<()> {
        let pool = test_pool().await?;
        let first = add(&pool, input("org/one", "One", &["one"]), true).await?;
        let _second = add(&pool, input("org/two", "Two", &["two"]), false).await?;
        let mut duplicate = input("org/three", "Three", &[]);
        duplicate.id = Some("two".into());
        assert!(add(&pool, duplicate, false).await.is_err());
        assert!(
            update(
                &pool,
                &first.key,
                ModelUpdate {
                    id: Some("two".into()),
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
        let first = add(&pool, input("org/one", "One", &["one"]), false).await?;
        let second = add(&pool, input("org/two", "Two", &[]), false).await?;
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
        let mut new_model = input("org/typed", "Typed", &["typed"]);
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
                aliases: Some(vec!["alias-a".into(), "alias-b".into()]),
                ..ModelUpdate::default()
            },
        )
        .await?
        .unwrap();
        assert_eq!(renamed.key, created.key);
        assert_eq!(renamed.name, "Renamed");
        assert_eq!(renamed.aliases, vec!["alias-a", "alias-b"]);
        assert_eq!(
            resolve_key(&pool, "alias-a").await?.as_deref(),
            Some(created.key.as_str())
        );
        assert!(resolve_key(&pool, "typed").await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn updates_and_clears_all_editable_fields() -> Result<()> {
        let pool = test_pool().await?;
        let mut new_model = input("org/typed", "Typed", &["typed"]);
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
                aliases: Some(vec!["edited".into()]),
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
            },
        )
        .await?
        .unwrap();
        assert_eq!(updated.id, "org/edited");
        assert_eq!(updated.hugging_face_id, created.hugging_face_id);
        assert_eq!(updated.name, "Edited");
        assert_eq!(updated.aliases, vec!["edited"]);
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
    async fn removes_to_tombstone_and_reassigns_default() -> Result<()> {
        let pool = test_pool().await?;
        let first = add(&pool, input("org/one", "One", &["one"]), false).await?;
        let second = add(&pool, input("org/two", "Two", &[]), false).await?;
        let removed = remove(&pool, &first.key, Some(&second.key)).await?.unwrap();
        assert_eq!(removed.key, first.key);
        assert_eq!(removed.aliases, vec!["one"]);
        assert!(!removed.deleted_at.is_empty());
        let active = list(&pool).await?;
        assert_eq!(active.len(), 1);
        assert!(active[0].is_default);
        let tombstones = list_removed(&pool).await?;
        assert_eq!(tombstones.len(), 1);
        assert_eq!(tombstones[0].key, first.key);
        assert!(resolve_key(&pool, "one").await?.is_none());
        assert!(remove(&pool, &second.key, None).await.is_err());
        Ok(())
    }
}
