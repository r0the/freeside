#!/usr/bin/env bash
# Install a Freeside release binary into a configured local directory.
# Called by release.sh as: deploy.sh BINARY VERSION
# Defaults to ~/Library/Application Support/Freeside; FREESIDE_DEPLOY_DIR overrides it.

set -euo pipefail

if [[ $# -ne 2 ]]; then
    printf 'Usage: %s BINARY VERSION\n' "$0" >&2
    exit 2
fi

binary="$1"
version="$2"
deploy_dir="${FREESIDE_DEPLOY_DIR:-${HOME}/Library/Application Support/Freeside}"

if [[ -z "$deploy_dir" ]]; then
    printf 'Fehler: FREESIDE_DEPLOY_DIR muss das absolute Zielverzeichnis enthalten.\n' >&2
    exit 1
fi
if [[ "$deploy_dir" != /* ]]; then
    printf 'Fehler: FREESIDE_DEPLOY_DIR muss ein absoluter Pfad sein.\n' >&2
    exit 1
fi
if [[ ! -x "$binary" ]]; then
    printf 'Fehler: Release-Binary ist nicht ausführbar: %s\n' "$binary" >&2
    exit 1
fi

mkdir -p "$deploy_dir"
target="${deploy_dir}/freeside"
temporary="${target}.new.$$"
trap 'rm -f "$temporary"' EXIT
install -m 0755 "$binary" "$temporary"
mv -f "$temporary" "$target"
trap - EXIT

printf 'Deployed Freeside %s to %s\n' "$version" "$target"
