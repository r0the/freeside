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
use clap::{Parser, Subcommand, ValueEnum};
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
    Doctor {
        /// Output format (human text for terminals, JSON for machines)
        #[arg(long, value_enum, default_value_t = DoctorFormat::Human)]
        format: DoctorFormat,
    },
    /// Manage the LaunchAgent (macOS)
    Service {
        #[command(subcommand)]
        action: ServiceCommand,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum DoctorFormat {
    Human,
    Json,
}

#[derive(Subcommand, Debug)]
enum ServiceCommand {
    /// Generate the LaunchAgent plist (does not install it automatically)
    Install {
        /// Overwrite an existing plist
        #[arg(long)]
        force: bool,
    },
    /// Start the LaunchAgent (bootstrap if not loaded)
    Start,
    /// Stop the LaunchAgent (bootout if loaded)
    Stop,
    /// Restart the LaunchAgent
    Restart,
    /// Show whether the LaunchAgent is loaded
    Status,
    /// Remove the LaunchAgent (keeps configuration and state)
    Uninstall,
}

fn main() {
    let cli = Cli::parse();
    let config_path = resolve_config_path(cli.config.as_deref());
    let result = match cli.command {
        Command::Serve => tokio::runtime::Runtime::new()
            .context("Tokio-Runtime starten")
            .and_then(|rt| rt.block_on(serve(config_path))),
        Command::Doctor { format } => doctor(config_path, format),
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

/// One doctor check. `detail` is the human-readable success line, or the
/// problem description when `ok` is false.
struct DoctorCheck {
    name: &'static str,
    ok: bool,
    detail: String,
}

struct DoctorReport {
    cfg: Config,
    checks: Vec<DoctorCheck>,
    problems: Vec<String>,
}

/// Returns the version when `addr` answers `/health` as a Freeside
/// instance, so `doctor` can tell its own running server apart from a
/// foreign process holding the port.
fn probe_freeside_health(addr: SocketAddr) -> Option<String> {
    use std::io::{Read, Write};
    let mut stream =
        std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(1)).ok()?;
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(2)))
        .ok()?;
    stream
        .set_write_timeout(Some(std::time::Duration::from_secs(1)))
        .ok()?;
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .ok()?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let body = text.split("\r\n\r\n").nth(1)?;
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    if json.get("proxy").and_then(|v| v.as_str()) == Some("freeside") {
        Some(
            json.get("version")
                .and_then(|v| v.as_str())
                .unwrap_or("?")
                .to_string(),
        )
    } else {
        None
    }
}

fn doctor(config_path: PathBuf, format: DoctorFormat) -> Result<()> {
    let report = run_doctor_checks(config_path)?;
    match format {
        DoctorFormat::Human => print_doctor_human(&report),
        DoctorFormat::Json => println!("{}", serde_json::to_string_pretty(&doctor_json(&report))?),
    }
    if report.problems.is_empty() {
        Ok(())
    } else {
        for p in &report.problems {
            eprintln!("Problem: {p}");
        }
        bail!("{} problem(s) found", report.problems.len())
    }
}

