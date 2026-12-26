# Freeside – Project Plan

Updated: 2026-12-26

Freeside is a robust model router for
[Splash](https://github.com/incoai/splash). It runs exactly one Splash
instance, switches models on demand, and provides an **OpenAI-compatible
API** plus a status interface. The existing prototype `splash-proxy` serves
as a functional reference and remains in operation unchanged until it is
replaced.

The first version targets a single operator: **no authentication**, only
local access and access over WireGuard (transport-level allowlist).

## 1. Goals

### First version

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

**Decision: Rust (edition 2024), target binary for macOS arm64**
(see [ADR 0001](docs/adr/0001-language-rust.md)).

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

1. **Service start:** LaunchAgent (logged-in user) or LaunchDaemon with a
   dedicated service account?
2. **Replacement:** Will `splash-proxy` be replaced by Freeside? Existing
   data (statistics, configuration) does not have to be migrated.
3. **WireGuard endpoint:** Under which address/port is the WG network
   reachable (default proposal `10.77.0.0/24`, listener on `:8080`)?
4. **Later auth:** Should M3 come immediately or only once additional
   networks or people get access? (Not part of the first version.)

## 10. Technical follow-up backlog

Prioritized follow-ups from the architecture review. They do not block the
first version but should be addressed in the order listed.

### 10.1 Statistics redesign (priority 1, done – 2026-12-25)

> **Status:** Implemented in `src/stats.rs` (`StatsEngine`): finished requests
> hand a `StatRecord` to a dedicated engine (short separate lock, no disk I/O
> on the request path); aggregates are updated incrementally (session totals
> plus per-model, per-local-day rollups), snapshots derive `session`/`overall`
> from those rollups (O(days × models)), persistence runs through a bounded
> background writer, and the 90-day retention is enforced continuously
> (bucket pruning plus atomic `stats.jsonl` compaction). Public JSON shapes
> are unchanged; `summarize_records` remains only as a test/verification
> reference. Covered by unit tests (parity, boundaries, retention, corrupt
> lines, concurrency, bounded memory) plus a manual soak benchmark.

**Problem today:**

- Every finished request is stored twice (`session_records` and
  `StatsStore.records`), so memory grows with request volume.
- The 90-day retention is only applied in `StatsStore::load` at startup;
  during long uptime neither memory nor `stats.jsonl` shrinks.
- `/status` and `/v1/proxy/stats` re-aggregate all stored records on every poll
  while holding the central `RouterState` mutex; poll cost is O(all records)
  and blocks request admission/completion.
- The JSONL append runs synchronously on the request finish path.

**Goal:**

- Keep the public JSON shape of `/status` (`stats`), `/v1/proxy/stats`
  (`?range=day|week|month|all`), per-model counters, `lastGeneration` and
  `modelStarts` unchanged; `.jsonl` remains the persistence format.
- Bound memory independently of request volume (rollups plus a bounded raw
  window) and enforce the 90-day retention continuously.
- Make snapshots O(models × ranges/buckets) instead of O(all records).
- No statistics file I/O and no full-history scan under the router state lock.

**Design:**

- Introduce a dedicated statistics component (own state/lock or actor task),
  decoupled from `RouterState`. Request completion only hands over a
  `StatRecord` (short separate lock or bounded channel; never blocks the
  request path on disk I/O).
- Update aggregates incrementally when a record arrives: session totals
  (process lifetime), per-model counters and time-bucketed rollups (e.g.
  hour/day) from which `day`/`week`/`month`/`all` are derived without scanning
  individual records. Reuse `summarize_records` only for tests/verification.
- Persist records through a background writer/queue; periodically (not only at
  startup) prune records older than 90 days and compact `stats.jsonl`
  atomically (temp file + rename). Handle write failures without affecting
  requests.
- Keep `modelStarts`/history as a small bounded ring buffer in `RouterState`;
  do not include it in the statistics rewrite.

**Acceptance criteria:**

- Unit tests prove incremental aggregation matches `summarize_records` for all
  ranges (`session`, `day`, `week`, `month`, `all`), including local-time range
  boundaries.
- Runtime retention/compaction test (records older than 90 days disappear from
  memory and file without restart).
- Concurrent append + snapshot tests; partial/corrupt lines are ignored.
- Soak/benchmark shows bounded memory and poll latency independent of total
  request count; existing integration tests stay green (`fmt`, `clippy -D
  warnings`, `cargo test`).

### 10.2 Live-tail request streaming (priority 3, Stage 2, open)

**Problem today:** Stage 1 of the streaming work receives and validates the
full request body before forwarding; large uploads still wait for the complete
body and go through a temp-file spool before the queue/lease is granted and the
request reaches Splash. Queueing, model switching and loading cannot overlap
with the remaining upload.

**Goal:** Once the top-level `model` field is known and the lease is granted,
forward the buffered/spooled prefix plus the remaining request body live to
Splash. Requests whose `model` appears early avoid waiting for the full upload
and avoid a full spool round-trip, while memory stays bounded and Stage 1
behavior remains the fallback.

**Design:** Read a bounded prefix until top-level `model` (and `stream` when
available) is found; if it is not found within the threshold, fall back to the
Stage 1 spool path. After resolving the model and acquiring the lease, stream
the prefix (inline or temp file) followed by the remaining client body through
a bounded channel with backpressure. Reject declared `Content-Length` above
`maxBodyBytes` immediately; for chunked uploads exceeding the limit mid-stream,
cancel the upstream request and return `413 request_too_large` while no
response has started. Keep alias rewriting streaming, update the `stream`
metric flag if it is discovered later, and honor the shutdown/cancellation
phases for body reads and upstream sends. Clean up temp data on all paths.

**Acceptance:** Tests prove queue/model switch overlaps a slow upload for early
`model` fields, late or missing `model` falls back to the Stage 1 spool path,
mid-upload limit violations return `413` without leaking upstream work, client
aborts and forced shutdown clean up temp files/requests, memory stays bounded,
and all existing request/response/streaming/metrics tests stay green.

### 10.3 Remove blocking calls from async paths (priority 3, open)

**Problem today:** `vm_stat` every 3 s, `ps` for orphan detection/process
metadata and several `std::fs` operations run directly in async tasks and can
block Tokio worker threads.

**Goal:** Keep the async runtime free of blocking syscalls/process spawns and
avoid holding state locks while doing I/O.

**Design:** Move process spawning, `vm_stat`, `ps` and filesystem work into
`tokio::task::spawn_blocking` or dedicated background tasks (batched/periodic
for memory sampling and state/log writes). Do not hold `RouterState` or job
locks across blocking sections; use atomic file replacement for state/stats.

**Acceptance:** No blocking subprocess/filesystem calls on async request or
scheduler paths; behavior and sampling intervals unchanged; tests still pass.

### 10.4 Configuration and instance safety (priority 3, open)

**Problem today:** Configuration is loaded once (changes require a restart),
unknown JSON fields are silently ignored, and there is no single-instance lock
despite `PLAN.md` mentioning one.

**Goal:** Fail loudly on configuration mistakes, prevent accidental double
instances and make configuration changes safe.

**Design:** Reject unknown fields (`deny_unknown_fields`) with clear error
messages; add a single-instance lock/pid file tied to the config/state
directory preventing a second Freeside from managing the same Splash
instance. Optionally add validated configuration reload (SIGHUP or control
action) that atomically swaps the config or rejects invalid changes while
keeping the old configuration.

**Acceptance:** Unknown config keys fail startup with a clear message; a
second instance exits cleanly without touching the running instance; reload
(if implemented) preserves service on invalid input and has tests.

### 10.5 Status page assets and CSP (priority 4, open)

**Problem today:** The status page embeds inline CSS/JavaScript, requiring
`'unsafe-inline'` in the CSP, and its JavaScript has no automated tests.

**Goal:** Remove inline-script relaxation and make the status page testable
while keeping it lean and server-rendered.

**Design:** Serve the status page's CSS/JS as embedded same-origin assets
(e.g. `/assets/status.js`, `/assets/status.css`) or use per-response nonces,
and tighten CSP to `script-src 'self'` without `'unsafe-inline'`. Add tests for
asset routes, MIME types, caching and CSP headers plus a lightweight DOM/JS
behaviour test (e.g. with a headless runtime or isolated unit tests).

**Acceptance:** CSP contains no `'unsafe-inline'` for scripts; status page
works on local and WireGuard listeners; asset routes and basic interactions
are covered by tests.

### 10.6 Platform isolation (priority 4, open)

**Problem today:** Process-group handling via `libc`/`pre_exec`, `ps`,
`vm_stat` and LaunchAgent generation are Unix/macOS-specific and mixed into
manager modules.

**Goal:** Keep macOS as the supported target but isolate platform-specific
code so it is documented, replaceable and degrades cleanly elsewhere.

**Design:** Move platform code behind `#[cfg]` modules or a small platform
trait (process groups/signals, memory sampling, service installation) with
no-op or portable fallbacks. Prefer portable Rust/process APIs where they fit
and document the supported platform matrix.

**Acceptance:** Platform-specific code lives in dedicated modules; non-Unix
builds (or at least `cargo check` on a non-macOS target) compile with clean
fallbacks; behaviour on macOS is unchanged and covered by existing tests.

## 11. DynDNS, WireGuard-Status und macOS-App (planned, 2026-12-26)

Freeside grows from a Splash router into a small self-hosting tool. New
features live in Freeside as strictly decoupled modules (own config section,
own state, own background task; never coupled to `RouterState`/`Manager`),
disabled by default, and keep the existing trust zones (loopback +
WireGuard allowlist, no authentication until M3).

### 11.1 DynDNS client (generic)

- `src/ddns.rs`: configurable update URL with `{ip}`, `{token}` and
  `{domain}` placeholders (URL-encoded substitution, `https://` only).
  Token from `ddns.token` in config or overridden by
  `FREESIDE_DDNS_TOKEN` (same pattern as `splash.apiKey`); the token and
  the fully substituted URL are never logged, only the HTTP status code.
- Current IP from a configurable `ipCheckUrl` (plain text); the last
  reported IP is persisted (atomic rename, like the state file) and an
  update is sent only on change. IP-detection failure means no update.
  Success is HTTP 2xx. Background task in `serve()`, interval from
  config (default 300 s).
- CLI: `freeside ddns check` (show current IP, no update),
  `freeside ddns update [--force]`. Status in `GET /status` and in
  `doctor`. Tests: pure placeholder/change-detection functions, HTTP
  behind an injectable fetch function.

### 11.2 WireGuard status (read-only first)

- The existing `wireguard` config section stays the HTTP allowlist
  listener. Management status uses a separate `wireguardAdmin` section
  (`enabled`, `wgCommand`).
- `src/wireguard_admin.rs`: parse `wg show all dump` via
  `spawn_blocking` (backlog 10.3). `GET /wireguard/status` (JSON) plus a
  status-page section and `freeside wireguard status`. Only public keys,
  endpoints, allowed IPs, last handshake and transfer counters — no
  private keys or config files over HTTP, no `sudo`, graceful
  degradation when `wg` is unavailable. `doctor` probes the binary.
- Write operations (peer creation, key generation, QR codes,
  up/down) are gated: only after an auth decision (M3) or explicit risk
  acceptance, CLI first (config files `0600`), GUI second. `wg-quick`
  up/down typically needs root, which a LaunchAgent user cannot do
  without passwordless `sudo`.

### 11.3 macOS app (native SwiftUI)

- `app/` in this repository, macOS 26+ (Liquid Glass), SwiftUI + `URLSession` + Swift
  Concurrency, no third-party runtime. The app is a thin HTTP client
  over the existing JSON APIs (`/health`, `/status?format=json`,
  `/v1/models`, `/v1/proxy/*`, later `/wireguard/status`); `status.html`
  stays the browser fallback.
- The server keeps running as an independent LaunchAgent, decoupled
  from the app lifecycle. The app bundles the matching `freeside`
  binary and can install it: copy to
  `~/Library/Application Support/Freeside/`, generate the plist and
  register via `SMAppService` (`launchctl` fallback), start it, check
  versions via `/health`. Uninstall removes the agent, keeps
  config/state unless explicitly confirmed.
- Profiles: local (`127.0.0.1:8000`, auto-detected) with full control
  (service management, config editor), remote (WireGuard IP or DynDNS
  hostname) read-only except model control behind an explicit
  confirmation dialog and an "unauthenticated" marker — a UI guard,
  not a security boundary. Secrets go to the Keychain. Remote is plain
  HTTP until M5, so remote profiles belong on WireGuard.
- Distribution: DMG + Developer ID signing + notarization + Sparkle
  auto-update, built in CI from one tag. App Store / sandbox is a
  later, separate decision (conflicts with LaunchAgent installation).
  Developer ID availability is still open; local unsigned builds work
  until then. The `.icns` is generated once from `app-icon.svg`.
- Phases: (0) server preparation — `service start/stop/restart/status/
  uninstall`, `doctor --format json`; (1) app skeleton: profiles,
  HTTP client, read-only dashboard, menu bar; (2) local install and
  service control; (3) model control and local config editor;
  (4) DynDNS/WireGuard sections; (5) signing, notarization, Sparkle.
