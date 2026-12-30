# Freeside

Freeside is a Rust-based model router for Splash with a JavaScript web interface.
It provides direct HTTPS, SQLite persistence, role-based access, an OpenAI-compatible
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

The default listener is `https://127.0.0.1:8443`. A self-signed localhost certificate
is generated when `FREESIDE_TLS_CERT` and `FREESIDE_TLS_KEY` are not provided. Browser
warnings for that certificate are expected for local development. Existing PEM
certificates can be supplied through those two environment variables.

Other configuration variables:

- `FREESIDE_DATABASE_URL` (default `sqlite:freeside.db?mode=rwc`)
- `FREESIDE_LISTEN` (default `127.0.0.1:8443`)
- `FREESIDE_SPLASH_COMMAND` (default `splash`)
- `FREESIDE_SPLASH_PORT` (default `8001`)
- `FREESIDE_SPLASH_START_TIMEOUT_SECONDS`
- `FREESIDE_SPLASH_SHUTDOWN_TIMEOUT_SECONDS`

Splash is started on loopback with an internal random API key. The key is passed to the
child process and is not persisted in the repository or database.

## Roles

- `admin`: all functions, including user, API-key, and model administration.
- `api`: OpenAI-compatible API access and chat.
- `chat`: GUI chat only.

Browser sessions use `HttpOnly`, `Secure`, and `SameSite=Lax` cookies. Passwords are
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
