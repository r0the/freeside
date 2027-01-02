#!/usr/bin/env bash
# Install a Freeside release binary and its LaunchAgent.
# Called by release.sh as: deploy.sh BINARY VERSION
# Defaults to ~/Library/Application Support/Freeside; FREESIDE_DEPLOY_DIR overrides it.

set -euo pipefail

if [[ $# -ne 2 ]]; then
    printf 'Usage: %s BINARY VERSION\n' "$0" >&2
    exit 2
fi

binary="$1"
version="$2"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
deploy_dir="${FREESIDE_DEPLOY_DIR:-${HOME}/Library/Application Support/Freeside}"
launch_agent_path="${FREESIDE_LAUNCH_AGENT_PATH:-${HOME}/Library/LaunchAgents/dev.freeside.plist}"
launch_agent_dir="$(dirname "$launch_agent_path")"
launch_agent_template="${FREESIDE_LAUNCH_AGENT_TEMPLATE:-${ROOT_DIR}/launchagents/dev.freeside.plist}"
log_dir="${FREESIDE_LOG_DIR:-${HOME}/Library/Logs/Freeside}"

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
if [[ ! -f "${web_source}/index.html" || ! -f "${web_source}/app.js" || ! -d "${web_source}/assets" ]]; then
    printf 'Fehler: gebaute Web-Assets fehlen in %s (zuerst "cd web && npm run build" ausführen).\n' "$web_source" >&2
    exit 1
fi

mkdir -p "$deploy_dir" "$log_dir" "$launch_agent_dir"
target="${deploy_dir}/freeside"
web_target="${deploy_dir}/web"
binary_temporary="${target}.new.$$"
agent_temporary="${launch_agent_path}.new.$$"
web_temporary="${web_target}.new.$$"
web_backup="${web_target}.old.$$"
trap 'rm -rf "$web_temporary"; rm -f "$binary_temporary" "$agent_temporary"' EXIT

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
python3 - "$launch_agent_template" "$agent_temporary" <<'PY'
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

install -m 0755 "$binary" "$binary_temporary"
install -d "$web_temporary/assets"
install -m 0644 "${web_source}/index.html" "${web_temporary}/index.html"
install -m 0644 "${web_source}/app.js" "${web_temporary}/app.js"
cp -R "${web_source}/assets/." "${web_temporary}/assets/"
mv -f "$binary_temporary" "$target"
mv -f "$agent_temporary" "$launch_agent_path"
if [[ -e "$web_target" ]]; then
    mv "$web_target" "$web_backup"
    mv "$web_temporary" "$web_target"
    rm -rf "$web_backup"
else
    mv "$web_temporary" "$web_target"
fi
trap - EXIT

printf 'Deployed Freeside %s to %s\n' "$version" "$target"
printf 'Deployed web assets to %s\n' "$web_target"
printf 'Installed LaunchAgent %s\n' "$launch_agent_path"