fn run_doctor_checks(config_path: PathBuf) -> Result<DoctorReport> {
    let cfg = Config::load(&config_path)?;
    let mut checks: Vec<DoctorCheck> = Vec::new();
    let mut problems: Vec<String> = Vec::new();
    let mut record = |name: &'static str, ok: bool, detail: String| {
        if !ok {
            problems.push(detail.clone());
        }
        checks.push(DoctorCheck { name, ok, detail });
    };

    match resolve_command(&cfg.splash.command) {
        Some(path) => record(
            "splash-binary",
            true,
            format!("Splash-Binary: {}", path.display()),
        ),
        None => record(
            "splash-binary",
            false,
            format!(
                "Splash program '{}' not found or not executable",
                cfg.splash.command
            ),
        ),
    }

    for (name, label, path) in [
        (
            "state-directory",
            "State directory",
            cfg.splash.state_file.parent(),
        ),
        (
            "log-directory",
            "Log directory",
            cfg.splash.log_file.as_deref().and_then(Path::parent),
        ),
    ] {
        if let Some(dir) = path {
            match std::fs::create_dir_all(dir) {
                Ok(()) => record(name, true, format!("{label}: {}", dir.display())),
                Err(e) => record(
                    name,
                    false,
                    format!("Cannot create {label} {}: {e}", dir.display()),
                ),
            }
        }
    }

    let local_addr: SocketAddr = format!("{}:{}", cfg.listen.host, cfg.listen.port)
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], cfg.listen.port)));
    match std::net::TcpListener::bind(local_addr) {
        Ok(_) => record(
            "local-port",
            true,
            format!("Port {}: free", cfg.listen.port),
        ),
        Err(e) => match probe_freeside_health(local_addr) {
            Some(version) => record(
                "local-port",
                true,
                format!(
                    "Port {}: in use by running Freeside v{version}",
                    cfg.listen.port
                ),
            ),
            None => record(
                "local-port",
                false,
                format!(
                    "Local port {} is in use or cannot be bound: {e}",
                    cfg.listen.port
                ),
            ),
        },
    }
    if cfg.wireguard.enabled {
        let wg_addr: SocketAddr = format!("{}:{}", cfg.wireguard.bind, cfg.wireguard.port)
            .parse()
            .unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], cfg.wireguard.port)));
        match std::net::TcpListener::bind(wg_addr) {
            Ok(_) => record(
                "wireguard-port",
                true,
                format!("WireGuard port {}: free", cfg.wireguard.port),
            ),
            Err(e) => {
                // Only a loopback bind can be probed via /health: the
                // allowlist rejects other sources on the WG listener.
                let probe = if wg_addr.ip().is_loopback() {
                    probe_freeside_health(wg_addr)
                } else {
                    None
                };
                match probe {
                    Some(version) => record(
                        "wireguard-port",
                        true,
                        format!(
                            "WireGuard port {}: in use by running Freeside v{version}",
                            cfg.wireguard.port
                        ),
                    ),
                    None => record(
                        "wireguard-port",
                        false,
                        format!(
                            "WireGuard port {} is in use or cannot be bound: {e}",
                            cfg.wireguard.port
                        ),
                    ),
                }
            }
        }
    }

    record(
        "splash-api-key",
        true,
        if cfg.splash.api_key.is_none() {
            "Splash API key: not set (no Authorization header toward Splash)".to_string()
        } else {
            "Splash API key: set (internal, never logged)".to_string()
        },
    );

    Ok(DoctorReport {
        cfg,
        checks,
        problems,
    })
}

fn print_doctor_human(report: &DoctorReport) {
    let cfg = &report.cfg;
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
    for check in &report.checks {
        if check.ok {
            println!("{}", check.detail);
        }
    }
    if report.problems.is_empty() {
        println!("Status: OK");
    }
}

