use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenConfig {
    #[serde(default = "default_listen_host")]
    pub host: String,
    #[serde(default = "default_listen_port")]
    pub port: u16,
}

impl Default for ListenConfig {
    fn default() -> Self {
        Self {
            host: default_listen_host(),
            port: default_listen_port(),
        }
    }
}

fn default_listen_host() -> String {
    "127.0.0.1".into()
}

fn default_listen_port() -> u16 {
    8000
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireguardConfigFile {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_wg_bind")]
    pub bind: String,
    #[serde(default = "default_wg_port")]
    pub port: u16,
    pub allowed_cidrs: Option<Vec<String>>,
}

fn default_wg_bind() -> String {
    "0.0.0.0".into()
}

fn default_wg_port() -> u16 {
    8080
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SplashFile {
    #[serde(default = "default_splash_command")]
    pub command: String,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default = "default_splash_port")]
    pub port: u16,
    #[serde(default)]
    pub default_args: Vec<String>,
    #[serde(default)]
    pub start_timeout_minutes: Option<f64>,
    #[serde(default)]
    pub shutdown_timeout_seconds: Option<f64>,
    #[serde(default)]
    pub drain_wait_seconds: Option<f64>,
    #[serde(default)]
    pub log_file: Option<Option<String>>,
    #[serde(default)]
    pub state_file: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
}

fn default_splash_command() -> String {
    "splash".into()
}

