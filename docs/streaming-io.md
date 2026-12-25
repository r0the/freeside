# Streaming I/O and Bounded Shutdown

This document describes the Stage 1 bounded request/response I/O path and the
bounded shutdown sequence. Stage 2 (forwarding request bodies before the
upload is complete, i.e. live-tail streaming) is intentionally **not**
implemented.

## Request path

1. `src/http.rs` checks the lifecycle early, rejects a declared
   `Content-Length` above `maxBodyBytes`, and reads the full request body with
   `src/body.rs::read_request_body` before any upstream request is started.
2. The body size limit (`maxBodyBytes`, default `128M`) is enforced while
   streaming chunks in: exceeding it returns `413 request_too_large`
   deterministically and drops any temporary spool.
3. Up to `INLINE_BODY_LIMIT` (256 KiB) the body stays in a `Vec<u8>`/`Bytes`.
   Larger bodies spill to a private temporary file created with `tempfile`
   (mode `0600`, prefix `freeside-body-p<pid>-`, suffix `.tmp`) in the system
   temp directory. The file is owned by a `TempPath` RAII guard and is removed
   on success, error, client abort and forced shutdown. At startup stale spool
   files whose PID is no longer alive or that are older than 24 hours are
   removed.
4. For `Content-Type: *json*` requests the body is inspected incrementally by
   `src/json_stream.rs` (`JsonTokenizer`) with a `RequestScanSink`. The scanner
   extracts the last top-level `model` string and the top-level `stream` bool,
   tolerating arbitrary key order, nested objects/arrays, escapes/unicode
   surrogate pairs and large irrelevant values. Invalid JSON, non-object JSON
   or an empty `model` falls back exactly to the previous behavior: the current
   or default model is used and no rewrite happens.
5. Request model alias rewriting (for names that cannot be passed as
   `--served-model-name`) uses `transform::JsonModelRewriter::replace_all` as
   a streaming top-level JSON transformer:
   - inline bodies are rewritten in memory (bounded by 256 KiB);
   - spooled bodies are read in chunks, passed through the incremental
     rewriter and sent upstream as a streaming body, never loaded fully into
     RAM. The scanner records the count and raw byte length of top-level
     `model` string values so the new `Content-Length` is calculated exactly
     without buffering the body.
6. `Content-Length` is set explicitly with the exact final (possibly
   rewritten or spooled) body length. Client headers are filtered by the
   explicit allowlist in `src/http.rs` (only `Content-Type` and
   `Content-Encoding` are forwarded, singly); all other headers are dropped
   and Freeside-managed `Host`, `Content-Length` and optional internal
   `Authorization` are used instead. See
   [header-forwarding.md](header-forwarding.md).

## Response path

Responses are **always streamed** from Splash (`ObservedStream`); there is no
full-response buffering path.

- **Non-SSE JSON model renaming:** `transform::JsonModelRewriter::replace_if_equals`
  rewrites top-level `"model"` string values incrementally (only when the
  decoded value equals the upstream model ID). All other bytes pass through
  unchanged. When a response is transformed its `Content-Length` is dropped
  and the response is chunked, as before.
- **SSE:** framing stays line based (`SseLineRewriter` and `ResponseObserver`).
  Rewriting and usage/TTFT observation are bounded by `MAX_SSE_LINE_BYTES`
  (1 MiB): a line that exceeds the cap is passed through/ignored instead of
  growing memory without bound. Usage/TTFT/content-delta behavior is unchanged.
- **Non-SSE metrics:** the old 16 MiB buffering is gone. A streaming
  usage observer (`UsageSink` over `JsonTokenizer`) incrementally extracts
  `usage`, `message.usage` and `response.usage` fields (`prompt_tokens` /
  `input_tokens`, `completion_tokens` / `output_tokens`,
  `prompt_tokens_details.cached_tokens` /
  `input_tokens_details.cached_tokens` / `cache_read_input_tokens` /
  `cached_tokens`) with the same precedence as the previous serde_json path.
  Invalid JSON yields no usage metrics, as before.
- Response headers are copied with the existing hop-by-hop/content-length
  filtering and status codes are preserved.

## Bounded limits

