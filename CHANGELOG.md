# Changelog

All notable changes to Freeside are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
The versioning and release rules are described in
[docs/versioning.md](docs/versioning.md).

## [Unreleased]

### Changed

- Statistics redesign (PLAN.md §10.1): request statistics are now aggregated
  incrementally by a dedicated stats engine instead of rescanning all stored
  records on every status poll; `/status` and `/v1/proxy/stats` snapshots no
  longer scale with total request volume (memory is bounded by per-model
  daily rollups plus the 90-day retention window). The 90-day retention is
  enforced continuously — in-memory buckets are pruned and `stats.jsonl` is
  compacted atomically — and JSONL persistence runs through a bounded
  background writer, so request completion never waits on disk I/O under the
  router lock. Public JSON shapes are unchanged, except that the
  `succeeded`/`failed`/`aborted` outcome counters were removed from the
  statistics JSON (`/status`, `/v1/proxy/stats`).

## [0.2.0] - 2026-12-25

First feature-complete development release.

### Added

- OpenAI-compatible router for Splash with `/v1/chat/completions`,
  `/v1/completions`, `/v1/responses`, and `/v1/models` (including SSE
  streaming, aliases, and model-name rewriting).
- On-demand Splash supervision: one model at a time, FIFO request queue,
  draining before model switches, crash handling, and orphan cleanup.
- Offline availability checks and cancellable model downloads/preparation
  from the status page and control endpoints.
- Status page with models, active requests, download progress, memory usage,
  statistics, recent model starts, Splash output, and the running Freeside
  version; JSON status and statistics endpoints.
- Separate WireGuard listener with CIDR allowlist and action-header
  protection for control routes.
- Bounded request/response streaming, bounded shutdown with grace period,
  and cleanup of in-flight work on `SIGINT`/`SIGTERM`.
- Allowlisted client-header forwarding toward Splash.
- `doctor` diagnostics and macOS LaunchAgent generation via
  `service install`.
- Structured JSON Lines logging and persistent request statistics.

[Unreleased]: https://github.com/r0the/freeside/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/r0the/freeside/releases/tag/v0.2.0
