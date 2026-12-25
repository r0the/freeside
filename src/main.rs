mod body;
mod config;
mod error;
mod http;
mod json_stream;
mod logger;
mod manager;
mod shutdown;
mod splash_output;
mod stats;
mod transform;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use config::{Config, resolve_config_path};
use logger::Logger;
use manager::Manager;
use serde_json::json;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::watch;

#[derive(Parser, Debug)]
#[command(
    name = "freeside",
    version,
    about = "OpenAI-compatible model router for Splash"
)]
struct Cli {
    /// Path to the configuration file
    #[arg(long, global = true, value_name = "PFAD")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Proxy starten
    Serve,
    /// Check configuration and environment
    Doctor,
    /// Manage the LaunchAgent (macOS)
    Service {
        #[command(subcommand)]
        action: ServiceCommand,
    },
}

#[derive(Subcommand, Debug)]
enum ServiceCommand {
    /// Generate the LaunchAgent plist (does not install it automatically)
    Install {
        /// Overwrite an existing plist
        #[arg(long)]
        force: bool,
    },
}

fn main() {
    let cli = Cli::parse();
    let config_path = resolve_config_path(cli.config.as_deref());
    let result = match cli.command {
        Command::Serve => tokio::runtime::Runtime::new()
            .context("Tokio-Runtime starten")
            .and_then(|rt| rt.block_on(serve(config_path))),
        Command::Doctor => doctor(config_path),
        Command::Service { action } => service(config_path, action),
    };
    if let Err(err) = result {
        eprintln!("Error: {err:#}");
        std::process::exit(1);
    }
}