fn default_splash_port() -> u16 {
    8001
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum SizeSpec {
    Number(u64),
    Text(String),
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFile {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub created: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigFile {
    #[serde(default)]
    pub listen: ListenConfig,
    #[serde(default)]
    pub wireguard: Option<WireguardConfigFile>,
    pub splash: SplashFile,
    #[serde(default)]
    pub max_body_bytes: Option<SizeSpec>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub shutdown: Option<ShutdownFile>,
    pub models: Vec<ModelFile>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShutdownFile {
    #[serde(default)]
    pub grace_seconds: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct ShutdownConfig {
    pub grace_ms: u64,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub config_path: PathBuf,
    pub listen: ListenConfig,
    pub wireguard: WireguardConfig,
    pub splash: SplashConfig,
    pub max_body_bytes: usize,
    pub shutdown: ShutdownConfig,
    pub models: Vec<Model>,
    pub by_name: HashMap<String, usize>,
    pub default_model: usize,
}

#[derive(Debug, Clone)]
pub struct WireguardConfig {
    pub enabled: bool,
    pub bind: String,
    pub port: u16,
    pub allowed: Vec<Cidr4>,
}

#[derive(Debug, Clone, Copy)]
pub struct Cidr4 {
    pub network: u32,
    pub prefix: u8,
}

impl Cidr4 {
    pub fn parse(s: &str) -> Result<Self> {
        let (ip_s, prefix_s) = s
            .split_once('/')
            .ok_or_else(|| anyhow!("CIDR requires '/' (example: 10.77.0.0/24)"))?;
        let ip: Ipv4Addr = ip_s
            .trim()
            .parse()
            .with_context(|| format!("invalid IPv4 address in CIDR: {s}"))?;
        let prefix: u8 = prefix_s
            .trim()
            .parse()
            .with_context(|| format!("invalid prefix in CIDR: {s}"))?;
        if prefix > 32 {
            bail!("prefix must be between 0 and 32: {s}");
        }
        let bits = u32::from(ip);
        let mask = if prefix == 0 {
            0
        } else {
            u32::MAX << (32 - prefix)
        };
        Ok(Self {
            network: bits & mask,
            prefix,
        })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let IpAddr::V4(v4) = ip else {
            return false;
        };
        let mask = if self.prefix == 0 {
            0
        } else {
            u32::MAX << (32 - self.prefix)
        };
        (u32::from(v4) & mask) == self.network
    }
}

#[derive(Debug, Clone)]
pub struct SplashConfig {
    pub command: String,
    pub port: u16,
    pub default_args: Vec<String>,
    pub env: HashMap<String, String>,
    pub api_key: Option<String>,
    pub start_timeout_ms: u64,
    pub shutdown_timeout_ms: u64,
    pub drain_wait_ms: u64,
    pub log_file: Option<PathBuf>,
    pub state_file: PathBuf,
    pub stats_file: PathBuf,
}

#[derive(Debug, Clone)]
pub struct Model {
    pub key: usize,
    pub name: String,
    pub id: String,
    pub aliases: Vec<String>,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub created: f64,
}

impl Model {
    pub fn lora(&self) -> Option<String> {
        self.args
            .windows(2)
            .find(|w| w[0] == "--lora")
            .map(|w| w[1].clone())
    }
}

pub fn expand_home(value: &str) -> PathBuf {
    if value == "~" {
        return std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("~"));
    }
    if let Some(rest) = value.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(value)
}

pub fn parse_size(value: &SizeSpec) -> Result<usize> {
    match value {
        SizeSpec::Number(n) => Ok(*n as usize),
        SizeSpec::Text(s) => {
            let lower = s.trim().to_lowercase();
            let without_b = lower.strip_suffix('b').unwrap_or(&lower);
            let core = without_b.strip_suffix('i').unwrap_or(without_b);
            let (num_part, mult) = if let Some(rest) = core.strip_suffix('k') {
                (rest, 1024usize)
            } else if let Some(rest) = core.strip_suffix('m') {
                (rest, 1024usize.pow(2))
            } else if let Some(rest) = core.strip_suffix('g') {
                (rest, 1024usize.pow(3))
            } else {
                (core, 1)
            };
            let n: f64 = num_part
                .trim()
                .parse()
                .with_context(|| format!("Invalid size specification: {s:?} (example: 128M)"))?;
            if !n.is_finite() || n < 0.0 {
                bail!("Invalid size specification: {s:?} (example: 128M)");
            }
            Ok((n * mult as f64).floor() as usize)
        }
    }
}

fn default_config_path() -> PathBuf {
    if let Ok(p) = std::env::var("FREESIDE_CONFIG")
        && !p.trim().is_empty()
    {
        return expand_home(&p);
    }
    expand_home("~/.config/freeside/config.json")
}

pub fn resolve_config_path(arg: Option<&Path>) -> PathBuf {
    match arg {
        Some(p) => expand_home(&p.to_string_lossy()),
        None => default_config_path(),
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let config_path = path.to_path_buf();
        let raw = std::fs::read_to_string(path).with_context(|| {
            format!(
                "Configuration not readable ({}): please create it, e.g. cp config.example.json ~/.config/freeside/config.json",
                path.display()
            )
        })?;
        let cfg: ConfigFile = serde_json::from_str(&raw)
            .with_context(|| format!("Configuration is not valid JSON ({})", path.display()))?;

        validate_listen_host(&cfg.listen.host)?;
        if cfg.listen.port == 0 {
            bail!("listen.port must be between 1 and 65535");
        }
        if cfg.listen.port == cfg.splash.port {
            bail!("listen.port and splash.port must be different");
        }
        if let Some(host) = &cfg.splash.host
            && host != "127.0.0.1"
        {
            bail!("splash.host is not supported; the Splash instance always listens on 127.0.0.1");
        }
        if cfg.splash.port == 0 {
            bail!("splash.port must be between 1 and 65535");
        }
        if cfg.splash.command.trim().is_empty() {
            bail!("splash.command must be a non-empty string");
        }

        let start_minutes = cfg.splash.start_timeout_minutes.unwrap_or(30.0);
        if !start_minutes.is_finite() || start_minutes <= 0.0 {
            bail!("splash.startTimeoutMinutes must be a positive number");
        }
        let shutdown_secs = cfg.splash.shutdown_timeout_seconds.unwrap_or(30.0);
        if !shutdown_secs.is_finite() || shutdown_secs <= 0.0 {
            bail!("splash.shutdownTimeoutSeconds must be a positive number");
        }
        let drain_secs = cfg.splash.drain_wait_seconds.unwrap_or(120.0);
        if !drain_secs.is_finite() || drain_secs < 0.0 {
            bail!("splash.drainWaitSeconds must be a number >= 0");
        }

        let api_key = match &cfg.splash.api_key {
            Some(k) => Some(k.clone()),
            None => std::env::var("SPLASH_API_KEY")
                .ok()
                .filter(|s| !s.is_empty()),
        };

        let log_file = match &cfg.splash.log_file {
            Some(Some(p)) => Some(expand_home(p)),
            Some(None) => None,
            None => Some(expand_home("~/Library/Logs/Freeside/freeside.log")),
        };
        let state_file = expand_home(
            cfg.splash
                .state_file
                .as_deref()
                .unwrap_or("~/.local/state/freeside/state.json"),
        );
        let stats_file = state_file
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("stats.jsonl");

        let wg_file = cfg.wireguard.clone().unwrap_or(WireguardConfigFile {
            enabled: false,
            bind: default_wg_bind(),
            port: default_wg_port(),
            allowed_cidrs: None,
        });
        if wg_file.port == 0 {
            bail!("wireguard.port must be between 1 and 65535");
        }
        if wg_file.enabled && wg_file.port == cfg.listen.port {
            bail!("wireguard.port and listen.port must be different");
        }
        validate_listen_host(&wg_file.bind)?;
        let cidrs = wg_file
            .allowed_cidrs
            .clone()
            .unwrap_or_else(|| vec!["10.77.0.0/24".into()]);
        if wg_file.enabled && cidrs.is_empty() {
            bail!("wireguard.allowedCidrs must not be empty when WireGuard is enabled");
        }
        let allowed = cidrs
            .iter()
            .map(|s| Cidr4::parse(s))
            .collect::<Result<Vec<_>>>()?;

        if cfg.models.is_empty() {
            bail!("models must be a non-empty list");
        }
        let mut models = Vec::with_capacity(cfg.models.len());
        let mut by_name = HashMap::new();
        for (i, m) in cfg.models.iter().enumerate() {
            if m.id.trim().is_empty() {
                bail!("models[{i}].id is missing or empty");
            }
            let name = m.name.clone().unwrap_or_else(|| m.id.clone());
            if name.trim().is_empty() {
                bail!("models[{i}].name must be a non-empty string");
            }
            for a in &m.aliases {
                if a.trim().is_empty() {
                    bail!("models[{i}].aliases must be a list of non-empty strings");
                }
            }
            if let Some(c) = m.created
                && !c.is_finite()
            {
                bail!("models[{i}].created must be a number (Unix time)");
            }
            let model = Model {
                key: i,
                name: name.clone(),
                id: m.id.clone(),
                aliases: m.aliases.clone(),
                args: m.args.clone(),
                env: m.env.clone(),
                created: m.created.unwrap_or(0.0),
            };
            let mut accepted: Vec<String> = vec![name];
            accepted.extend(m.aliases.iter().cloned());
            let mut seen_here = HashSet::new();
            for a in accepted {
                if !seen_here.insert(a.clone()) {
                    continue;
                }
                if by_name.insert(a.clone(), model.key).is_some() {
                    bail!("Model name or alias \"{a}\" is used multiple times (must be unique)");
                }
            }
            models.push(model);
        }

        let default_name = cfg
            .default_model
            .clone()
            .unwrap_or_else(|| models[0].name.clone());
        let default_model = *by_name.get(&default_name).ok_or_else(|| {
            anyhow!("defaultModel \"{default_name}\" does not match any model or alias")
        })?;

        let max_body_bytes = match &cfg.max_body_bytes {
            Some(s) => parse_size(s)?,
            None => 128 * 1024 * 1024,
        };

        let grace_secs = cfg
            .shutdown
            .as_ref()
            .and_then(|s| s.grace_seconds)
            .unwrap_or(10.0);
        if !grace_secs.is_finite() || grace_secs < 0.0 {
            bail!("shutdown.graceSeconds must be a number >= 0");
        }
        let grace_ms = (grace_secs * 1000.0).round() as u64;

        Ok(Self {
            config_path,
            listen: cfg.listen,
            wireguard: WireguardConfig {
                enabled: wg_file.enabled,
                bind: wg_file.bind,
                port: wg_file.port,
                allowed,
            },
            splash: SplashConfig {
                command: cfg.splash.command,
                port: cfg.splash.port,
                default_args: cfg.splash.default_args,
                env: cfg.splash.env,
                api_key,
                start_timeout_ms: (start_minutes * 60_000.0).round() as u64,
                shutdown_timeout_ms: (shutdown_secs * 1000.0).round() as u64,
                drain_wait_ms: (drain_secs * 1000.0).round() as u64,
                log_file,
                state_file,
                stats_file,
            },
            max_body_bytes,
            shutdown: ShutdownConfig { grace_ms },
            models,
            by_name,
            default_model,
        })
    }

    pub fn resolve(&self, name: &str) -> Option<usize> {
        self.by_name.get(name).copied()
    }
}

fn validate_listen_host(host: &str) -> Result<()> {
    if host.trim().is_empty() {
        bail!("Listen host must be a non-empty string");
    }
    // Accept IPv4/IPv6 literals or hostnames; resolution happens at bind time.
    let _ = host.parse::<IpAddr>();
    Ok(())
}

pub fn is_valid_splash_alias_name(s: &str) -> bool {
    if s.is_empty() || s != s.trim() {
        return false;
    }
    !s.chars()
        .any(|c| c.is_whitespace() || ":/?#[]@%&".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sizes() {
        assert_eq!(parse_size(&SizeSpec::Number(42)).unwrap(), 42);
        assert_eq!(
            parse_size(&SizeSpec::Text("128M".into())).unwrap(),
            128 * 1024 * 1024
        );
        assert_eq!(parse_size(&SizeSpec::Text("1.5K".into())).unwrap(), 1536);
        assert_eq!(
            parse_size(&SizeSpec::Text("2GiB".into())).unwrap(),
            2 * 1024 * 1024 * 1024
        );
        assert!(parse_size(&SizeSpec::Text("nope".into())).is_err());
    }

    #[test]
    fn cidr_contains() {
        let cidr = Cidr4::parse("10.77.0.0/24").unwrap();
        assert!(cidr.contains("10.77.0.1".parse().unwrap()));
        assert!(cidr.contains("10.77.0.255".parse().unwrap()));
        assert!(!cidr.contains("10.77.1.1".parse().unwrap()));
        assert!(!cidr.contains("::1".parse().unwrap()));
        assert!(Cidr4::parse("bad").is_err());
        assert!(Cidr4::parse("10.0.0.0/33").is_err());
    }

    #[test]
    fn validates_alias_names() {
        assert!(is_valid_splash_alias_name("Model-A"));
        assert!(is_valid_splash_alias_name("qwen3.8-27b"));
        assert!(!is_valid_splash_alias_name("A Alias"));
        assert!(!is_valid_splash_alias_name(" model"));
        assert!(!is_valid_splash_alias_name("a/b"));
        assert!(!is_valid_splash_alias_name(""));
    }

    #[test]
    fn loads_valid_config_and_rejects_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let valid = serde_json::json!({
            "splash": {"command": "splash", "port": 9001},
            "listen": {"host": "127.0.0.1", "port": 9000},
            "models": [
                {"name": "A", "id": "owner/A", "aliases": ["a"]},
                {"name": "B", "id": "owner/B"}
            ]
        });
        std::fs::write(&path, serde_json::to_vec(&valid).unwrap()).unwrap();
        let cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.models.len(), 2);
        assert_eq!(cfg.default_model, 0);
        assert_eq!(cfg.resolve("a"), Some(0));
        assert_eq!(cfg.resolve("B"), Some(1));
        assert_eq!(cfg.max_body_bytes, 128 * 1024 * 1024);

        let duplicate = serde_json::json!({
            "splash": {"port": 9001},
            "listen": {"port": 9000},
            "models": [
                {"name": "A", "id": "owner/A", "aliases": ["x"]},
                {"name": "B", "id": "owner/B", "aliases": ["x"]}
            ]
        });
        std::fs::write(&path, serde_json::to_vec(&duplicate).unwrap()).unwrap();
        assert!(Config::load(&path).is_err());

        let same_ports = serde_json::json!({
            "splash": {"port": 9000},
            "listen": {"port": 9000},
            "models": [{"name": "A", "id": "owner/A"}]
        });
        std::fs::write(&path, serde_json::to_vec(&same_ports).unwrap()).unwrap();
        assert!(Config::load(&path).is_err());
    }

    #[test]
    fn loads_shutdown_grace_seconds_with_default_and_validation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let base = |shutdown: Option<serde_json::Value>| {
            let mut v = serde_json::json!({
                "splash": {"command": "splash", "port": 9001},
                "listen": {"host": "127.0.0.1", "port": 9000},
                "models": [{"name": "A", "id": "owner/A"}]
            });
            if let Some(shutdown) = shutdown {
                v["shutdown"] = shutdown;
            }
            v
        };

        std::fs::write(&path, serde_json::to_vec(&base(None)).unwrap()).unwrap();
        let cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.shutdown.grace_ms, 10_000);

        std::fs::write(
            &path,
            serde_json::to_vec(&base(Some(serde_json::json!({"graceSeconds": 0.25})))).unwrap(),
        )
        .unwrap();
        let cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.shutdown.grace_ms, 250);

        std::fs::write(
            &path,
            serde_json::to_vec(&base(Some(serde_json::json!({"graceSeconds": 0})))).unwrap(),
        )
        .unwrap();
        assert_eq!(Config::load(&path).unwrap().shutdown.grace_ms, 0);

        for bad in [
            serde_json::json!({"graceSeconds": -1}),
            serde_json::json!({"graceSeconds": "ten"}),
        ] {
            std::fs::write(&path, serde_json::to_vec(&base(Some(bad))).unwrap()).unwrap();
            assert!(Config::load(&path).is_err());
        }
    }
}
