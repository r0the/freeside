# Freeside – Project Plan

Updated: 2026-12-25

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

## 10. Technical follow-up backlog

Prioritized follow-ups from the architecture review. They do not block the
first version but should be addressed in the order listed.

### 10.1 Statistics redesign (priority 1, open)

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

### 10.2 Robust Splash output handling (priority 2, open)

**Problem today:** Download progress and "model is missing locally" detection
are scraped from human-readable Splash output (`parse_download_line`,
`line_indicates_missing_model`, `observe_splash_line`). Any wording change in
Splash silently breaks progress, missing detection or finalization.

**Goal:** Make the router resilient to Splash output changes and surface
unrecognized output instead of failing silently.

**Design:** Centralize all Splash-specific parsing in one adapter module with
explicit, versioned fixtures. Prefer structured sources where Splash offers
them (JSON `/status`, `/ready`, exit codes or machine-readable events) over log
text. Keep the log parser only as a documented compatibility fallback, log a
warning when expected markers do not appear, and cover known Splash output
variants with tests.

**Acceptance:** Adapter tests cover current and historical output fixtures;
availability/download state depends on structured signals where available;
unexpected output produces a visible diagnostic without corrupting state.

### 10.3 Bounded, ordered shutdown (priority 2, done)

**Status:** Implemented; see [docs/streaming-io.md](docs/streaming-io.md) for
the shutdown phases, cancellation points and configuration.

**Problem today:** `serve()` waits without a timeout for graceful shutdown of
the listener tasks before calling `manager.shutdown()`. The manager's
`ShuttingDown` flag is only set after the listeners have drained, and open SSE
streams can delay shutdown indefinitely.

**Goal:** Bounded shutdown that stops accepting new work immediately, rejects
queued work, and cleans up Splash and the state file reliably.

**Design:** On SIGINT/SIGTERM, set the manager lifecycle to `ShuttingDown`
first (fail queued requests, block new acquires) and initiate listener
shutdown. Allow in-flight requests to finish up to a configurable grace period,
then cancel remaining connections/streams, stop the Splash instance and remove
the state file. Keep cleanup idempotent and add an overall shutdown deadline.

**Acceptance:** Tests with in-flight SSE stream, queued switch/download and
idle server prove shutdown finishes within the deadline; queued requests get
`503 shutting_down`; no orphan Splash process or stale state file remains.

### 10.4 Streaming request/response path (priority 3, Stage 1 done; Stage 2 open)

**Status:** Stage 1 (bounded request/response streaming, no live-tail
streaming) is implemented; see [docs/streaming-io.md](docs/streaming-io.md).
Stage 2 (forwarding request bodies before they are fully received/validated,
i.e. live-tail upload streaming) remains open.

**Problem today:** Request bodies up to `maxBodyBytes` (default 128 MiB) are
fully buffered in memory, as are non-SSE responses (plus up to 16 MiB of
observation buffering). Parallel large requests are a memory risk.

**Goal:** Bound per-request memory independently of body/response size while
preserving OpenAI compatibility, model rewriting, size limits and metrics.

**Design:** Stream request bodies toward Splash instead of buffering the whole
body; extract the `model` field with a streaming/bounded JSON pre-scan or
spool larger bodies to a temporary file. Forward responses as a stream in all
cases; make the metrics observer incremental and bounded (the rewrite path
already buffers only complete SSE lines). Apply the configured size limit
before any spooling/buffering and clean up temporary data reliably.

**Acceptance:** Large request/response tests show bounded memory and unchanged
`413` behaviour, model alias rewriting, SSE streaming and metrics recording.

### 10.5 Remove blocking calls from async paths (priority 3, open)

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

### 10.6 Forward headers via allowlist (priority 3, open)

**Problem today:** Client request headers are forwarded to Splash using a
denylist (hop-by-hop, `Host`, `Content-Length`, `Authorization`, `x-api-key`).
Other headers such as `Cookie` or `X-Forwarded-*` are passed through.

**Goal:** Only forward headers the OpenAI-compatible API actually needs.

**Design:** Replace the denylist with an explicit allowlist of safe client
headers (e.g. `Content-Type`, `Accept`, relevant `OpenAI-*` headers if
supported) and drop everything else; continue to inject only the configured
internal `splash.apiKey`. Keep a documented list for future endpoints and test
that cookies, forwarded headers and auth headers never reach Splash.

**Acceptance:** Tests assert that non-allowlisted client headers (including
`Cookie`, `X-Forwarded-*`, `Authorization`, `x-api-key`) are absent upstream,
while supported clients and internal auth continue to work.

### 10.7 Configuration and instance safety (priority 3, open)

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

### 10.8 Status page assets and CSP (priority 4, open)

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

### 10.9 Platform isolation (priority 4, open)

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
