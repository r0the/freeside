#!/usr/bin/env bash
# Build Freeside release binaries without Git, tag, push or deployment actions.

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

cargo fmt --check
cargo test
# Splash is an external runtime dependency, not a release binary.
cargo build --release --bin freeside

binary="${ROOT_DIR}/target/release/freeside"
if [[ ! -x "$binary" ]]; then
    printf 'Fehler: Release-Binary nicht gefunden oder nicht ausführbar: %s\n' "$binary" >&2
    exit 1
fi

printf 'Build abgeschlossen: %s\n' "$binary"
