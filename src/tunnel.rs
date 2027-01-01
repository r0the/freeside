use std::{
    env,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
};

use anyhow::{Result, bail};
use axum::{
    Json, Router,
    extract::{ConnectInfo, Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use serde_json::json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr4 {
    network: u32,
    prefix: u8,
}

impl Cidr4 {
    pub fn parse(value: &str) -> Result<Self> {
        let (ip, prefix) = value
            .split_once('/')
            .ok_or_else(|| anyhow::anyhow!("CIDR requires '/' (example: 192.0.2.0/24)"))?;
        let ip: Ipv4Addr = ip
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("Invalid IPv4 address in CIDR: {value}"))?;
        let prefix: u8 = prefix
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("Invalid prefix in CIDR: {value}"))?;
        if prefix > 32 {
            bail!("CIDR prefix must be between 0 and 32: {value}");
        }
        let mask = if prefix == 0 {
            0
        } else {
            u32::MAX << (32 - prefix)
        };
        Ok(Self {
            network: u32::from(ip) & mask,
            prefix,
        })
    }

    pub fn contains(self, ip: IpAddr) -> bool {
        let IpAddr::V4(ip) = ip else {
            return false;
        };
        let mask = if self.prefix == 0 {
            0
        } else {
            u32::MAX << (32 - self.prefix)
        };
        (u32::from(ip) & mask) == self.network
    }
}

pub struct TunnelConfig {
    pub listen: SocketAddr,
    pub allowed: Vec<Cidr4>,
}

impl TunnelConfig {
    pub fn from_env() -> Result<Option<Self>> {
        let Some(listen) = env::var("FREESIDE_TUNNEL_LISTEN").ok() else {
            return Ok(None);
        };
        let listen: SocketAddr = listen
            .parse()
            .map_err(|_| anyhow::anyhow!("Invalid FREESIDE_TUNNEL_LISTEN address"))?;
        let raw = env::var("FREESIDE_TUNNEL_ALLOWED_CIDRS").unwrap_or_default();
        if raw.trim().is_empty() {
            bail!("FREESIDE_TUNNEL_ALLOWED_CIDRS is required when the tunnel listener is enabled");
        }
        let allowed = raw
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(Cidr4::parse)
            .collect::<Result<Vec<_>>>()?;
        if allowed.is_empty() {
            bail!("FREESIDE_TUNNEL_ALLOWED_CIDRS must not be empty");
        }
        Ok(Some(Self { listen, allowed }))
    }
}

pub fn with_allowlist(app: Router, allowed: Vec<Cidr4>) -> Router {
    app.layer(middleware::from_fn_with_state(
        Arc::new(allowed),
        require_allowed_source,
    ))
}

async fn require_allowed_source(
    State(allowed): State<Arc<Vec<Cidr4>>>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    if allowed.iter().any(|cidr| cidr.contains(address.ip())) {
        next.run(request).await
    } else {
        (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": {
                    "code": "forbidden",
                    "message": "Source address is not allowed"
                }
            })),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_matches_cidrs() {
        let cidr = Cidr4::parse("192.0.2.0/24").unwrap();
        assert!(cidr.contains("192.0.2.1".parse().unwrap()));
        assert!(cidr.contains("192.0.2.255".parse().unwrap()));
        assert!(!cidr.contains("192.0.3.1".parse().unwrap()));
        assert!(!cidr.contains("2001:db8::1".parse().unwrap()));
    }

    #[test]
    fn rejects_invalid_cidrs() {
        assert!(Cidr4::parse("192.0.2.0").is_err());
        assert!(Cidr4::parse("192.0.2.0/33").is_err());
        assert!(Cidr4::parse("not-an-address/24").is_err());
    }
}
