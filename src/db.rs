use std::env;

use anyhow::{Context, Result, bail};
use sqlx::SqlitePool;

use crate::auth::{Role, hash_password};

pub async fn init(pool: &SqlitePool) -> Result<()> {
    for statement in [
        "CREATE TABLE IF NOT EXISTS users (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            username TEXT NOT NULL UNIQUE,
            password_hash TEXT NOT NULL,
            created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
        )",
        "CREATE TABLE IF NOT EXISTS user_roles (
            user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            role TEXT NOT NULL CHECK (role IN ('admin', 'api', 'chat')),
            PRIMARY KEY (user_id, role)
        )",
        "CREATE TABLE IF NOT EXISTS api_keys (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            key_hash TEXT NOT NULL UNIQUE,
            created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
        )",
        "CREATE TABLE IF NOT EXISTS api_key_roles (
            api_key_id INTEGER NOT NULL REFERENCES api_keys(id) ON DELETE CASCADE,
            role TEXT NOT NULL CHECK (role IN ('admin', 'api', 'chat')),
            PRIMARY KEY (api_key_id, role)
        )",
        "CREATE TABLE IF NOT EXISTS sessions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            token_hash TEXT NOT NULL UNIQUE,
            expires_at INTEGER NOT NULL,
            created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
        )",
        "CREATE TABLE IF NOT EXISTS models (
            key TEXT PRIMARY KEY,
            id TEXT NOT NULL,
            hugging_face_id TEXT NOT NULL,
            name TEXT NOT NULL UNIQUE,
            is_default INTEGER NOT NULL DEFAULT 0,
            active INTEGER NOT NULL DEFAULT 1,
            generation_defaults TEXT,
            lora TEXT,
            capabilities TEXT,
            max_completion_tokens INTEGER,
            created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
        )",
        "CREATE TABLE IF NOT EXISTS removed_models (
            key TEXT PRIMARY KEY,
            id TEXT NOT NULL,
            hugging_face_id TEXT NOT NULL,
            name TEXT NOT NULL,
            deleted_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
        )",
        "CREATE TABLE IF NOT EXISTS request_stats (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            finished_ms INTEGER NOT NULL,
            model_key TEXT,
            model TEXT NOT NULL,
            duration_ms REAL NOT NULL,
            outcome TEXT NOT NULL,
            tokens_in REAL,
            tokens_out REAL,
            ttft_ms REAL,
            prefill_tok_per_sec REAL,
            decode_tok_per_sec REAL
        )",
        "CREATE INDEX IF NOT EXISTS idx_request_stats_finished_ms
         ON request_stats (finished_ms)",
    ] {
        sqlx::query(statement).execute(pool).await?;
    }
    migrate_models_table(pool).await?;
    Ok(())
}

/// Adds the typed catalog columns to databases created by older releases.
async fn migrate_models_table(pool: &SqlitePool) -> Result<()> {
    add_missing_columns(
        pool,
        "models",
        &[
            ("active", "INTEGER NOT NULL DEFAULT 1"),
            ("generation_defaults", "TEXT"),
            ("lora", "TEXT"),
            ("capabilities", "TEXT"),
            ("max_completion_tokens", "INTEGER"),
            ("created_at", "TEXT NOT NULL DEFAULT ''"),
        ],
    )
    .await?;
    rename_upstream_id_columns(pool, "models").await?;
    rename_upstream_id_columns(pool, "removed_models").await?;
    drop_legacy_aliases(pool).await?;
    Ok(())
}

/// Model aliases were removed; drop their storage from older databases.
async fn drop_legacy_aliases(pool: &SqlitePool) -> Result<()> {
    sqlx::query("DROP TABLE IF EXISTS model_aliases")
        .execute(pool)
        .await?;
    let columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('removed_models')")
            .fetch_all(pool)
            .await?;
    if columns.iter().any(|name| name == "aliases") {
        sqlx::query("ALTER TABLE removed_models DROP COLUMN aliases")
            .execute(pool)
            .await?;
    }
    Ok(())
}

async fn add_missing_columns(
    pool: &SqlitePool,
    table: &str,
    columns: &[(&str, &str)],
) -> Result<()> {
    let existing: Vec<String> =
        sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{table}')"))
            .fetch_all(pool)
            .await?;
    for (column, definition) in columns {
        if !existing.iter().any(|name| name == column) {
            sqlx::query(&format!(
                "ALTER TABLE {table} ADD COLUMN {column} {definition}"
            ))
            .execute(pool)
            .await?;
        }
    }
    Ok(())
}