async fn serve(config_path: PathBuf) -> Result<()> {
    let cfg = Arc::new(Config::load(&config_path)?);
    let logger = Logger::new(cfg.splash.log_file.clone());
    logger.event(
        "info",
        "proxy.start",
        &format!("Freeside {} startet", env!("CARGO_PKG_VERSION")),
        Logger::with_fields(vec![
            ("configPath", json!(cfg.config_path)),
            ("models", json!(cfg.models.len())),
            (
                "listen",
                json!(format!("{}:{}", cfg.listen.host, cfg.listen.port)),
            ),
        ]),
    );

    let manager = Manager::new(cfg.clone(), logger.clone()).await;

    let local_addr = format!("{}:{}", cfg.listen.host, cfg.listen.port);
    let local_listener = TcpListener::bind(&local_addr)
        .await
        .with_context(|| format!("Could not bind local listener {local_addr}"))?;
    logger.info(
        "proxy.listen",
        &format!("Listening locally on {local_addr}"),
    );

    let mut wg_listener = None;
    if cfg.wireguard.enabled {
        let wg_addr = format!("{}:{}", cfg.wireguard.bind, cfg.wireguard.port);
        let listener = TcpListener::bind(&wg_addr)
            .await
            .with_context(|| format!("Could not bind WireGuard listener {wg_addr}"))?;
        logger.info(
            "proxy.listen",
            &format!(
                "Listening for WireGuard on {wg_addr} (allowlist: {} CIDRs)",
                cfg.wireguard.allowed.len()
            ),
        );
        wg_listener = Some(listener);
    }

    let local_state = Arc::new(http::AppState {
        manager: manager.clone(),
        require_allowlist: false,
        allow_control: true,
    });
    let local_router = http::build_router(local_state);
    let wg_router = if wg_listener.is_some() {
        let wg_state = Arc::new(http::AppState {
            manager: manager.clone(),
            require_allowlist: true,
            allow_control: true,
        });
        Some(http::build_router(wg_state))
    } else {
        None
    };

    let (tx, rx) = watch::channel(false);
    let local_task = tokio::spawn(serve_listener(local_listener, local_router, rx.clone()));
    let wg_task = match (wg_listener, wg_router) {
        (Some(listener), Some(router)) => {
            let rx2 = rx.clone();
            Some(tokio::spawn(serve_listener(listener, router, rx2)))
        }
        _ => None,
    };

    wait_for_shutdown().await;
    logger.info("proxy.stop", "Shutdown-Signal empfangen");
    let shutdown_started = Instant::now();
    let total_budget = Duration::from_millis(
        cfg.shutdown
            .grace_ms
            .saturating_add(cfg.splash.shutdown_timeout_ms),
    ) + Duration::from_secs(5);

    // Immediately stop accepting work and reject queued requests, then ask
    // the listeners to drain in-flight requests within the grace period.
    manager.begin_shutdown().await;
    let _ = tx.send(true);

    let grace = Duration::from_millis(cfg.shutdown.grace_ms);
    let local_abort = local_task.abort_handle();
    let wg_abort = wg_task.as_ref().map(|task| task.abort_handle());
    let mut join_fut = Box::pin(async move {
        let local_result = local_task.await;
        let wg_result = match wg_task {
            Some(task) => Some(task.await),
            None => None,
        };
        (local_result, wg_result)
    });

    let mut listener_timeout = false;
    let joined = match tokio::time::timeout(grace, &mut join_fut).await {
        Ok(result) => Some(result),
        Err(_) => {
            logger.warn(
                "proxy.shutdown.forced",
                &format!(
                    "Grace period of {} ms expired; cancelling remaining requests and streams",
                    cfg.shutdown.grace_ms
                ),
                serde_json::Map::new(),
            );
            manager.force_shutdown().await;
            match tokio::time::timeout(Duration::from_secs(2), &mut join_fut).await {
                Ok(result) => Some(result),
                Err(_) => {
                    local_abort.abort();
                    if let Some(abort) = wg_abort {
                        abort.abort();
                    }
                    listener_timeout = true;
                    logger.error(
                        "proxy.shutdown.listeners_timeout",
                        "Listener tasks did not stop after forced shutdown; aborted",
                        serde_json::Map::new(),
                    );
                    None
                }
            }
        }
    };

    let remaining = total_budget.saturating_sub(shutdown_started.elapsed());
    let cleanup = if remaining.is_zero() {
        Err(())
    } else {
        tokio::time::timeout(remaining, manager.finish_shutdown())
            .await
            .map_err(|_| ())
    };
    let mut cleanup_timed_out = false;
    if cleanup.is_err() {
        cleanup_timed_out = true;
        manager.emergency_cleanup();
        logger.error(
            "proxy.shutdown.timeout",
            "Overall shutdown deadline expired; performed emergency cleanup",
            serde_json::Map::new(),
        );
    }

    if let Some((local_result, wg_result)) = joined {
        let local = local_result.context("Lokaler Listener-Task fehlgeschlagen")?;
        let _ = wg_result;
        local?;
    }
    if cleanup_timed_out {
        bail!(
            "shutdown exceeded its overall deadline of {} ms",
            total_budget.as_millis()
        );
    }
    if listener_timeout {
        bail!("listener tasks did not stop within the shutdown deadline");
    }
    Ok(())
}

async fn serve_listener(
    listener: TcpListener,
    router: axum::Router,
    mut rx: watch::Receiver<bool>,
) -> Result<()> {
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        if !*rx.borrow() {
            let _ = rx.changed().await;
        }
    })
    .await
    .context("Listener terminated")
}

async fn wait_for_shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

