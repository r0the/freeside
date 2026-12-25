# Router State Model

Freeside keeps all mutable routing state in one aggregate, `RouterState`
(`src/manager/state.rs`). The state is made of four orthogonal aspects, each
with its own type and its own transition methods:

| Aspect | Type | Meaning |
| --- | --- | --- |
| Serving | `Serving` | Lifecycle of the single Splash serving instance |
| Local availability | `ModelSlot` / `Local` (one per model) | Fact about the local model cache |
| Preparation | `Option<PrepJob>` (at most one globally) | Running availability check, download or finalization |
| Lifecycle | `Lifecycle` | `Running` or `ShuttingDown` (the manager also exposes `ShutdownPhase` `Running` → `Graceful` → `Forced` to cancel waits; see [streaming-io.md](streaming-io.md)) |

Serving and preparation can run at the same time by design (a model is served
while another model is downloaded), so a single flat enum would only produce
illegal combinations. The state is therefore modelled as an aggregate with
orthogonal facets and invariants, not as one combinatorial enum.

`Phase` and the availability strings exposed by the API (`/status`,
`/v1/models`, 409 messages) are **projections** of `RouterState`; they are not
stored separately anymore.

## Serving

```rust
enum Serving {
    Idle,
    Starting { model, instance, pid: Option<u32>, started_at },
    Ready    { model, instance, pid: u32, started_at, ready_at },
    Stopping { model, instance, pid: Option<u32>, started_at, ready_at },
    Failed   { failure: Start | Crash, started_at },
}
```

Transitions (implemented as methods on `RouterState`):

| Transition | Method(s) | Notes |
| --- | --- | --- |
| `Idle`/`Failed` → `Starting` | `begin_serving` | Increments `instance_seq`, replaces the log buffer, clears legacy download list |
| `Starting` → `Ready` | `set_starting_pid`, `mark_serving_ready` | Requires a PID; sets the model's `Local` state to `Available` |
| `Starting`/`Ready` → `Stopping` → `Idle` | `begin_stopping`, `mark_stopped` | Used for switches, downloads in finalization and shutdown |
| `Starting` → `Failed` or `Idle` | `mark_start_failed` | Missing model output → `Local::Missing` + `Idle`; other start errors → `Local::Unknown { last_error }` + `Failed { Start }` |
| `Ready` → `Failed` | `handle_unexpected_child_exit` | Unexpected Splash exit → `Failed { Crash }` |

Projections: `Serving::phase()` yields the public `Phase` (`stopped`,
`starting`, `ready`, `stopping`, `failed`), `current_model()` returns `Some`
only for `Starting`/`Ready`/`Stopping`, `pid()`, `started_at()`, `ready_at()`
and `error()` return values only from states where they are meaningful.

## Local availability

```rust
enum Local {
    Unknown { last_error: Option<String> }, // not blocking
    Available,
    Missing,                                // confirmed absent, blocks with 409
    Failed { error: String },               // last preparation failed, blocks with 409
}
```

`ModelSlot` stores `Local` and `updated_at` per configured model. The old
combined `AvailabilityState` is gone; its non-job values map directly to
`Local`, while its job values are derived from `PrepJob`:

| Step | Local state | Prep job |
| --- | --- | --- |
| startup | `Unknown` | – (startup loop starts `PrepJob { CheckOnly }`) |
| availability check running | unchanged | `Checking` |
| check finds model available | `Available` | cleared |
| check proves missing | `Missing` | cleared |
| check inconclusive | `Unknown { last_error }` | cleared |
| download running | unchanged | `Downloading` |
| loading begins / drain | unchanged | `Finalizing` |
| cancel requested | unchanged | `Cancelling` |
| download finished | `Available` | cleared |
| download cancelled | `Missing` (check cancel: `Unknown`) | cleared |
| download failed | `Failed { error }` | cleared |

## Preparation job

