# ADR 0001: Language Rust

- Status: accepted
- Date: 2026-12-24

## Context

Freeside is a long-running HTTP router in front of exactly one Splash
instance. It must stream responses, supervise processes reliably, load
strictly validated configuration, and run as a single binary on macOS arm64.
In M0, Rust was weighed against Go.

## Decision

We implement Freeside in **Rust (edition 2024)**.

- HTTP/streaming: `axum`/`hyper` + `tokio`
- Configuration: `serde`/`serde_json`
- CLI: `clap`
- Upstream client: `reqwest` with `rustls` (no OpenSSL)
- Later TLS/ACME: `rustls` + `rustls-acme`

Go is not used because Rust is already established for the project and its
type safety and ecosystem for HTTP streaming and TLS are preferred.

## Consequences

- A single binary with no runtime dependencies.
- `Cargo.lock` is committed; CI checks `fmt`, `clippy -D warnings`, and
  tests.
- The test double `fake-splash` is written in Rust (`src/bin/fake_splash.rs`);
  there is no Node.js dependency.
