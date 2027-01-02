#!/usr/bin/env bash
# Install a Freeside release binary, its web assets and its LaunchAgent safely.
# Usage: deploy.sh BINARY VERSION [--dry-run]
# Called by release.sh as: deploy.sh BINARY VERSION
# Defaults to ~/Library/Application Support/Freeside; FREESIDE_DEPLOY_DIR overrides it.
#
# The deployment is staged and validated before the running server is touched.
# If activation, restart or the post-restart health check fails, the previous
# binary, web assets and LaunchAgent are restored and the previous service is
# started again. --dry-run performs validation only and never stops the server.

set -euo pipefail

usage() {
    cat <<EOF
Usage: $0 BINARY VERSION [--dry-run]

Deploy BINARY as VERSION, including the built web assets in ./web and the
rendered LaunchAgent. The running server is only restarted after all files have
been validated and staged. --dry-run validates everything without changing
files or stopping the server.
EOF
}

dry_run=false
positional=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --dry-run)
            dry_run=true
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        --)
            shift
            positional+=("$@")
            break
            ;;
        -*)
            printf 'Fehler: Unbekannte Option: %s\n' "$1" >&2
            usage >&2
            exit 2
            ;;
        *)
            positional+=("$1")
            shift
            ;;
    esac
done

if [[ ${#positional[@]} -ne 2 ]]; then
    usage >&2
    exit 2
fi

binary="${positional[0]}"
version="${positional[1]}"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
deploy_dir="${FREESIDE_DEPLOY_DIR:-${HOME}/Library/Application Support/Freeside}"
launch_agent_path="${FREESIDE_LAUNCH_AGENT_PATH:-${HOME}/Library/LaunchAgents/dev.freeside.plist}"
launch_agent_dir="$(dirname "$launch_agent_path")"
launch_agent_template="${FREESIDE_LAUNCH_AGENT_TEMPLATE:-${ROOT_DIR}/launchagents/dev.freeside.plist}"
log_dir="${FREESIDE_LOG_DIR:-${HOME}/Library/Logs/Freeside}"
health_url="${FREESIDE_HEALTH_URL:-}"
health_timeout_seconds="${FREESIDE_HEALTH_TIMEOUT_SECONDS:-15}"
skip_health_check="${FREESIDE_SKIP_HEALTH_CHECK:-0}"

if [[ -z "$version" ]]; then
    printf 'Fehler: Version darf nicht leer sein.\n' >&2
    exit 1
fi
if [[ -z "$deploy_dir" ]]; then
    printf 'Fehler: FREESIDE_DEPLOY_DIR muss das absolute Zielverzeichnis enthalten.\n' >&2
    exit 1
fi
if [[ "$deploy_dir" != /* ]]; then
    printf 'Fehler: FREESIDE_DEPLOY_DIR muss ein absoluter Pfad sein.\n' >&2
    exit 1
fi
if [[ ! -f "$binary" || ! -x "$binary" || ! -s "$binary" ]]; then
    printf 'Fehler: Release-Binary fehlt, ist leer oder nicht ausführbar: %s\n' "$binary" >&2
    exit 1
fi
if [[ "$launch_agent_path" != /* ]]; then
    printf 'Fehler: FREESIDE_LAUNCH_AGENT_PATH muss ein absoluter Pfad sein.\n' >&2
    exit 1
fi
if [[ "$log_dir" != /* ]]; then
    printf 'Fehler: FREESIDE_LOG_DIR muss ein absoluter Pfad sein.\n' >&2
    exit 1
fi
if [[ ! -f "$launch_agent_template" ]]; then
    printf 'Fehler: LaunchAgent-Vorlage nicht gefunden: %s\n' "$launch_agent_template" >&2
    exit 1
fi
if ! command -v python3 >/dev/null 2>&1; then
    printf 'Fehler: python3 wird zum Rendern der LaunchAgent-Vorlage benötigt.\n' >&2
    exit 1
fi
if ! [[ "$health_timeout_seconds" =~ ^[0-9]+$ ]]; then
    printf 'Fehler: FREESIDE_HEALTH_TIMEOUT_SECONDS muss eine ganze Zahl sein.\n' >&2
    exit 1
fi

restart_command="${FREESIDE_RESTART_COMMAND:-}"
if [[ -z "$restart_command" ]]; then
    restart_command="launchctl bootout \"gui/$(id -u)/dev.freeside\" 2>/dev/null || true; for ((i=0; i<25; i++)); do launchctl print \"gui/$(id -u)/dev.freeside\" >/dev/null 2>&1 || break; sleep 0.2; done; launchctl bootstrap \"gui/$(id -u)\" \"${launch_agent_path}\"}"
fi

# Preserve machine-specific values from an existing LaunchAgent unless the
# corresponding environment variable is explicitly provided.
existing_env_value() {
    local key="$1"
    if [[ ! -f "$launch_agent_path" ]]; then
        return 0
    fi
    python3 - "$launch_agent_path" "$key" <<'PY'
import plistlib
import sys
from pathlib import Path

with Path(sys.argv[1]).open("rb") as handle:
    plist = plistlib.load(handle)
environment = plist.get("EnvironmentVariables")
if not isinstance(environment, dict):
    raise SystemExit(0)
value = environment.get(sys.argv[2])
if isinstance(value, str):
    sys.stdout.write(value)
PY
}

if [[ -n "${FREESIDE_DATABASE_URL:-}" ]]; then
    database_url="$FREESIDE_DATABASE_URL"
else
    database_url="$(existing_env_value FREESIDE_DATABASE_URL)"
    database_url="${database_url:-sqlite://${deploy_dir}/freeside.db?mode=rwc}"
fi
if [[ -n "${FREESIDE_SPLASH_COMMAND:-}" ]]; then
    splash_command="$FREESIDE_SPLASH_COMMAND"
else
    splash_command="$(existing_env_value FREESIDE_SPLASH_COMMAND)"
    # Older deployments pointed at a bundled engine. Use the installed
    # command instead unless the operator explicitly configured a path.
    if [[ "$splash_command" == "${deploy_dir}/splash" ]]; then
        splash_command="splash"
    fi
    splash_command="${splash_command:-splash}"
fi
if [[ -n "${FREESIDE_SPLASH_PORT:-}" ]]; then
    splash_port="$FREESIDE_SPLASH_PORT"
else
    splash_port="$(existing_env_value FREESIDE_SPLASH_PORT)"
    splash_port="${splash_port:-8001}"
fi
if [[ -n "${FREESIDE_LISTEN:-}" ]]; then
    listen="$FREESIDE_LISTEN"
else
    listen="$(existing_env_value FREESIDE_LISTEN)"
    listen="${listen:-127.0.0.1:8000}"
fi
if [[ -n "${FREESIDE_TUNNEL_LISTEN+x}" ]]; then
    tunnel_listen="$FREESIDE_TUNNEL_LISTEN"
else
    tunnel_listen="$(existing_env_value FREESIDE_TUNNEL_LISTEN)"
fi
if [[ -n "${FREESIDE_TUNNEL_ALLOWED_CIDRS+x}" ]]; then
    tunnel_allowed="$FREESIDE_TUNNEL_ALLOWED_CIDRS"
elif [[ -n "$tunnel_listen" ]]; then
    tunnel_allowed="$(existing_env_value FREESIDE_TUNNEL_ALLOWED_CIDRS)"
else
    tunnel_allowed=""
fi

if [[ -n "$tunnel_listen" && -z "$tunnel_allowed" ]]; then
    printf 'Fehler: FREESIDE_TUNNEL_ALLOWED_CIDRS ist bei aktiviertem Tunnel erforderlich.\n' >&2
    exit 1
fi
if [[ -z "$tunnel_listen" && -n "$tunnel_allowed" ]]; then
    printf 'Fehler: FREESIDE_TUNNEL_LISTEN ist bei gesetzten Allowlist-CIDRs erforderlich.\n' >&2
    exit 1
fi

web_source="${ROOT_DIR}/web"

validate_web_assets() {
    local root="$1"
    local file
    for file in index.html app.js; do
        if [[ ! -s "${root}/${file}" ]]; then
            printf 'Fehler: Web-Asset fehlt oder ist leer: %s\n' "${root}/${file}" >&2
            return 1
        fi
    done
    if [[ ! -d "${root}/assets" ]] || [[ -z "$(find "${root}/assets" -type f -print -quit 2>/dev/null)" ]]; then
        printf 'Fehler: Web-Assets fehlen in %s/assets.\n' "$root" >&2
        return 1
    fi
    python3 - "$root" <<'PY'
import re
import sys
from pathlib import Path

root = Path(sys.argv[1])
html = (root / "index.html").read_text(encoding="utf-8")
refs = re.findall(r'''(?:src|href)=["']/(?!/)([^"']+)["']''', html)
if not refs:
    raise SystemExit("index.html enthält keine lokalen Asset-Referenzen")
missing = [ref for ref in refs if not (root / ref).is_file()]
if missing:
    raise SystemExit("Referenzierte Web-Assets fehlen: " + ", ".join(missing))
PY
}

validate_web_assets "$web_source"

staging_dir=""
agent_temporary=""
backup_dir=""
cleanup() {
    local status=$?
    trap - EXIT
    if [[ -n "${staging_dir:-}" && -d "$staging_dir" ]]; then
        rm -rf "$staging_dir"
    fi
    if [[ -n "${agent_temporary:-}" && -e "$agent_temporary" ]]; then
        rm -f "$agent_temporary"
    fi
    exit "$status"
}
trap cleanup EXIT

if [[ "$dry_run" == true ]]; then
    staging_dir="$(mktemp -d "${TMPDIR:-/tmp}/freeside-deploy-dry-run.XXXXXX")"
else
    mkdir -p "$deploy_dir" "$log_dir" "$launch_agent_dir"
    staging_dir="$(mktemp -d "${deploy_dir}/.deploy-staging.XXXXXX")"
fi
chmod 0755 "$staging_dir"

target="${deploy_dir}/freeside"
web_target="${deploy_dir}/web"
staged_agent="${staging_dir}/LaunchAgent.plist"
agent_temporary="${launch_agent_path}.new.$$"

# Render the template with plistlib so paths are XML-escaped correctly.
FREESIDE_RENDER_BINARY="$target" \
FREESIDE_RENDER_DEPLOY_DIR="$deploy_dir" \
FREESIDE_RENDER_DATABASE_URL="$database_url" \
FREESIDE_RENDER_SPLASH_COMMAND="$splash_command" \
FREESIDE_RENDER_SPLASH_PORT="$splash_port" \
FREESIDE_RENDER_LISTEN="$listen" \
FREESIDE_RENDER_LOG_DIR="$log_dir" \
FREESIDE_RENDER_TUNNEL_LISTEN="$tunnel_listen" \
FREESIDE_RENDER_TUNNEL_ALLOWED_CIDRS="$tunnel_allowed" \
FREESIDE_RENDER_EXISTING_PLIST="$launch_agent_path" \
python3 - "$launch_agent_template" "$staged_agent" <<'PY'
import os
import plistlib
import sys
from pathlib import Path

template_path, output_path = sys.argv[1:3]
existing_path = Path(os.environ["FREESIDE_RENDER_EXISTING_PLIST"])
existing_environment = {}
if existing_path.is_file():
    with existing_path.open("rb") as handle:
        existing = plistlib.load(handle)
    environment = existing.get("EnvironmentVariables")
    if isinstance(environment, dict):
        existing_environment = environment

with Path(template_path).open("rb") as handle:
    plist = plistlib.load(handle)

replacements = {
    "{{BINARY}}": os.environ["FREESIDE_RENDER_BINARY"],
    "{{DEPLOY_DIR}}": os.environ["FREESIDE_RENDER_DEPLOY_DIR"],
    "{{DATABASE_URL}}": os.environ["FREESIDE_RENDER_DATABASE_URL"],
    "{{SPLASH_COMMAND}}": os.environ["FREESIDE_RENDER_SPLASH_COMMAND"],
    "{{SPLASH_PORT}}": os.environ["FREESIDE_RENDER_SPLASH_PORT"],
    "{{LISTEN}}": os.environ["FREESIDE_RENDER_LISTEN"],
    "{{LOG_DIR}}": os.environ["FREESIDE_RENDER_LOG_DIR"],
    "{{TUNNEL_LISTEN}}": os.environ["FREESIDE_RENDER_TUNNEL_LISTEN"],
    "{{TUNNEL_ALLOWED_CIDRS}}": os.environ["FREESIDE_RENDER_TUNNEL_ALLOWED_CIDRS"],
}


def render(value):
    if isinstance(value, str):
        for placeholder, replacement in replacements.items():
            value = value.replace(placeholder, replacement)
        return value
    if isinstance(value, list):
        return [render(item) for item in value]
    if isinstance(value, dict):
        return {render(key): render(item) for key, item in value.items()}
    return value


plist = render(plist)
environment = plist.setdefault("EnvironmentVariables", {})
for key, value in existing_environment.items():
    environment.setdefault(key, value)
if not environment.get("FREESIDE_TUNNEL_LISTEN"):
    environment.pop("FREESIDE_TUNNEL_LISTEN", None)
    environment.pop("FREESIDE_TUNNEL_ALLOWED_CIDRS", None)

Path(output_path).write_bytes(plistlib.dumps(plist))
os.chmod(output_path, 0o644)
PY

python3 - "$staged_agent" "$target" "$deploy_dir" <<'PY'
import plistlib
import sys
from pathlib import Path

path, target, deploy_dir = sys.argv[1:4]
with Path(path).open("rb") as handle:
    plist = plistlib.load(handle)
if plist.get("ProgramArguments") != [target]:
    raise SystemExit("LaunchAgent zeigt nicht auf das neue Binary")
if plist.get("WorkingDirectory") != deploy_dir:
    raise SystemExit("LaunchAgent hat ein unerwartetes Arbeitsverzeichnis")
if not isinstance(plist.get("EnvironmentVariables"), dict):
    raise SystemExit("LaunchAgent enthält keine Umgebung")
PY
if command -v plutil >/dev/null 2>&1 && ! plutil -lint "$staged_agent" >/dev/null; then
    printf 'Fehler: Gerenderte LaunchAgent-Konfiguration ist ungültig.\n' >&2
    exit 1
fi

if ! install -m 0755 "$binary" "$staging_dir/freeside"; then
    printf 'Fehler: Binary konnte nicht in das Staging-Verzeichnis kopiert werden.\n' >&2
    exit 1
fi
if ! cmp -s "$binary" "$staging_dir/freeside"; then
    printf 'Fehler: Kopiertes Binary weicht von der Quelle ab.\n' >&2
    exit 1
fi

if ! install -d "$staging_dir/web/assets"; then
    printf 'Fehler: Web-Staging-Verzeichnis konnte nicht angelegt werden.\n' >&2
    exit 1
fi
if ! install -m 0644 "${web_source}/index.html" "${staging_dir}/web/index.html" ||
   ! install -m 0644 "${web_source}/app.js" "${staging_dir}/web/app.js" ||
   ! cp -R "${web_source}/assets/." "${staging_dir}/web/assets/"; then
    printf 'Fehler: Web-Assets konnten nicht in das Staging-Verzeichnis kopiert werden.\n' >&2
    exit 1
fi
validate_web_assets "$staging_dir/web"

if [[ "$dry_run" == true ]]; then
    printf 'Dry run: Freeside %s würde nach %s deployt.\n' "$version" "$deploy_dir"
    printf 'Geprüft: Binary, Web-Assets, LaunchAgent-Vorlage und Konfiguration.\n'
    printf 'Es wurden keine Dateien verändert und der Server wurde nicht beendet.\n'
    exit 0
fi

printf 'Staging erfolgreich; aktiviere Freeside %s ...\n' "$version"

backup_dir="$(mktemp -d "${deploy_dir}/.deploy-backup.XXXXXX")"
had_binary=false
had_web=false
had_agent=false
activated_binary=false
activated_web=false
activated_agent=false
restart_attempted=false

if [[ -e "$target" ]]; then
    if ! cp -p "$target" "${backup_dir}/freeside"; then
        printf 'Fehler: Vorheriges Binary konnte nicht gesichert werden.\n' >&2
        rm -rf "$backup_dir"
        exit 1
    fi
    had_binary=true
fi
if [[ -e "$web_target" ]]; then
    if ! cp -R "$web_target" "${backup_dir}/web"; then
        printf 'Fehler: Vorherige Web-Assets konnten nicht gesichert werden.\n' >&2
        rm -rf "$backup_dir"
        exit 1
    fi
    had_web=true
fi
if [[ -e "$launch_agent_path" ]]; then
    if ! cp -p "$launch_agent_path" "${backup_dir}/launchagent.plist"; then
        printf 'Fehler: Vorheriger LaunchAgent konnte nicht gesichert werden.\n' >&2
        rm -rf "$backup_dir"
        exit 1
    fi
    had_agent=true
fi

run_restart() {
    FREESIDE_VERSION="$version" \
    FREESIDE_TAG="${FREESIDE_TAG:-v${version}}" \
    FREESIDE_BINARY="${FREESIDE_BINARY:-$binary}" \
        bash -c "$restart_command"
}

rollback_deployment() {
    local restore_failed=false

    if [[ "$had_binary" == true ]]; then
        if ! install -m 0755 "${backup_dir}/freeside" "${backup_dir}/freeside.restore" ||
           ! mv -f "${backup_dir}/freeside.restore" "$target"; then
            restore_failed=true
        fi
    elif [[ "$activated_binary" == true ]]; then
        rm -f "$target" || restore_failed=true
    fi

    if [[ "$had_web" == true ]]; then
        if ! rm -rf "$web_target" || ! mv "${backup_dir}/web" "$web_target"; then
            restore_failed=true
        fi
    elif [[ "$activated_web" == true ]]; then
        rm -rf "$web_target" || restore_failed=true
    fi

    if [[ "$had_agent" == true ]]; then
        if ! install -m 0644 "${backup_dir}/launchagent.plist" "$agent_temporary" ||
           ! mv -f "$agent_temporary" "$launch_agent_path"; then
            restore_failed=true
        fi
    elif [[ "$activated_agent" == true ]]; then
        rm -f "$launch_agent_path" || restore_failed=true
    fi

    if [[ "$restart_attempted" == true ]]; then
        printf 'Vorheriger Dienst wird wieder gestartet ...\n' >&2
        if ! run_restart; then
            printf 'Warnung: Vorheriger Dienst konnte nicht automatisch gestartet werden.\n' >&2
        fi
    fi

    if [[ "$restore_failed" == true ]]; then
        printf 'Warnung: Wiederherstellung unvollständig; Sicherung verbleibt unter %s\n' "$backup_dir" >&2
    else
        rm -rf "$backup_dir"
        backup_dir=""
    fi
}

if ! mv -f "${staging_dir}/freeside" "$target"; then
    printf 'Fehler: Neues Binary konnte nicht aktiviert werden.\n' >&2
    rollback_deployment
    exit 1
fi
activated_binary=true

if ! rm -rf "$web_target" || ! mv "${staging_dir}/web" "$web_target"; then
    printf 'Fehler: Neue Web-Assets konnten nicht aktiviert werden.\n' >&2
    rollback_deployment
    exit 1
fi
activated_web=true

if ! install -m 0644 "$staged_agent" "$agent_temporary" ||
   ! mv -f "$agent_temporary" "$launch_agent_path"; then
    printf 'Fehler: Neue LaunchAgent-Konfiguration konnte nicht aktiviert werden.\n' >&2
    rollback_deployment
    exit 1
fi
activated_agent=true

restart_attempted=true
if ! run_restart; then
    printf 'Fehler: Neustart fehlgeschlagen; vorherige Version wird wiederhergestellt.\n' >&2
    rollback_deployment
    exit 1
fi

if [[ -z "$health_url" && "$skip_health_check" != "1" ]]; then
    if [[ "$listen" =~ ^(.+):([0-9]+)$ ]]; then
        health_host="${BASH_REMATCH[1]}"
        health_port="${BASH_REMATCH[2]}"
        case "$health_host" in
            0.0.0.0|::|\[::\]) health_host="127.0.0.1" ;;
        esac
        health_url="http://${health_host}:${health_port}/health"
    fi
fi

wait_for_health() {
    local deadline=$((SECONDS + health_timeout_seconds))
    while (( SECONDS < deadline )); do
        if curl -fsS --max-time 2 "$health_url" >/dev/null 2>&1; then
            return 0
        fi
        sleep 0.25
    done
    return 1
}

if [[ "$skip_health_check" != "1" && -n "$health_url" ]]; then
    if ! command -v curl >/dev/null 2>&1; then
        printf 'Warnung: curl nicht gefunden; Healthcheck wird übersprungen.\n' >&2
    elif ! wait_for_health; then
        printf 'Fehler: Neue Version ist nach dem Neustart nicht gesund; vorherige Version wird wiederhergestellt.\n' >&2
        rollback_deployment
        exit 1
    fi
fi

rm -rf "$backup_dir"
backup_dir=""
printf 'Deployed Freeside %s to %s\n' "$version" "$target"
printf 'Deployed web assets to %s\n' "$web_target"
printf 'Installed LaunchAgent %s\n' "$launch_agent_path"
