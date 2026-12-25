# Splash Output Adapter

Freeside does not parse Splash's human-readable output throughout the manager.
All Splash-specific parsing lives in `src/splash_output.rs`. Structured signals
are preferred; the log parser remains a documented compatibility fallback and
unrecognized output is reported diagnostically without mutating router state.

## Event model

`classify_line(line)` returns `SplashLine::{Event, Ignored, Unrecognized}`.
Only `Event` may change router state. The typed `SplashEvent` variants are:

- `DownloadProgress { repo, done_bytes, total_bytes, percent }`
- `Loading { model }`
- `WarmingUp { step, total }`
- `Ready`
- `MissingModel`

`Ignored` covers ordinary non-state Splash log lines (for example request
logs or `Fetching …` lines). `Unrecognized` is reserved for lines that look
like an expected marker or structured event but cannot be parsed: a malformed
`Downloading`/`Warming up` line, a malformed JSON event line, or an unknown
JSON event type.

The manager routes serving output (`status::observe_splash_line`), preparation
output (`downloads::observe_download_line` / `apply_prep_event`), missing-model
detection (`state`/`prep`/`supervisor`) and start-failure decisions through the
adapter. No manager module contains its own Splash wording checks.

## Structured sources and precedence

Signals are consumed in this order:

1. **Splash 1.9+ serve record** (`<runtime>/serve-<port>.json`) matching the
   spawned child PID. The record is written atomically by Splash's launcher and
   server and contains `pid`, `phase`, optional `warmup`, and optional
   `failure`:
   - `{"pid": …, "phase": "starting"}`
   - `{"pid": …, "phase": "loading"}`
   - `{"pid": …, "phase": "warming", "warmup": {"steps_done": N, "steps": M}}`
   - `{"pid": …, "phase": "ready"}` (also written after a `recovering` phase)
   - `{"pid": …, "phase": "recovering"}`
   - `{"pid": …, "phase": "failed", "failure": {"kind": "…", "message": "…"}}`
     with optional shortfall fields (`bound`, `required_bytes`,
     `budget_bytes`, `plan_context_tokens`). Failure kinds include
     `configuration`, `model`, `device`, `internal`, `port`, `upgrade`,
     `install`, and `stopped`; `model` and `install` failures map to
     `MissingModel`.

   Runtime discovery checks `~/Library/Application Support/Splash/runtime`
   for packaged installs and `<source>/build/runtime` derived from the
   configured Splash command for source checkouts. `FREESIDE_SPLASH_RUNTIME_DIR`
   overrides discovery (used by tests and custom installations). Records with
   a mismatched PID (stale record from an earlier process on the same port),
   missing files, or invalid JSON/shape are ignored; log fallback stays active.
2. **Structured HTTP responses**: `/ready` (`{"ready": true}` or a `phase`
   field) and `/status` (`phase`/`state`, `ready`, `loading`, `warming`,
   `download`/`download_progress`/`progress` objects, missing-model flags).
   Unknown or absent fields fall back cleanly. During preparation Freeside
   probes both `/ready` and `/status`; readiness and loading/warming/progress
   state are applied from whichever structured signal is available.
3. **Structured JSON event lines**: a single JSON object per line, selected by
   an `event` (or `type`) field:
   - `{"event":"download_progress","repo":"owner/model","done_bytes":…,"total_bytes":…,"percent":…}`
     (`doneBytes` / `totalBytes` aliases are accepted)
   - `{"event":"loading","model":"…"}`
   - `{"event":"warming_up","step":N,"total":M}`
   - `{"event":"ready"}`
   - `{"event":"missing_model"}`

   JSON event lines take precedence over log-text parsing for the same line
   and update.
4. **Human-readable log parser (compatibility fallback)**:
   - Optional leading local `HH:MM:SS ` timestamp on status lines.
   - `Downloading <repo>: <done> <unit> of <total> <unit> (<percent>%)`
     supporting decimal/float values, optional percentage, and units
     `B`, `KB`, `MB`, `GB`, `TB`, `KiB`, `MiB`, `GiB`, `TiB` (plus `K`/`M`/`G`/`T`).
     The historical `done/total GB` slash form and mixed units such as
     `512 MB of 2 GB` are supported. Direct `parse_download_line` callers keep
     the strict prefix behavior (no implicit timestamp stripping).
   - `Loading …`, `Warming up · N of M steps` (also `Warming up: N/M`,
     optional `step` word), `Ready`, and missing-model markers
     `hf_hub_offline`, `not installed`, `not available locally`,
     `model is missing`, `is missing locally`, `not present locally`,
     `no local model`.

Exit codes are not used as a primary availability signal; the fake test double
uses exit codes only as behavior of its simulation, while real signals come
from the serve record, HTTP endpoints, or fallback text.

## Diagnostics

Each start or preparation context owns a `SplashOutputDiagnostics` tracker
with a phase (`start`, `check`, `download`). It logs the warning event
`splash.output.unrecognized` with `context`, `phase`, `elapsedMs`,
`recognizedEvents`, `unrecognizedLines` and a capped `sample` when:

- an `Unrecognized` line is observed (throttled to one warning per 10 seconds
  per context); the sample is control-character-normalized and capped at 160
  characters, and the raw line is never passed to state transitions;
- no expected marker (event or structured signal) appears within the phase
  grace period (5 seconds), or when a start/preparation phase finishes without
  any expected marker.

Unrecognized lines never mutate availability, download progress, or serving
state. Known noise lines are classified as `Ignored` and do not trigger
warnings.

## Versioned fixtures and updating for a new Splash version

Fixtures live in `tests/fixtures/splash_output/`:

- `v1-current.json` — current Splash 1.9 human-readable status/download output.
- `v0-legacy.json` — historical/alternate progress and status wording.
- `v2-json-events.json` — structured JSON event line format.
- `serve_record/v1-shapes.json` — Splash 1.9 `serve-<port>.json` phases,
  warmup, failure kinds, and stale-PID rejection.

Every line fixture declares `fixtureVersion`, `name`, and a list of cases with
`kind` (`event`, `ignored`, `unrecognized`) and expected event fields.
`tests` iterate all JSON files in the directory; missing expected events or a
classification mismatch fail the adapter fixture test.

When Splash changes output wording or record shapes:

1. Add new cases with a new fixture version/name (or extend the current fixture
   if it is the same format) without deleting older fixtures, so the adapter
   remains compatible with both versions.
2. If a structured field appears in Splash, add a typed parser in
   `src/splash_output.rs` and prefer it over log parsing; keep the fallback.
3. Run `cargo test` so all fixtures are exercised, then update this document
   and the structured precedence above if the format changed.
4. To test structured paths end-to-end, `fake_splash` supports
   `--fake-json-events`, `--fake-serve-record`,
   `--fake-serve-record-stale-pid`, `--fake-serve-record-only`, and
   `--fake-unrecognized-startup`. These test-only flags do not change default
   behavior.