fn doctor_json(report: &DoctorReport) -> serde_json::Value {
    let cfg = &report.cfg;
    let wireguard = if cfg.wireguard.enabled {
        let cidrs: Vec<String> = cfg
            .wireguard
            .allowed
            .iter()
            .map(|c| {
                let ip = std::net::Ipv4Addr::from(c.network);
                format!("{ip}/{}", c.prefix)
            })
            .collect();
        Some(json!({
            "enabled": true,
            "bind": cfg.wireguard.bind,
            "port": cfg.wireguard.port,
            "allowedCidrs": cidrs,
        }))
    } else {
        Some(json!({ "enabled": false }))
    };
    json!({
        "status": if report.problems.is_empty() { "ok" } else { "problems" },
        "version": env!("CARGO_PKG_VERSION"),
        "configPath": cfg.config_path,
        "listen": { "host": cfg.listen.host, "port": cfg.listen.port },
        "wireguard": wireguard,
        "splash": {
            "command": cfg.splash.command,
            "port": cfg.splash.port,
            "apiKeySet": cfg.splash.api_key.is_some(),
        },
        "models": cfg.models.iter().map(|m| json!({
            "name": m.name,
            "id": m.id,
            "default": m.key == cfg.default_model,
        })).collect::<Vec<_>>(),
        "checks": report.checks.iter().map(|c| json!({
            "name": c.name,
            "ok": c.ok,
            "detail": c.detail,
        })).collect::<Vec<_>>(),
        "problems": report.problems,
    })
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
    // LaunchAgents and GUI apps start with a minimal PATH that omits
    // Homebrew and per-user bin directories.
    for dir in [
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        config::expand_home("~/.local/bin"),
    ] {
        let candidate = dir.join(command);
        if is_executable(&candidate) {
            return Some(candidate);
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

const LAUNCH_AGENT_LABEL: &str = "dev.freeside";

fn launch_agent_plist_path() -> PathBuf {
    config::expand_home("~/Library/LaunchAgents").join(format!("{LAUNCH_AGENT_LABEL}.plist"))
}

fn launch_domain() -> Result<String> {
    let out = std::process::Command::new("id")
        .arg("-u")
        .output()
        .context("determine current uid via `id -u`")?;
    if !out.status.success() {
        bail!("`id -u` failed");
    }
    let uid = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if uid.is_empty() {
        bail!("`id -u` returned no uid");
    }
    Ok(format!("gui/{uid}"))
}

fn run_launchctl(args: &[&str]) -> Result<std::process::Output> {
    std::process::Command::new("launchctl")
        .args(args)
        .output()
        .with_context(|| format!("run `launchctl {}`", args.join(" ")))
}

fn require_launchctl_success(out: &std::process::Output, what: &str) -> Result<()> {
    if out.status.success() {
        Ok(())
    } else {
        bail!(
            "`launchctl {what}` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )
    }
}

/// PID of the loaded agent, or `None` when it is not loaded.
fn loaded_pid() -> Result<Option<i32>> {
    let out = run_launchctl(&["list"])?;
    require_launchctl_success(&out, "list")?;
    Ok(parse_launchctl_list(
        &String::from_utf8_lossy(&out.stdout),
        LAUNCH_AGENT_LABEL,
    ))
}

fn parse_launchctl_list(output: &str, label: &str) -> Option<i32> {
    output.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let pid = parts.next()?;
        let _status = parts.next()?;
        let entry_label = parts.next()?;
        if entry_label == label {
            pid.parse::<i32>().ok()
        } else {
            None
        }
    })
}

fn ensure_plist() -> Result<PathBuf> {
    let plist_path = launch_agent_plist_path();
    if !plist_path.exists() {
        bail!(
            "LaunchAgent plist not found at {} – run `freeside service install` first",
            plist_path.display()
        );
    }
    Ok(plist_path)
}

fn bootstrap_agent(domain: &str, plist_path: &Path) -> Result<()> {
    let out = run_launchctl(&["bootstrap", domain, &plist_path.to_string_lossy()])?;
    require_launchctl_success(&out, "bootstrap")?;
    Ok(())
}

/// Neither the `bootstrap` exit code nor a single `launchctl list`
/// sighting proves the service is up: `bootstrap` reports an error
/// when the process exits transiently during startup (even though
/// `KeepAlive` then respawns it), and a crash-looping service shows a
/// pid briefly between retries. Wait for the same pid to stay alive
/// for two seconds instead.
fn wait_for_stable_pid(timeout: std::time::Duration) -> Option<i32> {
    let deadline = std::time::Instant::now() + timeout;
    let mut stable_since: Option<(i32, std::time::Instant)> = None;
    while std::time::Instant::now() < deadline {
        match loaded_pid().ok().flatten() {
            Some(pid) => match stable_since {
                Some((same, since)) if same == pid => {
                    if since.elapsed() >= std::time::Duration::from_secs(2) {
                        return Some(pid);
                    }
                }
                _ => stable_since = Some((pid, std::time::Instant::now())),
            },
            None => stable_since = None,
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    None
}

fn bootstrap_or_wait(domain: &str, plist_path: &Path) -> Result<()> {
    let bootstrap_result = bootstrap_agent(domain, plist_path);
    if let Some(pid) = wait_for_stable_pid(std::time::Duration::from_secs(6)) {
        println!("Freeside service started ({LAUNCH_AGENT_LABEL}) (pid {pid})");
        Ok(())
    } else if let Err(err) = bootstrap_result {
        Err(err)
    } else {
        bail!("Freeside service did not stay running; check ~/Library/Logs/Freeside/stderr.log")
    }
}

fn service_start() -> Result<()> {
    let domain = launch_domain()?;
    if let Some(pid) = loaded_pid()? {
        println!("Freeside service already loaded (pid {pid})");
        return Ok(());
    }
    let plist_path = ensure_plist()?;
    bootstrap_or_wait(&domain, &plist_path)
}

fn service_stop() -> Result<()> {
    let domain = launch_domain()?;
    if loaded_pid()?.is_none() {
        println!("Freeside service is not loaded");
        return Ok(());
    }
    let out = run_launchctl(&["bootout", &format!("{domain}/{LAUNCH_AGENT_LABEL}")])?;
    require_launchctl_success(&out, "bootout")?;
    println!("Freeside service stopped ({LAUNCH_AGENT_LABEL})");
    Ok(())
}

fn service_restart() -> Result<()> {
    let domain = launch_domain()?;
    if loaded_pid()?.is_some() {
        let out = run_launchctl(&["kickstart", "-k", &format!("{domain}/{LAUNCH_AGENT_LABEL}")])?;
        require_launchctl_success(&out, "kickstart")?;
        println!("Freeside service restarted ({LAUNCH_AGENT_LABEL})");
    } else {
        let plist_path = ensure_plist()?;
        bootstrap_or_wait(&domain, &plist_path)?;
    }
    Ok(())
}

fn service_status(config_path: &Path) -> Result<()> {
    let plist_path = launch_agent_plist_path();
    println!("Configuration: {}", config_path.display());
    println!("Plist:         {}", plist_path.display());
    println!(
        "Plist exists:  {}",
        if plist_path.exists() { "yes" } else { "no" }
    );
    match loaded_pid()? {
        Some(pid) => {
            println!("Loaded:        yes (pid {pid})");
            println!("Status:        running");
        }
        None => {
            println!("Loaded:        no");
            println!("Status:        not running");
        }
    }
    Ok(())
}

fn service_uninstall() -> Result<()> {
    let domain = launch_domain()?;
    if loaded_pid()?.is_some() {
        let out = run_launchctl(&["bootout", &format!("{domain}/{LAUNCH_AGENT_LABEL}")])?;
        require_launchctl_success(&out, "bootout")?;
    }
    let plist_path = launch_agent_plist_path();
    if plist_path.exists() {
        std::fs::remove_file(&plist_path)
            .with_context(|| format!("remove {}", plist_path.display()))?;
        println!("Removed LaunchAgent plist: {}", plist_path.display());
    } else {
        println!(
            "No LaunchAgent plist at {} – nothing to remove",
            plist_path.display()
        );
    }
    println!("Configuration and state files were kept.");
    Ok(())
}

fn service(config_path: PathBuf, action: ServiceCommand) -> Result<()> {
    match action {
        ServiceCommand::Start => service_start(),
        ServiceCommand::Stop => service_stop(),
        ServiceCommand::Restart => service_restart(),
        ServiceCommand::Status => service_status(&config_path),
        ServiceCommand::Uninstall => service_uninstall(),
        ServiceCommand::Install { force } => {
            // Installing must work before any config exists (first run);
            // only the config path is needed, validation happens in
            // `serve`/`doctor`.
            let cfg_abs = std::fs::canonicalize(&config_path)
                .unwrap_or_else(|_| config::expand_home(&config_path.to_string_lossy()));
            let exe = std::env::current_exe().context("determine own binary path")?;
            let plist_dir = config::expand_home("~/Library/LaunchAgents");
            let plist_path = launch_agent_plist_path();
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
            // LaunchAgents inherit only a minimal PATH; include Homebrew
            // and the user's bin directory so `splash` can be spawned.
            let home = config::expand_home("~");
            let path_env = format!(
                "/opt/homebrew/bin:/usr/local/bin:{}/.local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
                home.display()
            );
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
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key><string>{path}</string>
  </dict>
  <key>StandardOutPath</key><string>{out}</string>
  <key>StandardErrorPath</key><string>{err}</string>
</dict>
</plist>
"#,
                exe = xml_escape(&exe.to_string_lossy()),
                cfg = xml_escape(&cfg_abs.to_string_lossy()),
                path = xml_escape(&path_env),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_loaded_pid_from_launchctl_list() {
        let output = "PID\tStatus\tLabel\n-\t0\tcom.apple.example\n1234\t0\tdev.freeside\n-\t1\tother.service\n";
        assert_eq!(parse_launchctl_list(output, LAUNCH_AGENT_LABEL), Some(1234));
    }

    #[test]
    fn launchctl_list_without_agent_returns_none() {
        assert_eq!(
            parse_launchctl_list("PID\tStatus\tLabel\n-\t0\tother\n", LAUNCH_AGENT_LABEL),
            None
        );
        assert_eq!(parse_launchctl_list("", LAUNCH_AGENT_LABEL), None);
    }

    #[test]
    fn launchctl_list_with_unparseable_pid_returns_none() {
        assert_eq!(
            parse_launchctl_list(
                "PID\tStatus\tLabel\nPID\t0\tdev.freeside\n",
                LAUNCH_AGENT_LABEL
            ),
            None
        );
    }

    #[test]
    fn plist_path_uses_agent_label() {
        assert_eq!(
            launch_agent_plist_path()
                .file_name()
                .and_then(|n| n.to_str()),
            Some("dev.freeside.plist")
        );
    }
}