```rust
struct PrepJob {
    model: usize,
    stage: PrepStage, // Checking | Downloading | Finalizing | Cancelling
    progress: Option<DownloadProgress>,
    loading_started: bool,
    cancel: Option<oneshot::Sender<()>>,
}
```

There is at most one `PrepJob` globally. The async task that runs the separate
`spawn_prep_process` child is tracked in `Manager::prep_handle` (not in the
state aggregate, because its `JoinHandle` is awaited outside the state lock).
All completion paths go through `Manager::finish_prep_job`, which clears the
job, applies the resulting `Local` state and clears the handle atomically with
respect to new job starts.

Finalization ordering remains: when Splash prints `Loading`, the preparation
process group is stopped with `SIGSTOP`; `operation_lock` is taken;
`begin_finalizing` moves the job to `Finalizing`; the serving instance is
drained and stopped; then `SIGCONT` resumes the preparation process. This
guarantees two models never load weights concurrently.

## Derived API views

`Manager::model_unavailable_error`, `RouterState::availability_state`,
`RouterState::model_availability_json` and `Manager::model_entries` are the
only places that translate internal state into API/status output:

- `availability_state(key)` returns the `PrepJob` stage for the model if it has
  an active job, otherwise `Local::as_str()` (`unknown`, `available`, `missing`,
  `failed`).
- `model_availability_json(key)` emits the same JSON shape as before
  (`state`, `localAvailable`, `error`, `updatedAt`, `download`); errors of the
  local cache are hidden while a preparation job is active.
- 404/409 behaviour is unchanged; the 409 `model_not_available` messages are
  derived from the job stage or the `Local` state.

Legacy display caches (`downloads`, `loading_progress`, `memory_samples`,
`splash_log`) remain telemetry fields on `RouterState`; they are not part of
the state machine. Request statistics no longer live there either: per
[PLAN.md §10.1](../PLAN.md) they are kept by the dedicated `StatsEngine`
(`src/stats.rs`), decoupled from `RouterState`. A finished request hands its
`StatRecord` to the engine (short separate lock, no disk I/O on the request
path); the engine aggregates incrementally (session totals plus per-model,
per-local-day rollups), derives the `/status` and `/v1/proxy/stats` snapshots
from those rollups (O(days × models) instead of O(all records)), persists
records through a bounded background writer, and enforces the 90-day
retention continuously (bucket pruning plus atomic `stats.jsonl` compaction).
`RouterState` keeps only the live counters (`request_counts`,
`by_model_counts`), the bounded `model_history` ring buffer and
`last_generation`. The public JSON contract is unchanged;
`summarize_records` remains only as a test/verification reference.

## Module layout

| File | Contents |
| --- | --- |
| `src/manager/mod.rs` | Module wiring, public re-exports, `Manager` struct and construction |
| `src/manager/state.rs` | State types, `RouterState`, transition methods, state unit tests |
| `src/manager/scheduler.rs` | Queue, `acquire`, `scheduler_loop`, `switch_to`, `Grant`/`Lease` |
| `src/manager/supervisor.rs` | Splash process lifecycle, log readers, state file, `shutdown` |
| `src/manager/downloads.rs` | Availability/download APIs, progress observation, line parsing |
| `src/manager/prep.rs` | Background preparation process spawning and supervision loop |
| `src/manager/status.rs` | Request metrics, status/statistics snapshots, model listing, memory sampling |
| `src/stats.rs` | `StatsEngine`: incremental aggregation, retention/compaction, persistence writer; `summarize_records` reference |

## Rules for future changes

1. Never assign `RouterState` fields from outside `state.rs` for state-machine
   transitions; add or use a transition method instead.
2. Keep `Phase` and availability strings as projections; do not store them in
   addition to `Serving`/`Local`/`PrepJob`.
3. Add a unit test in `state.rs` for every new state transition, and run the
   integration suite (`cargo test`) because the JSON status contract is checked
   there.
