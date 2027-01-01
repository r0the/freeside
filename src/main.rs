mod api;
mod auth;
mod catalog;
mod db;
mod dependencies;
mod lora;
mod model_presets;
mod splash;
mod splash_output;
mod stats;
mod tunnel;
mod weights;

use std::env;
use std::{net::SocketAddr, sync::Arc};

use anyhow::{Result, bail};
use axum::extract::Request;
use axum::http::HeaderValue;
use axum::http::header::CACHE_CONTROL;
use axum::middleware::{self, Next};
use axum::response::Response;
use sqlx::sqlite::SqlitePoolOptions;
use tokio::{sync::watch, task::JoinSet};
use tower_http::services::ServeDir;

#[tokio::main]
async fn main() -> Result<()> {
    let database_url = env::var("FREESIDE_DATABASE_URL")
        .unwrap_or_else(|_| "sqlite:freeside.db?mode=rwc".to_string());
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&database_url)
        .await?;
    db::init(&pool).await?;
    db::ensure_bootstrap_admin(&pool).await?;
    catalog::ensure_default_from_env(&pool).await?;
    match splash::repair_missing_capabilities(&pool).await {
        Ok(0) => {}
        Ok(count) => println!("Repaired model capabilities for {count} model(s)"),
        Err(error) => eprintln!("Failed to repair model capabilities: {error:#}"),
    }
    let stats = Arc::new(stats::Stats::load(pool.clone()).await);
    let splash = Arc::new(splash::SplashManager::new(
        pool.clone(),
        splash::SplashConfig::from_env()?,
        stats,
    ));
    let splash_shutdown = splash.clone();

    let app = api::router(pool, splash)
        .fallback_service(ServeDir::new("web"))
        .layer(middleware::from_fn(revalidate_web_assets));
    let addr: SocketAddr = env::var("FREESIDE_LISTEN")
        .unwrap_or_else(|_| "127.0.0.1:8000".to_string())
        .parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("Freeside listening on http://{addr}");

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut tasks = JoinSet::new();
    let mut local_shutdown = shutdown_rx.clone();
    let local_app = app.clone();
    tasks.spawn(async move {
        axum::serve(listener, local_app)
            .with_graceful_shutdown(async move {
                let _ = local_shutdown.wait_for(|shutdown| *shutdown).await;
            })
            .await
    });

    if let Some(tunnel) = tunnel::TunnelConfig::from_env()? {
        let tunnel_app = tunnel::with_allowlist(app, tunnel.allowed);
        let tunnel_listener = tokio::net::TcpListener::bind(tunnel.listen).await?;
        println!("Freeside tunnel listener on http://{}", tunnel.listen);
        let mut tunnel_shutdown = shutdown_rx.clone();
        tasks.spawn(async move {
            axum::serve(
                tunnel_listener,
                tunnel_app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = tunnel_shutdown.wait_for(|shutdown| *shutdown).await;
            })
            .await
        });
    }

    tokio::select! {
        _ = shutdown_signal() => {}
        result = tasks.join_next() => {
            match result {
                Some(Ok(Ok(()))) => bail!("HTTP server stopped unexpectedly"),
                Some(Ok(Err(error))) => return Err(error.into()),
                Some(Err(error)) => return Err(error.into()),
                None => bail!("No HTTP listener running"),
            }
        }
    }
    splash_shutdown.begin_shutdown().await;
    let _ = shutdown_tx.send(true);
    let drain = async {
        while let Some(result) = tasks.join_next().await {
            result??;
        }
        Ok::<(), anyhow::Error>(())
    };
    match tokio::time::timeout(splash_shutdown.shutdown_timeout(), drain).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            splash_shutdown.shutdown().await;
            return Err(error);
        }
        Err(_) => {
            tasks.abort_all();
            while let Some(result) = tasks.join_next().await {
                let _ = result;
            }
        }
    }
    splash_shutdown.shutdown().await;
    Ok(())
}

async fn revalidate_web_assets(request: Request, next: Next) -> Response {
    let is_api = request.uri().path().starts_with("/api/");
    let mut response = next.run(request).await;
    if !is_api && !response.headers().contains_key(CACHE_CONTROL) {
        response
            .headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    response
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}
