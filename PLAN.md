# Freeside – Project Plan

Updated: 2026-12-24

Freeside is a robust model router for
[Splash](https://github.com/incoai/splash). It runs exactly one Splash
instance, switches models on demand, and provides an **OpenAI-compatible
API** plus a status interface. The existing prototype `splash-proxy` serves
as a functional reference and remains in operation unchanged until it is
replaced.

The first version targets a single operator: **no authentication**, only
local access and access over WireGuard (transport-level allowlist).

## 1. Goals

### First version (M0–M2)

- **OpenAI API only:** Only OpenAI-compatible endpoints are supported
  (`/v1/chat/completions`, `/v1/completions`, `/v1/responses`, `/v1/models`
  including streaming and `GET /v1/models`). No Anthropic API, no
  Claude-compatible routes or error formats.
- **Local compatibility:** Clients on the Mac Studio keep using
  `http://127.0.0.1:8000` without login.
- **Remote access over WireGuard:** The API is reachable without login over
  the WireGuard network. The listener accepts only peer addresses from an
  explicit allowlist (loopback and WireGuard network), no router port
  forwarding, no public internet.
- **Status page:** Models, active/waiting requests, model switches, memory,
  Splash log, and statistics – without login.
- **OpenAI header hygiene:** Client headers such as `Authorization` are not
  blindly forwarded to Splash; only the configured internal `splash.apiKey`
  is set toward Splash (or the auth header is removed).
- **Robust operation:** One binary, clear process and error states,
  controlled shutdown, log rotation, tests, and reproducible builds.
- **Small attack surface:** Separate listeners, explicit routes, allowlist,
  size limits, no secrets in logs.

### Later (after the first version)

- **Multi-user support:** User accounts, API keys, roles, quotas, per-user
  usage statistics, and an audit log.
- **Authentication** for remote access (relevant once more than one trusted
  person or additional networks gain access).
- **Public reachability:** HTTPS on the internet without rebuilding the
  core – either directly in the binary via `rustls` (including ACME
  certificate management) or behind Caddy.

### Non-goals (initially)

- No Anthropic API and no Anthropic-compatible endpoints.
- No own inference engine; Splash remains the model runner.
- No multi-host/HA operation, no Kubernetes orchestration.
- No user management, logins, sessions, or API keys in the first version.
- No public self-registration, no billing/payment functionality.
- No SPA framework; the web interface stays lean and server-rendered with
  little JavaScript.
- No Windows support; target platform is macOS on Apple Silicon, but the
  code should remain as portable as possible.

## 2. Technology decision

**Working assumption: Rust (edition 2024), target binary for macOS arm64.**

Building blocks:

- `tokio` + `axum`/`hyper` for HTTP, streaming, and concurrency
- `serde` for configuration and JSON
- `tracing` for structured logs
- `askama` or `minijinja` for server-side templates
- `http`/`tower-http` for header sanitization, limits, and security headers

- **HTTPS later:** `rustls` + `tokio-rustls`/`axum-server` for TLS directly
  in the binary, optionally `rustls-acme` for automatic Let's Encrypt
  certificates. No OpenSSL required; Caddy remains an alternative option.

Later (once auth/users are added): `sqlx` (SQLite) including migrations,
`argon2` for password hashing, `sha2` for API key hashes. The first version
has no database; running statistics are kept in memory and optionally
persisted as JSON Lines.

Rationale: memory-safe, strongly typed, good streaming and HTTP support, a
single binary, easy to maintain for a long-lived service.

**Decision point in milestone M0:** If Rust is not practical to maintain, Go
is the preferred alternative (`net/http`, `argon2`, one binary). Swift only
makes sense if a native Mac app with menu bar/Keychain is also desired. The
decision is recorded as an ADR in the repo before implementation code is
written.

## 3. Architecture

```
                    ┌──────────────────────────────┐
Local clients  ────►│ 127.0.0.1:8000               │──┐
(no auth)           │ OpenAI API, status           │  │
                    └──────────────────────────────┘  │
                                                      ▼
                    ┌──────────────────────────────┐  ┌─────────────────┐
WireGuard clients ─►│ 10.77.0.1:8080 (allowlist)   │──►│  Freeside core  │──► Splash 127.0.0.1:8001
(no auth)           │ OpenAI API, status           │  │  Router/queue   │    (exactly one instance)
                    └──────────────────────────────┘  │  Supervisor     │
                                                      └─────────────────┘
                    optional later: Caddy (HTTPS) + auth
                    → Freeside public listener (loopback only)
```

### Modules

- **`config`** – versioned JSON configuration, strict validation, sensible
  defaults, clear startup error messages.
- **`splash`** – supervisor for `splash serve`: start, readiness, drain,
  process group, `SIGTERM`/`SIGKILL`, orphan cleanup, state file.
- **`router`** – model resolution, queue, model switching, request
  forwarding, SSE/streaming passthrough, model name rewriting.
- **`http`** – listeners, allowlist, route tables, header sanitization,
  security headers, OpenAI error formats.
- **`web`** – status page, Splash log, statistics.
- **`telemetry`** – JSON Lines logs, usage events, host memory sampling,
  retention/rotation.
- **`cli`** – `serve`, `doctor`, `service`, `stats`, later `user`, `key`,
  `db`.

Later modules (not first version): `store` (SQLite), `auth` (users,
sessions, API keys), admin web interface.

### Trust zones and listeners

| Listener | Default bind | Access | Purpose |
| --- | --- | --- | --- |
| Local | `127.0.0.1:8000` | loopback only | Existing local clients and agents |
| WireGuard | `0.0.0.0:8080` with allowlist | WireGuard network only (`10.77.0.0/24`) | Remote access over WireGuard, no auth |
| Public (later) | loopback behind Caddy **or** native TLS with `rustls` | HTTPS + auth | Public access for other people |

- The WireGuard listener binds to all interfaces but only admits source
  addresses from the configured allowlist (default: `10.77.0.0/24`; loopback
  is allowed on the local listener). The actual socket peer address is
  checked, not `X-Forwarded-For`.
- WireGuard encrypts and authenticates the transport; initially there is no
  additional application authentication on top. The home LAN
  (`192.168.1.0/24`) is **not** allowed.
- IPv4 is the initial focus; IPv6 is deliberately added later.
- The WireGuard listener is disabled by default and only starts when enabled
  in the configuration and the allowlist is set.
- The status page is reachable on both listeners (without login) because
  both networks are trusted. Model control writes (switch, download, cancel)
  are available on both listeners; they require an `X-Freeside-Action` header
  to protect them against cross-site form requests. The allowlist remains the
  only network-level access control.

### Route matrix

| Area | Routes | Notes |
| --- | --- | --- |
| API | `POST /v1/chat/completions`, `POST /v1/completions`, `POST /v1/responses`, `GET /v1/models`, `/v1/proxy/switch` | OpenAI format, SSE streaming |
| Status | `GET /`, `/status`, `/v1/proxy/stats`, `/v1/proxy/log`, icons | Static icons at root |
| Health | `GET /health` | for monitoring |
| Everything else | – | `404` |

- No Anthropic API (`/v1/messages*`), no Claude error formats, no
  `/tokenize`/`/apply-template` as long as Splash does not need them.
- No CORS. Browser calls to the API are not intended.
- On the WireGuard listener, all paths not explicitly allowed are rejected
  and never forwarded to Splash.
- There are no admin routes and no login routes in the first version.

## 4. Access protection (first version)

- **No authentication:** No users, passwords, sessions, cookies, CSRF
  tokens, or API keys.
- **Network-based protection:** Allowlist on the WireGuard listener,
  loopback + configured WireGuard network only; default-deny for all other
  sources (rejection with `403`).
- **Header hygiene:** Client headers such as `Authorization`/`x-api-key` are
  removed and never forwarded to Splash. If configured, Freeside sets the
  internal `splash.apiKey`.
- **Size limits and timeouts:** Limits on header/body sizes, streaming
  timeouts, controlled errors without internal details.
- **Security headers:** `X-Content-Type-Options: nosniff`, `Referrer-Policy`,
  `Content-Security-Policy` (no external sources), `frame-ancestors 'none'`,
  `no-store` for dynamic responses.
- **No secrets in logs:** Prompt content, headers, and tokens are not logged.

Authentication (OpenAI API keys, user accounts, sessions, roles) comes only
with M3, once access is expanded beyond trusted WireGuard peers. The format
will then be `Authorization: Bearer …` for the OpenAI API; client keys are
still never forwarded to Splash.

## 5. Telemetry and persistence (first version)

- No SQLite database in the first version.
- Running statistics and request counters in memory; usage events (model,
  tokens, status, duration, TTFT, timestamp) as JSON Lines in
  `~/.local/state/freeside/`.
- Configuration and model list in the configuration file.
- Logs as JSON Lines with rotation and retention limits under
  `~/Library/Logs/Freeside/`.
- Existing `splash-proxy` statistics remain unchanged; an import is not
  required.

Later (M3+): SQLite at `~/.local/state/freeside/freeside.db` for users, API
keys, sessions, usage events, and audit log.

## 6. Operation on the Mac Studio

- **Configuration:** `~/.config/freeside/config.json`, mode `0600`, versioned
  schema, validation at startup; secrets can additionally come from
  environment variables or Keychain.
- **State:** `~/.local/state/freeside/` (state file, optional session secret
  for later).
- **Logs:** `~/Library/Logs/Freeside/` as JSON Lines with rotation and
  retention limits; no secrets/prompts.
- **Service:** LaunchAgent (login) as a starting point; for a true headless
  server, a LaunchDaemon with a dedicated service user is a later optional
  step. `freeside service install` generates the plist with `KeepAlive`,
  `ThrottleInterval`, log paths, and environment.
- **Process safety:** Single-instance lock, controlled shutdown, crash
  recovery, orphan cleanup for Splash, clear exit codes.
- **Diagnostics:** `freeside doctor` checks configuration, ports, write
  permissions, Splash binary, WireGuard interface, and allowlist.
- **Network security:** Allow the binary in the macOS firewall; WireGuard
  remains the transport for remote access. For public reachability, HTTPS
  comes later (natively with `rustls`/`rustls-acme` or Caddy in front);
  Freeside can then terminate TLS directly or bind only to loopback and
  trust proxy headers exclusively from the configured proxy.

## 7. Milestones

### M0 – Project foundation and decision

- ADR for the language (Rust, alternative Go) and the configuration
  structure.
- Cargo project, module structure, CLI skeleton (`serve`, `--config`,
  `--version`, `doctor`), CI with `fmt`, `clippy -D warnings`, tests.
- Configuration schema and validation, logging foundation.
- **Done when:** Binary starts, configuration validates, and tests run in
  CI.

### M1 – Core parity with `splash-proxy` (OpenAI, local)

- Port of model resolution, aliases, queue, model switching, drain,
  streaming, OpenAI error formats, log/statistics, memory sampling, and
  orphan cleanup.
- Port of the existing OpenAI tests against the Rust fake Splash
  (`src/bin/fake_splash.rs`) as a parity suite; Anthropic-specific tests are
  dropped.
- Local listener `127.0.0.1:8000` only; no auth, no WireGuard.
- **Done when:** The parity suite is green and a real local OpenAI client
  (including streaming) works.

### M2 – WireGuard access and status page (first version)

- WireGuard listener with allowlist (configured WG network only),
  default-deny, header sanitization toward Splash.
- Status page including Splash log and statistics, reachable on both
  listeners.
- `doctor` check for WG interface/allowlist, firewall hints.
- Log rotation, service installation, documentation (including WireGuard
  setup).
- Tests for allowlist, route isolation, header leaks, streaming over WG.
- **Done when:** A client over WireGuard can use the OpenAI API without a
  key, non-WG sources are rejected, port 8000 is not reachable from outside,
  and the status page works over WireGuard.

### M3 – Later: Auth, users, and SQLite

- SQLite schema/migrations, users (`admin`/`member`), sessions, API keys
  (`Authorization: Bearer …`), roles, audit log.
- CLI and admin interface for users and keys; login/CSRF/rate limits.
- Optionally switch WireGuard/remote access to API key auth.
- **Done when:** Remote clients can authenticate with an API key and admins
  manage users/keys via the web interface.

### M4 – Later: Multi-user operation and production readiness

- Quotas, rate limits, fair queue, usage evaluation per user/key.
- DB backup/restore, load/soak tests, security review.
- **Done when:** Multiple users can work in parallel, an overloaded key is
  throttled, and a restart/backup restore works cleanly.

### M5 – Optional: Public access with HTTPS

- Public listener with HTTPS: either natively via `rustls` (port 443
  directly in the binary, certificates via `rustls-acme`/Let's Encrypt or
  manually) or Caddy as a reverse proxy in front.
- Auth and threat analysis for the public internet, invitation onboarding,
  password reset, extended abuse protection.
- **Done when:** External people can access over HTTPS with an invitation
  and their own accounts without installing WireGuard.

## 8. Test and quality strategy

- **Unit tests:** Configuration, CIDR allowlist, header sanitization, model
  resolution, queue/scheduler rules.
- **Integration tests:** Freeside against fake Splash over real HTTP
  connections; model switching, drain, streaming, abort.
- **Security matrix (first version):** Route isolation between local and
  WireGuard listeners, sources outside the allowlist, header sanitization,
  size limits, invalid paths.
- **Parity:** Old `splash-proxy` test scenarios (OpenAI) as reference.
- **Load/soak:** Many parallel streams, model switching under load, client
  aborts, limited memory.
- **CI:** Formatting, Clippy, tests, dependency checks; additionally regular
  builds on macOS arm64.

## 9. Open decisions

1. **Language:** Confirm Rust or switch to Go (decision in M0).
2. **Service start:** LaunchAgent (logged-in user) or LaunchDaemon with a
   dedicated service account?
3. **Replacement:** Will `splash-proxy` be replaced by Freeside? Existing
   data (statistics, configuration) does not have to be migrated.
4. **WireGuard endpoint:** Under which address/port is the WG network
   reachable (default proposal `10.77.0.0/24`, listener on `:8080`)?
5. **Later auth:** Should M3 come immediately or only once additional
   networks or people get access? (Not part of the first version.)