| Limit | Value | Purpose |
| --- | --- | --- |
| `maxBodyBytes` | configured, default `128M` | Request body size limit (`413`). |
| `INLINE_BODY_LIMIT` | `256 KiB` | Requests above this spool to disk. |
| `MAX_SSE_LINE_BYTES` | `1 MiB` | Bounded SSE line/pending buffer for rewrite & observation. |
| `MAX_STRING_CAPTURE` | `4096` bytes | JSON tokenizer cap for keys/strings. |
| `MAX_NUMBER_CAPTURE` | `64` bytes | JSON tokenizer cap for numbers. |
| `MAX_DEPTH` | `128` | JSON nesting cap (matches serde_json's default). |
| `MAX_KEY_CAPTURE` | `256` bytes | Top-level key capture in the model rewriter. |

## Bounded shutdown

Configuration: `shutdown.graceSeconds` (camelCase JSON, default `10`, finite
and `>= 0`; converted to milliseconds). Existing configurations without the
field use the default. `splash.shutdownTimeoutSeconds` remains the
SIGTERM→SIGKILL timeout for stopping a Splash process group.

Phases (`ShutdownPhase` in `src/shutdown.rs`, delivered via a
`tokio::sync::watch` channel; `RouterState.lifecycle` remains the persisted
truth):

1. **Running** → **Graceful** (`Manager::begin_shutdown`, called immediately on
   `SIGINT`/`SIGTERM` before awaiting listeners):
   - sets `Lifecycle::ShuttingDown`;
   - cancels an active preparation job;
   - atomically drains the queue while holding the same lock order
     `inner -> queue` used by `acquire`/`status_snapshot`, so no queue entry
     can be inserted after shutdown starts; every queued entry receives
     `503 shutting_down`;
   - notifies scheduler/lease waiters and signals listeners to stop accepting
     new connections.
2. **Graceful** → **Forced** (`Manager::force_shutdown`, at the grace deadline):
   - rejects any lingering queue entries again;
   - body reads, upstream request sends and response streams observe the watch
     channel and abort/end immediately (returning `503 shutting_down` where no
     response has started, otherwise ending the stream/connection);
   - `ObservedStream` flushes/records partial metrics and finalizes the request
     record as aborted with `shutting_down`.
3. **Cleanup** (`Manager::finish_shutdown`, idempotent and bounded):
   - awaits the preparation task with a bounded timeout (aborting and killing
     its process group if needed);
   - acquires `operation_lock` with a bounded timeout so no switch/start races
     cleanup;
   - stops the Splash serving process group (`SIGTERM`, then `SIGKILL` after
     `splash.shutdownTimeoutSeconds`);
   - removes the state file and logs `proxy.stop`.

`main.rs` allows listeners to drain for `shutdown.graceSeconds`, then enters
the forced phase, joins listeners with a bounded timeout, and runs cleanup
inside an overall deadline of approximately
`graceSeconds + splash.shutdownTimeoutSeconds + 5 s`. If that outer deadline
expires, `Manager::emergency_cleanup` kills tracked serving/preparation process
groups and removes the state file before exiting non-zero. Normal and forced
shutdowns exit zero after cleanup.

Cancellation points:

- `acquire`: atomic lifecycle check + queue push under `inner -> queue`;
  waits also select on the shutdown watch.
- `scheduler_loop`: exits and drains the queue on shutdown; `switch_to` waits
  (check poll, operation lock, drain) select on shutdown and never starts a
  model after shutdown starts.
- `start_model`: checks the lifecycle under the child+inner locks before
  spawning (so no new Splash child spawns after shutdown begins), and its
  `/ready` polling/start-timeout loop aborts on shutdown, stopping the child
  within the configured splash shutdown timeout.
- `run_prep_process` / `stop_serving_for_download`: selects on cancellation
  and shutdown in check/download/drain/ready waits; finalization transitions
  reject shutdown; spawns are guarded by the lifecycle lock.
- `FinishGuard`/`Lease`: forced stream drops finalize request records and
  release active-request leases; temp request spools are cleaned by RAII.

## Known limitations

- **Stage 2 / live-tail streaming is not implemented:** the full request body
  is received and validated before any bytes are sent to Splash.
- A top-level `model` string longer than the 4 KiB capture cap is treated as
  absent, falling back to the default model without alias rewriting (real
  model names/aliases are far shorter).
- SSE lines above 1 MiB are forwarded unmodified and skipped for usage/TTFT
  observation.
- The JSON model rewriter handles top-level `"model"` fields only and passes
  the stream through unchanged if nesting exceeds 128 levels.
- Spool files live in the system temp directory and are cleaned by RAII plus
  startup cleanup for dead PIDs / files older than 24 h. A hard `SIGKILL` of
  Freeside itself can still leave a spool file until the next startup/cleanup.

## Modules

| File | Contents |
| --- | --- |
| `src/body.rs` | Body limit/spool/inline source, request JSON scanner, request rewrite body, temp cleanup |
| `src/json_stream.rs` | Incremental bounded JSON tokenizer/sink used for request scanning and usage observation |
| `src/transform.rs` | Top-level JSON model rewriter, bounded SSE line rewriter, incremental usage observer, response observer |
| `src/shutdown.rs` | `ShutdownPhase`, shutdown watch helpers and `503 shutting_down` error |
| `src/http.rs` | Streaming request/response integration, forced cancellation, response transformation |
| `src/main.rs` | Signal handling, graceful/forced listener phases, overall shutdown deadline |
| `src/manager/` | Shutdown phases on `Manager`, cancellation-aware scheduler/supervisor/prep/downloads |
