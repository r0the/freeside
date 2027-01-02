# Freeside

Freeside is a Rust-based model router for Splash with a Vue 3 and reka-ui web interface.
It provides HTTP, SQLite persistence, role-based access, an OpenAI-compatible
chat endpoint, and administration APIs for users, API keys, and models.

The web GUI includes live status with memory, active/queued queries, per-model
and time-range statistics, Splash logs, a read-only models overview for
non-admin users, chat, user/API-key administration, and full
model catalog management (add from curated presets and edit via dialogs, including
OpenAI model ID, name, generation defaults, LoRA settings, max completion
tokens, active/inactive state, and default selection; models can only be added
from the curated preset catalog (model family → variant, ordered by quantization
type; the format is selected automatically when a family has only one format);
the Hugging Face ID is fixed
after creation; plus
download and cancel with repository/file progress, model switch, LoRA download,
tombstone removal, and
confirmed deletion of weights of removed models). Generation defaults and LoRA
settings are stored with each model and applied to chat requests.

## Model identifiers

Each catalog model carries these identifiers:

- `key`: internal, stable identifier (`model-<random>`), used in administration
  routes and as the Splash served-model name. Never changes.
- `huggingFaceId`: upstream model repository id (for example
  `org/model-GGUF:quant`), passed to `splash serve --model` and used for the
  local Hugging Face cache. Immutable after creation.
- `id`: OpenAI-compatible model identifier. Editable; defaults to the
  Hugging Face ID when not set. Unique within the catalog. Returned as `id` by
  `GET /v1/models`.
- `name`: display name, unique within the catalog.

OpenAI API requests resolve `model` by `id` first, then `name`. Only active
models are accepted; unmatched values and inactive models are rejected. Requests
without `model` use the active default model. Administration routes accept
`key` as well, including for inactive models, so they can be reactivated or
edited. The upstream request body always carries the internal `key`.

## Model metadata

`GET /v1/models` returns only active, locally available models. Each entry
contains `id`, `object` and `name`, extended with OpenRouter-style metadata when known:

- `context_length`
- `architecture`: `modality`, `input_modalities`, `output_modalities`
- `reasoning`: `mandatory`, `default_enabled`, `supported_efforts`,
  `default_effort`, plus `supported_parameters`
- `top_provider`: `context_length`, `max_completion_tokens`

Capabilities come from Splash's `/v1/models` response for the loaded model and
are cached per catalog model. The read-only `/v1/models` endpoint is available
to `admin`, `api`, and `chat` principals; it exposes only active, locally
available models and their public metadata. `maxCompletionTokens` is an optional per-model
catalog setting (editable in the web GUI) and is published as
`top_provider.max_completion_tokens`. Unknown fields are omitted.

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
- `FREESIDE_SPLASH_REQUEST_TIMEOUT_SECONDS` (default `600`)
- `FREESIDE_SPLASH_QUEUE_TIMEOUT_SECONDS` (default `30`)
- `FREESIDE_SPLASH_DOWNLOAD_TIMEOUT_SECONDS` (default `3600`)
- `FREESIDE_SPLASH_MAX_CONCURRENT_REQUESTS` (default `4`)
- `FREESIDE_SPLASH_MAX_QUEUED_REQUESTS` (default `32`)
- `FREESIDE_TUNNEL_LISTEN` (optional, e.g. `0.0.0.0:8080`)
- `FREESIDE_TUNNEL_ALLOWED_CIDRS` (required with the tunnel listener; comma-separated allowlist)

The optional tunnel listener serves the same application to clients whose source address
matches the configured CIDR allowlist. The local listener remains on loopback.

Splash is an external runtime dependency and is not included in the Freeside
release build. Install a version greater than `1.9.3` separately, for example
with Homebrew, and make its `splash` executable available through `PATH`.
Homebrew locations (`/opt/homebrew/bin` and `/usr/local/bin`) and `~/.local/bin`
are also searched when the LaunchAgent has a minimal `PATH`. Splash is started
on loopback with an internal random API key. The key is passed to the child
process and is not persisted in the repository or database.

