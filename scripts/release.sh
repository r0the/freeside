#!/usr/bin/env bash
# Freeside release workflow.
#
# Usage:
#   scripts/release.sh <patch|minor|major> [options]
#
# Options:
#   --deploy-script PATH       Executable that deploys the release binary.
#                              It is called as: PATH BINARY VERSION
#   --restart-command COMMAND  Shell command that restarts the local server.
#   --remote NAME              Git remote (default: origin or FREESIDE_REMOTE).
#   --dry-run                  Show the calculated release without changing files.
#
# Defaults target ~/Library/Application Support/Freeside and install/reload the
# dev.freeside LaunchAgent. Override them with FREESIDE_DEPLOY_DIR,
# FREESIDE_LAUNCH_AGENT_PATH, FREESIDE_RESTART_COMMAND, FREESIDE_DEPLOY_SCRIPT
# and FREESIDE_REMOTE. The restart command receives FREESIDE_VERSION, FREESIDE_TAG
# and FREESIDE_BINARY in its environment.

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CALLER_DIR="$PWD"
PACKAGE_NAME="freeside"
BINARY_REL="target/release/${PACKAGE_NAME}"

usage() {
    cat <<'EOF'
Usage: scripts/release.sh <patch|minor|major> [options]

Options:
  --deploy-script PATH       Deployment executable; called as PATH BINARY VERSION
  --restart-command COMMAND  Shell command to restart the local server
  --remote NAME              Git remote (default: origin)
  --dry-run                  Calculate the version without changing anything
  -h, --help                 Show this help

Defaults: FREESIDE_DEPLOY_DIR=~/Library/Application Support/Freeside and
the dev.freeside LaunchAgent. Override with FREESIDE_DEPLOY_SCRIPT,
FREESIDE_DEPLOY_DIR, FREESIDE_LAUNCH_AGENT_PATH, FREESIDE_RESTART_COMMAND
and FREESIDE_REMOTE.
EOF
}

die() {
    printf 'Fehler: %s\n' "$*" >&2
    exit 1
}

bump=""
deploy_script="${FREESIDE_DEPLOY_SCRIPT:-${ROOT_DIR}/scripts/deploy.sh}"
deploy_dir="${FREESIDE_DEPLOY_DIR:-${HOME}/Library/Application Support/Freeside}"
launch_agent_path="${FREESIDE_LAUNCH_AGENT_PATH:-${HOME}/Library/LaunchAgents/dev.freeside.plist}"
restart_command="${FREESIDE_RESTART_COMMAND:-launchctl bootout \"gui/$(id -u)/dev.freeside\" 2>/dev/null || true; for ((i=0; i<25; i++)); do launchctl print \"gui/$(id -u)/dev.freeside\" >/dev/null 2>&1 || break; sleep 0.2; done; launchctl bootstrap \"gui/$(id -u)\" \"${launch_agent_path}\"}"
remote="${FREESIDE_REMOTE:-origin}"
dry_run=false