/// Older releases stored the Hugging Face model id in `id`. The OpenAI model id
/// now lives in `id` and the upstream id in `hugging_face_id`; existing rows keep
/// their old value as the OpenAI id by default.
async fn rename_upstream_id_columns(pool: &SqlitePool, table: &str) -> Result<()> {
    let existing: Vec<String> =
        sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{table}')"))
            .fetch_all(pool)
            .await?;
    let has_hugging_face_id = existing.iter().any(|name| name == "hugging_face_id");
    let mut has_id = existing.iter().any(|name| name == "id");
    if !has_hugging_face_id {
        if has_id {
            sqlx::query(&format!(
                "ALTER TABLE {table} RENAME COLUMN id TO hugging_face_id"
            ))
            .execute(pool)
            .await?;
            has_id = false;
        } else {
            sqlx::query(&format!(
                "ALTER TABLE {table} ADD COLUMN hugging_face_id TEXT NOT NULL DEFAULT ''"
            ))
            .execute(pool)
            .await?;
        }
    }
    if !has_id {
        sqlx::query(&format!(
            "ALTER TABLE {table} ADD COLUMN id TEXT NOT NULL DEFAULT ''"
        ))
        .execute(pool)
        .await?;
    }
    sqlx::query(&format!(
        "UPDATE {table} SET id = hugging_face_id WHERE id = ''"
    ))
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn ensure_bootstrap_admin(pool: &SqlitePool) -> Result<()> {
    let user_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(pool)
        .await?;

    if user_count == 0 {
        let username = env::var("FREESIDE_ADMIN_USERNAME")
            .context("FREESIDE_ADMIN_USERNAME must be set when the database has no users")?;
        let password = env::var("FREESIDE_ADMIN_PASSWORD")
            .context("FREESIDE_ADMIN_PASSWORD must be set when the database has no users")?;
        if password.len() < 12 {
            bail!("FREESIDE_ADMIN_PASSWORD must contain at least 12 characters");
        }
        let password_hash = hash_password(&password)?;
        let mut transaction = pool.begin().await?;
        let user_id = sqlx::query("INSERT INTO users (username, password_hash) VALUES (?, ?)")
            .bind(username)
            .bind(password_hash)
            .execute(&mut *transaction)
            .await?
            .last_insert_rowid();
        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES (?, ?)")
            .bind(user_id)
            .bind(Role::Admin.as_str())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
    } else {
        let admin_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM user_roles WHERE role = 'admin'")
                .fetch_one(pool)
                .await?;
        if admin_count == 0 {
            bail!("At least one administrator role is required");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    #[tokio::test]
    async fn initializes_schema() -> Result<()> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        init(&pool).await?;

        let tables: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'table'
               AND name IN ('users', 'user_roles', 'api_keys', 'api_key_roles', 'sessions', 'models', 'removed_models', 'request_stats')",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(tables, 8);
        let aliases_table: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'model_aliases'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(aliases_table, 0);
        let columns: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info('models')
             WHERE name IN ('active', 'generation_defaults', 'lora', 'created_at', 'hugging_face_id',
                            'capabilities', 'max_completion_tokens')",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(columns, 7);
        Ok(())
    }

    #[tokio::test]
    async fn migrates_existing_models_table() -> Result<()> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        sqlx::query(
            "CREATE TABLE models (
                key TEXT PRIMARY KEY,
                id TEXT NOT NULL,
                name TEXT NOT NULL UNIQUE,
                is_default INTEGER NOT NULL DEFAULT 0
            )",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO models (key, id, name, is_default)
             VALUES ('model-1', 'org/model', 'Model', 1)",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "CREATE TABLE model_aliases (
                model_key TEXT NOT NULL,
                alias TEXT NOT NULL UNIQUE,
                PRIMARY KEY (model_key, alias)
            )",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "CREATE TABLE removed_models (
                key TEXT PRIMARY KEY,
                id TEXT NOT NULL,
                name TEXT NOT NULL,
                aliases TEXT NOT NULL DEFAULT '[]',
                deleted_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
            )",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO removed_models (key, id, name) VALUES ('model-0', 'org/old', 'Old')",
        )
        .execute(&pool)
        .await?;
        init(&pool).await?;
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('models') ORDER BY cid")
                .fetch_all(&pool)
                .await?;
        for expected in [
            "active",
            "generation_defaults",
            "lora",
            "created_at",
            "hugging_face_id",
            "id",
        ] {
            assert!(columns.iter().any(|column| column == expected));
        }
        let (id, hugging_face_id): (String, String) =
            sqlx::query_as("SELECT id, hugging_face_id FROM models WHERE key = 'model-1'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(id, "org/model");
        assert_eq!(hugging_face_id, "org/model");
        let active: i64 = sqlx::query_scalar("SELECT active FROM models WHERE key = 'model-1'")
            .fetch_one(&pool)
            .await?;
        assert_eq!(active, 1);
        let (id, hugging_face_id): (String, String) =
            sqlx::query_as("SELECT id, hugging_face_id FROM removed_models WHERE key = 'model-0'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(id, "org/old");
        assert_eq!(hugging_face_id, "org/old");
        let removed_columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('removed_models')")
                .fetch_all(&pool)
                .await?;
        assert!(!removed_columns.iter().any(|name| name == "aliases"));
        let aliases_table: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'model_aliases'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(aliases_table, 0);
        Ok(())
    }
}
