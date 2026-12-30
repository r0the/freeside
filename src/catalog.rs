use std::env;

use anyhow::{Result, bail};
use sqlx::SqlitePool;

#[derive(Debug, Clone)]
pub struct Model {
    pub key: String,
    pub id: String,
}

#[derive(Debug, Clone)]
pub struct ModelInfo {
    pub key: String,
    pub id: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub is_default: bool,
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
        sqlx::query("INSERT INTO models (key, id, name, is_default) VALUES (?, ?, ?, 1)")
            .bind("model-1")
            .bind(&model)
            .bind(&model)
            .execute(pool)
            .await?;
    }
    Ok(())
}

pub async fn resolve(pool: &SqlitePool, requested: Option<&str>) -> Result<Model> {
    let row = match requested {
        Some(requested) if !requested.is_empty() => {
            let direct = sqlx::query_as::<_, (String, String, String)>(
                "SELECT key, id, name FROM models WHERE name = ? OR id = ? LIMIT 1",
            )
            .bind(requested)
            .bind(requested)
            .fetch_optional(pool)
            .await?;
            match direct {
                Some(row) => Some(row),
                None => {
                    sqlx::query_as::<_, (String, String, String)>(
                        "SELECT m.key, m.id, m.name
                         FROM models m
                         JOIN model_aliases a ON a.model_key = m.key
                         WHERE a.alias = ?
                         LIMIT 1",
                    )
                    .bind(requested)
                    .fetch_optional(pool)
                    .await?
                }
            }
        }
        _ => {
            sqlx::query_as::<_, (String, String, String)>(
                "SELECT key, id, name FROM models WHERE is_default = 1 LIMIT 1",
            )
            .fetch_optional(pool)
            .await?
        }
    };
    let Some((key, id, _name)) = row else {
        bail!("Model not found");
    };
    Ok(Model { key, id })
}

pub async fn list(pool: &SqlitePool) -> Result<Vec<ModelInfo>> {
    let rows = sqlx::query_as::<_, (String, String, String, i64)>(
        "SELECT key, id, name, is_default FROM models ORDER BY name",
    )
    .fetch_all(pool)
    .await?;
    let mut models = Vec::new();
    for (key, id, name, is_default) in rows {
        let aliases: Vec<String> =
            sqlx::query_scalar("SELECT alias FROM model_aliases WHERE model_key = ?")
                .bind(&key)
                .fetch_all(pool)
                .await?;
        models.push(ModelInfo {
            key,
            id,
            name,
            aliases,
            is_default: is_default != 0,
        });
    }
    Ok(models)
}

pub async fn add(
    pool: &SqlitePool,
    id: String,
    name: String,
    aliases: Vec<String>,
) -> Result<ModelInfo> {
    let key = format!("model-{}", crate::auth::random_token());
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM models")
        .fetch_one(pool)
        .await?;
    let is_default = count == 0;
    let mut transaction = pool.begin().await?;
    sqlx::query("INSERT INTO models (key, id, name, is_default) VALUES (?, ?, ?, ?)")
        .bind(&key)
        .bind(&id)
        .bind(&name)
        .bind(if is_default { 1 } else { 0 })
        .execute(&mut *transaction)
        .await?;
    for alias in &aliases {
        sqlx::query("INSERT INTO model_aliases (model_key, alias) VALUES (?, ?)")
            .bind(&key)
            .bind(alias)
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    Ok(ModelInfo {
        key,
        id,
        name,
        aliases,
        is_default,
    })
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

pub fn rewrite_model_body(body: &[u8], key: &str) -> Result<Vec<u8>> {
    let mut value: serde_json::Value = serde_json::from_slice(body)?;
    value["model"] = serde_json::json!(key);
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

    #[tokio::test]
    async fn resolves_default_and_rewrites_model() -> Result<()> {
        let pool = test_pool().await?;
        sqlx::query("INSERT INTO models (key, id, name, is_default) VALUES ('model-1', 'org/model', 'Model', 1)")
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO model_aliases (model_key, alias) VALUES ('model-1', 'alias')")
            .execute(&pool)
            .await?;

        let model = resolve(&pool, Some("alias")).await?;
        assert_eq!(model.key, "model-1");
        let rewritten = rewrite_model_body(br#"{"model":"alias","messages":[]}"#, &model.key)?;
        let value: serde_json::Value = serde_json::from_slice(&rewritten)?;
        assert_eq!(value["model"], "model-1");
        Ok(())
    }

    #[tokio::test]
    async fn adds_lists_and_selects_default_models() -> Result<()> {
        let pool = test_pool().await?;
        let first = add(&pool, "org/one".into(), "One".into(), vec!["one".into()]).await?;
        let second = add(&pool, "org/two".into(), "Two".into(), vec![]).await?;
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
}
