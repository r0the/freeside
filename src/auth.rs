use std::{
    collections::HashMap,
    str::FromStr,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, anyhow};
use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use axum::http::{
    HeaderMap,
    header::{AUTHORIZATION, COOKIE},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{RngCore, rngs::OsRng};
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Admin,
    Api,
    Chat,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Api => "api",
            Self::Chat => "chat",
        }
    }

    pub fn allows(self, required: Self) -> bool {
        match (self, required) {
            (Self::Admin, _) => true,
            (Self::Api, Self::Admin) => false,
            (Self::Api, _) => true,
            (Self::Chat, Self::Chat) => true,
            (Self::Chat, _) => false,
        }
    }
}

impl FromStr for Role {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "admin" => Ok(Self::Admin),
            "api" => Ok(Self::Api),
            "chat" => Ok(Self::Chat),
            _ => Err(format!("unknown role: {value}")),
        }
    }
}

const LOGIN_RATE_LIMIT_MAX_FAILURES: usize = 5;
const LOGIN_RATE_LIMIT_WINDOW: Duration = Duration::from_secs(15 * 60);

/// Tracks failed login attempts per username for a short time window.
#[derive(Debug, Default)]
pub struct LoginRateLimiter {
    failures: Mutex<HashMap<String, Vec<Instant>>>,
}

impl LoginRateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_limited(&self, username: &str) -> bool {
        let now = Instant::now();
        let mut failures = self
            .failures
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let (limited, remove) = match failures.get_mut(username) {
            Some(attempts) => {
                attempts.retain(|attempt| now.duration_since(*attempt) < LOGIN_RATE_LIMIT_WINDOW);
                (
                    attempts.len() >= LOGIN_RATE_LIMIT_MAX_FAILURES,
                    attempts.is_empty(),
                )
            }
            None => (false, false),
        };
        if remove {
            failures.remove(username);
        }
        limited
    }

    pub fn record_failure(&self, username: &str) {
        let now = Instant::now();
        let mut failures = self
            .failures
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let attempts = failures.entry(username.to_string()).or_default();
        attempts.retain(|attempt| now.duration_since(*attempt) < LOGIN_RATE_LIMIT_WINDOW);
        if attempts.len() < LOGIN_RATE_LIMIT_MAX_FAILURES {
            attempts.push(now);
        }
    }

    pub fn reset(&self, username: &str) {
        let mut failures = self
            .failures
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        failures.remove(username);
    }
}

/// A valid Argon2 hash used to keep unknown-user logins on the same
/// verification path as known users with a wrong password.
pub fn dummy_password_hash() -> &'static str {
    static DUMMY_HASH: OnceLock<String> = OnceLock::new();
    DUMMY_HASH.get_or_init(|| {
        hash_password(&random_token()).expect("failed to create dummy password hash")
    })
}

pub fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Ok(Argon2::default()
        .hash_password(password.as_bytes(), &salt)?
        .to_string())
}

