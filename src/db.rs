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
            name TEXT NOT NULL UNIQUE,
            is_default INTEGER NOT NULL DEFAULT 0
        )",
        "CREATE TABLE IF NOT EXISTS model_aliases (
            model_key TEXT NOT NULL REFERENCES models(key) ON DELETE CASCADE,
            alias TEXT NOT NULL UNIQUE,
            PRIMARY KEY (model_key, alias)
        )",
    ] {
        sqlx::query(statement).execute(pool).await?;
    }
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
               AND name IN ('users', 'user_roles', 'api_keys', 'api_key_roles', 'sessions', 'models', 'model_aliases')",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(tables, 7);
        Ok(())
    }
}
