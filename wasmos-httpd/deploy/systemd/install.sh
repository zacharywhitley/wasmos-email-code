#!/usr/bin/env bash
#
# Install the wasmos-httpd systemd unit + companion files.
#
# Idempotent — safe to re-run after edits. Copies the unit, the
# env-file example, and creates the `wasmos` service account if it
# doesn't exist. Does NOT enable or start the unit — that's the
# operator's decision (the printed "next steps" walk it through).
#
# Requires root: writes to /etc/systemd/system/ and /etc/wasmos/.

set -euo pipefail

# -------------------------------------------------------------------
# Locate this script's directory (so paths resolve regardless of $PWD)
# -------------------------------------------------------------------
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

UNIT_SRC="${SCRIPT_DIR}/wasmos-httpd.service"
ENV_SRC="${SCRIPT_DIR}/wasmos-httpd.env"

UNIT_DST="/etc/systemd/system/wasmos-httpd.service"
ENV_DIR="/etc/wasmos"
ENV_DST="${ENV_DIR}/wasmos-httpd.env"

SERVICE_USER="wasmos"
SERVICE_GROUP="wasmos"
SERVICE_HOME="/var/lib/wasmos"

# -------------------------------------------------------------------
# Preflight
# -------------------------------------------------------------------
if [[ $EUID -ne 0 ]]; then
    echo "install.sh: must run as root (writes to /etc/systemd/system/)." >&2
    echo "  sudo $0" >&2
    exit 1
fi

if ! command -v systemctl >/dev/null 2>&1; then
    echo "install.sh: systemctl not found. This host does not appear to run systemd." >&2
    exit 1
fi

for src in "${UNIT_SRC}" "${ENV_SRC}"; do
    if [[ ! -f "${src}" ]]; then
        echo "install.sh: missing source file: ${src}" >&2
        exit 1
    fi
done

# -------------------------------------------------------------------
# Service account
# -------------------------------------------------------------------
if ! getent group "${SERVICE_GROUP}" >/dev/null; then
    echo "==> Creating group ${SERVICE_GROUP}"
    groupadd --system "${SERVICE_GROUP}"
else
    echo "==> Group ${SERVICE_GROUP} already exists"
fi

if ! id -u "${SERVICE_USER}" >/dev/null 2>&1; then
    echo "==> Creating user ${SERVICE_USER}"
    useradd --system \
            --gid "${SERVICE_GROUP}" \
            --home-dir "${SERVICE_HOME}" \
            --shell /usr/sbin/nologin \
            "${SERVICE_USER}"
else
    echo "==> User ${SERVICE_USER} already exists"
fi

# StateDirectory= in the unit creates /var/lib/wasmos on first start,
# but pre-creating it lets the operator drop app.wasm before the very
# first `systemctl start`.
if [[ ! -d "${SERVICE_HOME}" ]]; then
    echo "==> Creating ${SERVICE_HOME}"
    install -d -m 0750 -o "${SERVICE_USER}" -g "${SERVICE_GROUP}" "${SERVICE_HOME}"
else
    echo "==> ${SERVICE_HOME} already exists"
fi

# -------------------------------------------------------------------
# EnvironmentFile
# -------------------------------------------------------------------
install -d -m 0755 "${ENV_DIR}"

if [[ ! -f "${ENV_DST}" ]]; then
    echo "==> Installing example env file to ${ENV_DST}"
    install -m 0640 -o root -g "${SERVICE_GROUP}" "${ENV_SRC}" "${ENV_DST}"
else
    echo "==> ${ENV_DST} exists; leaving your edits alone"
    echo "    (compare against ${ENV_SRC} for new keys)"
fi

# -------------------------------------------------------------------
# Unit file
# -------------------------------------------------------------------
if [[ -f "${UNIT_DST}" ]] && cmp -s "${UNIT_SRC}" "${UNIT_DST}"; then
    echo "==> ${UNIT_DST} already up to date"
    UNIT_CHANGED=0
else
    echo "==> Installing unit to ${UNIT_DST}"
    install -m 0644 -o root -g root "${UNIT_SRC}" "${UNIT_DST}"
    UNIT_CHANGED=1
fi

# -------------------------------------------------------------------
# Reload systemd if anything changed
# -------------------------------------------------------------------
if [[ ${UNIT_CHANGED} -eq 1 ]]; then
    echo "==> systemctl daemon-reload"
    systemctl daemon-reload
fi

# -------------------------------------------------------------------
# Next steps
# -------------------------------------------------------------------
cat <<EOF

Done.

Next steps:

  1. Put the .wasm you want to serve at:
         ${SERVICE_HOME}/app.wasm
     (owned by ${SERVICE_USER}:${SERVICE_GROUP}, mode 0640 is plenty.)

  2. Verify the unit parses:
         systemd-analyze verify ${UNIT_DST}

  3. Enable + start:
         systemctl enable --now wasmos-httpd

  4. Watch it:
         systemctl status wasmos-httpd
         journalctl -u wasmos-httpd -f

  5. Tweak env (RUST_LOG, WASMOS_*):
         \$EDITOR ${ENV_DST}
         systemctl restart wasmos-httpd

EOF