pub fn verify_password(password: &str, encoded: &str) -> Result<bool> {
    let hash = PasswordHash::new(encoded)?;
    match Argon2::default().verify_password(password.as_bytes(), &hash) {
        Ok(()) => Ok(true),
        Err(argon2::password_hash::Error::Password) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub fn random_token() -> String {
    let mut bytes = [0_u8; 32];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn hash_token(token: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes()))
}

#[derive(Debug, Clone, Copy)]
pub enum PrincipalKind {
    User(i64),
    ApiKey(i64),
}

impl PrincipalKind {
    pub fn id(self) -> i64 {
        match self {
            Self::User(id) | Self::ApiKey(id) => id,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::User(_) => "user",
            Self::ApiKey(_) => "api_key",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Principal {
    pub kind: PrincipalKind,
    pub name: String,
    pub roles: Vec<Role>,
}

impl Principal {
    pub fn allows(&self, required: Role) -> bool {
        self.roles.iter().any(|role| role.allows(required))
    }
}

pub async fn authenticate(pool: &SqlitePool, headers: &HeaderMap) -> Result<Option<Principal>> {
    if let Some(token) = bearer_token(headers) {
        return api_key_principal(pool, &token).await;
    }
    if let Some(token) = session_token(headers) {
        return session_principal(pool, &token).await;
    }
    Ok(None)
}

pub fn session_token(headers: &HeaderMap) -> Option<String> {
    let cookies = headers.get(COOKIE)?.to_str().ok()?;
    cookies.split(';').find_map(|part| {
        let (name, value) = part.trim().split_once('=')?;
        (name == "freeside_session").then(|| value.to_string())
    })
}

pub async fn delete_session(pool: &SqlitePool, token: &str) -> Result<()> {
    sqlx::query("DELETE FROM sessions WHERE token_hash = ?")
        .bind(hash_token(token))
        .execute(pool)
        .await?;
    Ok(())
}

pub fn unix_time() -> Result<i64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64)
}

pub async fn user_roles(pool: &SqlitePool, user_id: i64) -> Result<Vec<Role>> {
    let values: Vec<String> = sqlx::query_scalar("SELECT role FROM user_roles WHERE user_id = ?")
        .bind(user_id)
        .fetch_all(pool)
        .await?;
    parse_roles(values)
}

pub async fn api_key_roles(pool: &SqlitePool, api_key_id: i64) -> Result<Vec<Role>> {
    let values: Vec<String> =
        sqlx::query_scalar("SELECT role FROM api_key_roles WHERE api_key_id = ?")
            .bind(api_key_id)
            .fetch_all(pool)
            .await?;
    parse_roles(values)
}

fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    value.strip_prefix("Bearer ").map(str::to_string)
}

async fn api_key_principal(pool: &SqlitePool, token: &str) -> Result<Option<Principal>> {
    let row =
        sqlx::query_as::<_, (i64, String)>("SELECT id, name FROM api_keys WHERE key_hash = ?")
            .bind(hash_token(token))
            .fetch_optional(pool)
            .await?;
    let Some((id, name)) = row else {
        return Ok(None);
    };
    let roles = api_key_roles(pool, id).await?;
    Ok(Some(Principal {
        kind: PrincipalKind::ApiKey(id),
        name,
        roles,
    }))
}

async fn session_principal(pool: &SqlitePool, token: &str) -> Result<Option<Principal>> {
    let row = sqlx::query_as::<_, (i64, String)>(
        "SELECT u.id, u.username
         FROM sessions s
         JOIN users u ON u.id = s.user_id
         WHERE s.token_hash = ? AND s.expires_at > ?",
    )
    .bind(hash_token(token))
    .bind(unix_time()?)
    .fetch_optional(pool)
    .await?;
    let Some((id, name)) = row else {
        return Ok(None);
    };
    let roles = user_roles(pool, id).await?;
    Ok(Some(Principal {
        kind: PrincipalKind::User(id),
        name,
        roles,
    }))
}

fn parse_roles(values: Vec<String>) -> Result<Vec<Role>> {
    values
        .into_iter()
        .map(|value| Role::from_str(&value).map_err(|error| anyhow!(error)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_permissions_match_the_policy() {
        assert!(Role::Admin.allows(Role::Admin));
        assert!(Role::Admin.allows(Role::Chat));
        assert!(Role::Api.allows(Role::Api));
        assert!(Role::Api.allows(Role::Chat));
        assert!(!Role::Api.allows(Role::Admin));
        assert!(Role::Chat.allows(Role::Chat));
        assert!(!Role::Chat.allows(Role::Api));
        assert!(!Role::Chat.allows(Role::Admin));
    }

    #[test]
    fn password_hashes_verify_only_the_original_password() -> Result<()> {
        let encoded = hash_password("correct horse battery staple")?;
        assert!(verify_password("correct horse battery staple", &encoded)?);
        assert!(!verify_password("wrong password", &encoded)?);
        Ok(())
    }

    #[test]
    fn login_rate_limiter_limits_and_resets_failures() {
        let limiter = LoginRateLimiter::new();
        for _ in 0..LOGIN_RATE_LIMIT_MAX_FAILURES {
            limiter.record_failure("alice");
        }
        assert!(limiter.is_limited("alice"));
        assert!(!limiter.is_limited("bob"));
        limiter.reset("alice");
        assert!(!limiter.is_limited("alice"));
    }

    #[test]
    fn dummy_password_hash_supports_the_verification_path() -> Result<()> {
        assert!(!verify_password(
            "not-the-dummy-password",
            dummy_password_hash()
        )?);
        Ok(())
    }

    #[test]
    fn tokens_are_random_and_only_hashes_are_stored() {
        let token = random_token();
        assert_ne!(token, random_token());
        assert_eq!(hash_token(&token), hash_token(&token));
        assert_ne!(hash_token(&token), token);
    }
}