while [[ $# -gt 0 ]]; do
    case "$1" in
        patch|minor|major)
            [[ -z "$bump" ]] || die "Nur ein Versionsumfang ist zulässig."
            bump="$1"
            shift
            ;;
        --deploy-script)
            [[ $# -ge 2 ]] || die "--deploy-script benötigt einen Pfad."
            deploy_script="$2"
            shift 2
            ;;
        --restart-command)
            [[ $# -ge 2 ]] || die "--restart-command benötigt einen Befehl."
            restart_command="$2"
            shift 2
            ;;
        --remote)
            [[ $# -ge 2 ]] || die "--remote benötigt einen Namen."
            remote="$2"
            shift 2
            ;;
        --dry-run)
            dry_run=true
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            usage >&2
            die "Unbekanntes Argument: $1"
            ;;
    esac
done

[[ -n "$bump" ]] || {
    usage >&2
    exit 2
}

for command_name in git cargo python3; do
    command -v "$command_name" >/dev/null 2>&1 || die "Befehl nicht gefunden: $command_name"
done

cd "$ROOT_DIR"

if [[ -n "$deploy_script" && "$deploy_script" != /* ]]; then
    deploy_script="${CALLER_DIR}/${deploy_script}"
fi

# A real release must start from a clean main branch. In particular, do not
# overwrite uncommitted user work while updating Cargo.toml/Cargo.lock.
if [[ "$dry_run" == false ]]; then
    [[ "$(git rev-parse --abbrev-ref HEAD)" == "main" ]] || \
        die "Releases können nur auf Branch main erstellt werden."
    [[ -z "$(git status --porcelain)" ]] || \
        die "Der Arbeitsbaum ist nicht sauber; uncommittete Änderungen nicht überschreiben."
    git remote get-url "$remote" >/dev/null 2>&1 || \
        die "Git-Remote nicht gefunden: $remote"
    [[ -x "${ROOT_DIR}/scripts/build.sh" ]] || \
        die "Build-Skript ist nicht ausführbar: ${ROOT_DIR}/scripts/build.sh"
    [[ -n "$deploy_script" ]] || \
        die "Deployment fehlt: --deploy-script oder FREESIDE_DEPLOY_SCRIPT angeben."
    [[ -x "$deploy_script" ]] || \
        die "Deployment-Skript ist nicht ausführbar: $deploy_script"
    [[ "$deploy_dir" == /* ]] || \
        die "Deployment-Ziel muss ein absoluter Pfad sein: $deploy_dir"
    [[ "$launch_agent_path" == /* ]] || \
        die "LaunchAgent-Pfad muss ein absoluter Pfad sein: $launch_agent_path"
    [[ -n "$restart_command" ]] || \
        die "Neustart fehlt: --restart-command oder FREESIDE_RESTART_COMMAND angeben."
fi

# This function only reads the Cargo files in dry-run mode. In apply mode it
# changes exactly the root package version in Cargo.toml and Cargo.lock.
version_info() {
    python3 - "$1" "$PACKAGE_NAME" "$2" <<'PY'
import re
import sys
from pathlib import Path

bump = sys.argv[1]
package_name = sys.argv[2]
apply_changes = sys.argv[3] == "false"


def transform_version(text, target_package=None, new_version=None):
    """Return a version, or replace it in the root package block."""
    lines = text.splitlines(keepends=True)
    active = False
    found = None

    for index, line in enumerate(lines):
        stripped = line.strip()
        if target_package is None:
            if stripped == "[package]":
                active = True
                continue
            if stripped.startswith("["):
                active = False
                continue
        else:
            if stripped == "[[package]]":
                active = False
                continue
            if stripped == f'name = "{target_package}"':
                active = True
                continue

        if active:
            match = re.match(r'^\s*version\s*=\s*"([^"]+)"', line)
            if match:
                found = match.group(1)
                if new_version is not None:
                    start, end = match.span(1)
                    lines[index] = line[:start] + new_version + line[end:]
                break

    if found is None:
        target = target_package or "root package"
        raise SystemExit(f"Paketversion nicht gefunden: {target}")

    return "".join(lines) if new_version is not None else found


toml_path = Path("Cargo.toml")
lock_path = Path("Cargo.lock")
toml_text = toml_path.read_text(encoding="utf-8")
lock_text = lock_path.read_text(encoding="utf-8")
current = transform_version(toml_text)
lock_current = transform_version(lock_text, package_name)
if lock_current != current:
    raise SystemExit("Cargo.toml und Cargo.lock haben unterschiedliche Paketversionen.")

match = re.fullmatch(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)", current)
if not match:
    raise SystemExit(f"Aktuelle Version ist kein einfaches SemVer: {current}")

major, minor, patch = (int(part) for part in match.groups())
if bump == "patch":
    new_version = f"{major}.{minor}.{patch + 1}"
elif bump == "minor":
    new_version = f"{major}.{minor + 1}.0"
elif bump == "major":
    new_version = f"{major + 1}.0.0"
else:
    raise SystemExit(f"Unbekannter Versionsumfang: {bump}")

if apply_changes:
    new_toml = transform_version(toml_text, new_version=new_version)
    new_lock = transform_version(lock_text, package_name, new_version)
    toml_path.write_text(new_toml, encoding="utf-8")
    lock_path.write_text(new_lock, encoding="utf-8")

print(f"{current} {new_version}")
PY
}

version_output="$(version_info "$bump" true)"
read -r current_version new_version <<< "$version_output"
tag="v${new_version}"

if [[ "$dry_run" == false && -n "$(git tag --list "$tag")" ]]; then
    die "Tag existiert bereits: $tag"
fi

if [[ "$dry_run" == true ]]; then
    if [[ -n "$restart_command" ]]; then
        restart_status="konfiguriert"
    else
        restart_status="<nicht konfiguriert>"
    fi
    cat <<EOF
Dry run: ${bump} ${current_version} -> ${new_version}
Tag: ${tag}
Es wurden keine Dateien oder Git-Refs verändert und der Server wurde nicht beendet.
Geplante Aktionen: Cargo-Version aktualisieren, Tests/Release-Build,
Versionscommit auf main, Tag und Push, Deployment und Server-Neustart.
Deployment-Skript: ${deploy_script:-<nicht konfiguriert>}
Neustartkommando: ${restart_status}
EOF
    exit 0
fi

version_info "$bump" false >/dev/null
printf 'Version: %s -> %s\n' "$current_version" "$new_version"

"${ROOT_DIR}/scripts/build.sh"

binary="${ROOT_DIR}/${BINARY_REL}"
[[ -x "$binary" ]] || die "Release-Binary nicht gefunden: $binary"

# Only the two version files belong to the release commit.
changed_files="$(git diff --name-only)"
expected_files=$'Cargo.lock\nCargo.toml'
[[ "$changed_files" == "$expected_files" ]] || \
    die "Unerwartete Änderungen vor dem Release-Commit: $changed_files"

git add -- Cargo.toml Cargo.lock
git commit -m "release: ${tag}"
git tag "$tag"
git push "$remote" main
git push "$remote" "$tag"

FREESIDE_DEPLOY_DIR="$deploy_dir" \
FREESIDE_LAUNCH_AGENT_PATH="$launch_agent_path" \
FREESIDE_RESTART_COMMAND="$restart_command" \
FREESIDE_VERSION="$new_version" \
FREESIDE_TAG="$tag" \
FREESIDE_BINARY="$binary" \
    "$deploy_script" "$binary" "$new_version"

printf 'Release %s erfolgreich deployed.\n' "$tag"
