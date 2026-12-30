mod api;
mod auth;
mod catalog;
mod db;
mod splash;

use std::env;
use std::{net::SocketAddr, sync::Arc};

use anyhow::Result;
use axum_server::tls_rustls::RustlsConfig;
use rcgen::generate_simple_self_signed;
use rustls::crypto::aws_lc_rs;
use sqlx::sqlite::SqlitePoolOptions;
use tower_http::services::ServeDir;

#[tokio::main]
async fn main() -> Result<()> {
    let _ = aws_lc_rs::default_provider().install_default();

    let database_url = env::var("FREESIDE_DATABASE_URL")
        .unwrap_or_else(|_| "sqlite:freeside.db?mode=rwc".to_string());
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&database_url)
        .await?;
    db::init(&pool).await?;
    db::ensure_bootstrap_admin(&pool).await?;
    catalog::ensure_default_from_env(&pool).await?;
    let splash = Arc::new(splash::SplashManager::new(splash::SplashConfig::from_env()?));

    let tls = tls_config().await?;
    let app = api::router(pool, splash).fallback_service(ServeDir::new("web"));
    let addr: SocketAddr = env::var("FREESIDE_LISTEN")
        .unwrap_or_else(|_| "127.0.0.1:8443".to_string())
        .parse()?;

    println!("Freeside listening on https://{addr}");
    axum_server::bind_rustls(addr, tls)
        .serve(app.into_make_service())
        .await?;
    Ok(())
}

async fn tls_config() -> Result<RustlsConfig> {
    match (env::var("FREESIDE_TLS_CERT"), env::var("FREESIDE_TLS_KEY")) {
        (Ok(cert), Ok(key)) => Ok(RustlsConfig::from_pem_file(cert, key).await?),
        _ => {
            let certified = generate_simple_self_signed(vec![
                "localhost".to_string(),
                "127.0.0.1".to_string(),
            ])?;
            Ok(RustlsConfig::from_pem(
                certified.cert.pem().into_bytes(),
                certified.key_pair.serialize_pem().into_bytes(),
            )
            .await?)
        }
    }
}