## Roles

- `admin`: all functions, including user, API-key, and model administration.
- `api`: OpenAI-compatible API access, chat, status, statistics, and the public models overview.
- `chat`: GUI chat, status, statistics, and the read-only models overview.

Browser sessions use `HttpOnly` and `SameSite=Lax` cookies. Passwords are
hashed with Argon2; API keys and session tokens are stored only as hashes.

## Main endpoints

- `POST /api/auth/login`, `POST /api/auth/logout`, `GET /api/auth/me`
- `POST /api/chat`
- `POST /v1/chat/completions`
- `GET /v1/models`
- `GET /status`, `GET /v1/proxy/stats`, `GET /v1/proxy/log`, `GET /v1/proxy/deps`
- `/api/admin/users`, `/api/admin/users/{id}/roles`
- `/api/admin/api-keys`, `/api/admin/api-keys/{id}`
- `GET /api/admin/catalog`, `GET /api/admin/models/presets`
  (hierarchical: `families[].formats[].variants[]`, variants ordered by kind)
- `GET/POST /api/admin/models`, `PATCH/DELETE /api/admin/models/{key}`
  (`POST` requires `preset` with a curated variant's `huggingFaceId`;
  arbitrary `huggingFaceId` values are rejected)
- `PUT /api/admin/models/{key}/default`
- `POST/DELETE /api/admin/models/{key}/download`, `POST /api/admin/models/{key}/switch`
- `GET /api/admin/models/{key}/lora`, `POST /api/admin/models/{key}/lora/download`
- `DELETE /api/admin/models/{key}/weights`
- `GET /health`
- `GET /api/version` (public package version for the web client)

## LaunchAgent deployment

`scripts/deploy.sh` installs the binary and renders the LaunchAgent template
`launchagents/dev.freeside.plist`. The template contains placeholders rather than
machine-specific paths or credentials. The default installation target is
`~/Library/LaunchAgents/dev.freeside.plist`; `FREESIDE_LAUNCH_AGENT_PATH` can
override it. `FREESIDE_LAUNCH_AGENT_TEMPLATE` and `FREESIDE_LOG_DIR` are also
available for custom deployments.

The database, Splash command/port, listener and optional tunnel settings are
rendered from `FREESIDE_DATABASE_URL`, `FREESIDE_SPLASH_COMMAND`,
`FREESIDE_SPLASH_PORT`, `FREESIDE_LISTEN`, `FREESIDE_TUNNEL_LISTEN` and
`FREESIDE_TUNNEL_ALLOWED_CIDRS`. Values not provided through the environment are
preserved from an existing installed LaunchAgent before falling back to
defaults, so a deployment keeps machine-specific paths and tunnel settings.
Tunnel settings are omitted unless both tunnel values are provided. The
deployment script validates and stages the binary, web assets and LaunchAgent
before replacing the running installation. Only then does it reload the agent
with `bootout` and `bootstrap`. If activation, restart or the post-restart
health check fails, it restores the previous files and restarts the previous
service. `scripts/deploy.sh BINARY VERSION --dry-run` validates everything
without changing files or stopping the server; `scripts/release.sh` dry-runs
also never touch the running server.

## Development

```sh
cargo fmt --check
cargo test
cargo build --bin freeside
```

The web interface uses Vue 3, reka-ui and Vite. Its source lives in `web/src`;
the generated browser assets are emitted into the existing `web` directory so
the Rust static file server does not need a separate asset route.

```sh
cd web
npm ci
npm run dev    # Vite development server
npm test       # Vitest unit and component tests
npm run build  # production assets for the Rust server
```

Node.js 22.13 or newer is required for the frontend toolchain.

The release build intentionally builds only `freeside`; Splash is not bundled.
`src/bin/fake_splash.rs` remains a controllable upstream test double for local
integration testing and is not part of the release build.
