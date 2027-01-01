# Freeside

Freeside is a Rust-based model router for Splash with a JavaScript web interface.
It provides HTTP, SQLite persistence, role-based access, an OpenAI-compatible
chat endpoint, and administration APIs for users, API keys, and models.

## Local setup

Set the initial administrator credentials and the initial Splash model in the environment:

- `FREESIDE_ADMIN_USERNAME`
- `FREESIDE_ADMIN_PASSWORD` (at least 12 characters)
- `FREESIDE_SPLASH_MODEL`

Then start the server:

```sh
cargo run
```

The default listener is `http://127.0.0.1:8000`. HTTPS is currently disabled for local
development and should be restored before exposing the administration interface outside
a trusted local environment.

Other configuration variables:

- `FREESIDE_DATABASE_URL` (default `sqlite:freeside.db?mode=rwc`)
- `FREESIDE_LISTEN` (default `127.0.0.1:8000`)
- `FREESIDE_SPLASH_COMMAND` (default `splash`)
- `FREESIDE_SPLASH_PORT` (default `8001`)
- `FREESIDE_SPLASH_START_TIMEOUT_SECONDS`
- `FREESIDE_SPLASH_SHUTDOWN_TIMEOUT_SECONDS`
- `FREESIDE_TUNNEL_LISTEN` (optional, e.g. `0.0.0.0:8080`)
- `FREESIDE_TUNNEL_ALLOWED_CIDRS` (required with the tunnel listener; comma-separated allowlist)

The optional tunnel listener serves the same application to clients whose source address
matches the configured CIDR allowlist. The local listener remains on loopback.

Splash is started on loopback with an internal random API key. The key is passed to the
child process and is not persisted in the repository or database.

## Roles

- `admin`: all functions, including user, API-key, and model administration.
- `api`: OpenAI-compatible API access and chat.
- `chat`: GUI chat only.

Browser sessions use `HttpOnly` and `SameSite=Lax` cookies. Passwords are
hashed with Argon2; API keys and session tokens are stored only as hashes.

## Main endpoints

- `POST /api/auth/login`, `POST /api/auth/logout`, `GET /api/auth/me`
- `POST /api/chat`
- `POST /v1/chat/completions`
- `GET /v1/models`
- `/api/admin/users`, `/api/admin/users/{id}/roles`
- `/api/admin/api-keys`, `/api/admin/api-keys/{id}`
- `/api/admin/models`, `/api/admin/models/{key}/default`
- `GET /health`

## Development

```sh
cargo fmt --check
cargo test
cargo build --bins
```

`src/bin/fake_splash.rs` is a controllable upstream test double for local integration
testing.