fn doctor(config_path: PathBuf) -> Result<()> {
    let cfg = Config::load(&config_path)?;
    println!("Configuration: {}", cfg.config_path.display());
    println!("Version:       {}", env!("CARGO_PKG_VERSION"));
    println!("Local listen:  {}:{}", cfg.listen.host, cfg.listen.port);
    if cfg.wireguard.enabled {
        let cidrs: Vec<String> = cfg
            .wireguard
            .allowed
            .iter()
            .map(|c| {
                let ip = std::net::Ipv4Addr::from(c.network);
                format!("{ip}/{}", c.prefix)
            })
            .collect();
        println!(
            "WireGuard:     {}:{} (allowlist: {})",
            cfg.wireguard.bind,
            cfg.wireguard.port,
            cidrs.join(", ")
        );
    } else {
        println!("WireGuard:     disabled");
    }
    println!("Splash port:   127.0.0.1:{}", cfg.splash.port);
    println!("Models:        {}", cfg.models.len());
    for m in &cfg.models {
        println!(
            "  - {} -> {}{}",
            m.name,
            m.id,
            if m.key == cfg.default_model {
                " (default)"
            } else {
                ""
            }
        );
    }

    let mut problems: Vec<String> = Vec::new();

    match resolve_command(&cfg.splash.command) {
        Some(path) => println!("Splash-Binary: {}", path.display()),
        None => problems.push(format!(
            "Splash program '{}' not found or not executable",
            cfg.splash.command
        )),
    }

    for (label, path) in [
        ("State directory", cfg.splash.state_file.parent()),
        (
            "Log directory",
            cfg.splash.log_file.as_deref().and_then(Path::parent),
        ),
    ] {
        if let Some(dir) = path {
            match std::fs::create_dir_all(dir) {
                Ok(()) => println!("{label}: {}", dir.display()),
                Err(e) => problems.push(format!("Cannot create {label} {}: {e}", dir.display())),
            }
        }
    }

    let local_addr: SocketAddr = format!("{}:{}", cfg.listen.host, cfg.listen.port)
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], cfg.listen.port)));
    match std::net::TcpListener::bind(local_addr) {
        Ok(_) => println!("Port {}: free", cfg.listen.port),
        Err(e) => problems.push(format!(
            "Local port {} is in use or cannot be bound: {e}",
            cfg.listen.port
        )),
    }
    if cfg.wireguard.enabled {
        let wg_addr: SocketAddr = format!("{}:{}", cfg.wireguard.bind, cfg.wireguard.port)
            .parse()
            .unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], cfg.wireguard.port)));
        match std::net::TcpListener::bind(wg_addr) {
            Ok(_) => println!("WireGuard port {}: free", cfg.wireguard.port),
            Err(e) => problems.push(format!(
                "WireGuard port {} is in use or cannot be bound: {e}",
                cfg.wireguard.port
            )),
        }
    }

    if cfg.splash.api_key.is_none() {
        println!("Splash API key: not set (no Authorization header toward Splash)");
    } else {
        println!("Splash API key: set (internal, never logged)");
    }

    if problems.is_empty() {
        println!("Status: OK");
        Ok(())
    } else {
        for p in &problems {
            eprintln!("Problem: {p}");
        }
        bail!("{} problem(s) found", problems.len())
    }
}

fn resolve_command(command: &str) -> Option<PathBuf> {
    if command.contains('/') {
        let p = config::expand_home(command);
        return is_executable(&p).then_some(p);
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(command);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn service(config_path: PathBuf, action: ServiceCommand) -> Result<()> {
    match action {
        ServiceCommand::Install { force } => {
            let cfg = Config::load(&config_path)?;
            let cfg_abs =
                std::fs::canonicalize(&cfg.config_path).unwrap_or_else(|_| cfg.config_path.clone());
            let exe = std::env::current_exe().context("determine own binary path")?;
            let plist_dir = config::expand_home("~/Library/LaunchAgents");
            let plist_path = plist_dir.join("dev.freeside.plist");
            if plist_path.exists() && !force {
                bail!(
                    "{} already exists (use --force to overwrite)",
                    plist_path.display()
                );
            }
            std::fs::create_dir_all(&plist_dir)?;
            let log_dir = config::expand_home("~/Library/Logs/Freeside");
            std::fs::create_dir_all(&log_dir)?;
            let stdout = log_dir.join("stdout.log");
            let stderr = log_dir.join("stderr.log");
            let plist = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>dev.freeside</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>--config</string>
    <string>{cfg}</string>
    <string>serve</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>10</integer>
  <key>StandardOutPath</key><string>{out}</string>
  <key>StandardErrorPath</key><string>{err}</string>
</dict>
</plist>
"#,
                exe = xml_escape(&exe.to_string_lossy()),
                cfg = xml_escape(&cfg_abs.to_string_lossy()),
                out = xml_escape(&stdout.to_string_lossy()),
                err = xml_escape(&stderr.to_string_lossy()),
            );
            std::fs::write(&plist_path, plist)?;
            println!("LaunchAgent written: {}", plist_path.display());
            println!("Enable with:");
            println!(
                "  launchctl bootstrap gui/$(id -u) {}",
                plist_path.display()
            );
            println!("Stop with:");
            println!("  launchctl bootout gui/$(id -u)/dev.freeside");
            Ok(())
        }
    }
}
