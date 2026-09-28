#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 78 — Cloudflare Realtime specialization of the generic
# m78-nat-turn-remote.sh runner.
#
# Cloudflare Realtime TURN keys mint SHORT-LIVED (ttl-seconds)
# username/credential pairs via a REST endpoint keyed by the persistent
# TURN key id + token. Storing long-lived TURN credentials in repo
# secrets would defeat their per-session-token design; storing the
# durable KEY id + KEY token and minting per-run is the intended
# pattern (docs.cloudflare.com/realtime/turn/).
#
# This wrapper:
#   1. Reads $CF_TURN_KEY_ID + $CF_TURN_KEY_TOKEN from the env.
#   2. Calls POST rtc.live.cloudflare.com/v1/turn/keys/<ID>/credentials/generate
#      with a 600-second TTL — comfortably longer than the M78 script's
#      real runtime (~15s including shape assertions) but short enough
#      that a leaked mint response expires within the hour.
#   3. Selects the `turn:turn.cloudflare.com:3478?transport=tcp` URL
#      from Cloudflare's returned iceServers list. TCP-over-3478
#      chosen over UDP/3478 (some CI runners' egress blocks UDP) and
#      over turns:5349 (TLS handshake adds ~200 ms without changing
#      the ALLOCATE proof this script is after).
#   4. Exports M78_REMOTE_TURN_URL / M78_REMOTE_TURN_USER /
#      M78_REMOTE_TURN_CRED and hands off to m78-nat-turn-remote.sh.
#
# Preconditions:
#   * `curl` on PATH (POSIX standard on macOS + Debian).
#   * `python3` on PATH — used to parse the mint JSON. Was chosen over
#     `jq` for zero-dep parity with the M70 probe (also py3-based).
#   * $CF_TURN_KEY_ID + $CF_TURN_KEY_TOKEN in env. Values come from a
#     one-time Cloudflare dashboard flow — see
#     docs/milestone-78-nat-turn-remote.md §"Cloudflare Realtime
#     setup" for the exact steps.
#
# Secrets hygiene:
#   * The mint response contains a short-lived username + credential
#     valid for TTL seconds; those are exported into the environment
#     of the child m78-nat-turn-remote.sh process and never written
#     to any file. The mint response itself is discarded on script
#     exit — no `tee` to a log path, no on-disk cache.
#   * $CF_TURN_KEY_TOKEN is a persistent bearer that DOES let anyone
#     mint new TURN credentials; treat it with the same care as an
#     API token. Do NOT echo, tee, or otherwise surface it.
#
# Local one-off run:
#     export CF_TURN_KEY_ID=<from dashboard>
#     export CF_TURN_KEY_TOKEN=<from dashboard>
#     scripts/m78-cloudflare-mint-and-verify.sh
#
# CI: called by .github/workflows.disabled/nat-turn-remote.yml with
# both env vars sourced from repo secrets of the same name.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

: "${CF_TURN_KEY_ID:=}"
: "${CF_TURN_KEY_TOKEN:=}"
: "${CF_TURN_TTL:=600}"

if [ -z "$CF_TURN_KEY_ID" ] || [ -z "$CF_TURN_KEY_TOKEN" ]; then
    echo "[m78-cf] SKIP — CF_TURN_KEY_ID and/or CF_TURN_KEY_TOKEN not set"
    echo "         see docs/milestone-78-nat-turn-remote.md §Cloudflare Realtime setup"
    exit 0
fi

for tool in curl python3; do
    command -v "$tool" >/dev/null 2>&1 || { echo "[m78-cf] MISSING: $tool" >&2; exit 2; }
done

echo "[m78-cf] mint short-lived TURN credentials via rtc.live.cloudflare.com"

# Mint. `curl -sSf` — silent + errors-to-stderr + fail-on-http-error.
MINT_RESPONSE=$(curl -sSf \
    -X POST "https://rtc.live.cloudflare.com/v1/turn/keys/${CF_TURN_KEY_ID}/credentials/generate" \
    -H "Authorization: Bearer ${CF_TURN_KEY_TOKEN}" \
    -H "Content-Type: application/json" \
    --data "{\"ttl\":${CF_TURN_TTL}}")

# Extract fields. Fail loudly if the shape is not what we expect —
# Cloudflare's schema is stable but any drift here is worth surfacing
# before the M78 script runs against half-populated env vars.
if ! CF_TURN_USER=$(printf '%s' "$MINT_RESPONSE" | python3 -c \
        'import json,sys; print(json.load(sys.stdin)["iceServers"]["username"])'); then
    echo "[m78-cf] FAIL: could not extract iceServers.username from mint response" >&2
    exit 1
fi
if ! CF_TURN_CRED=$(printf '%s' "$MINT_RESPONSE" | python3 -c \
        'import json,sys; print(json.load(sys.stdin)["iceServers"]["credential"])'); then
    echo "[m78-cf] FAIL: could not extract iceServers.credential from mint response" >&2
    exit 1
fi

# Prefer TCP/3478 — see header comment for rationale. Fall back to
# UDP/3478 then TLS/5349 if the primary is missing from the returned
# URL list (should never happen for standard Cloudflare TURN keys but
# defends against future URL-list changes).
CF_TURN_URL=$(printf '%s' "$MINT_RESPONSE" | python3 -c '
import json, sys
urls = json.load(sys.stdin)["iceServers"]["urls"]
prefs = [
    "turn:turn.cloudflare.com:3478?transport=tcp",
    "turn:turn.cloudflare.com:3478?transport=udp",
    "turns:turn.cloudflare.com:5349?transport=tcp",
]
for u in prefs:
    if u in urls:
        print(u); sys.exit(0)
for u in urls:
    if u.startswith(("turn:", "turns:")):
        print(u); sys.exit(0)
sys.exit(1)
')

if [ -z "$CF_TURN_URL" ]; then
    echo "[m78-cf] FAIL: no TURN URL in mint response iceServers.urls" >&2
    exit 1
fi

echo "[m78-cf] mint OK — url=turn:<redacted>:3478?transport=tcp ttl=${CF_TURN_TTL}s"

# Hand off to the generic runner. `env -i` would drop PATH/HOME which
# the child script needs; instead we let the current env pass through
# and just add the three overrides.
export M78_REMOTE_TURN_URL="$CF_TURN_URL"
export M78_REMOTE_TURN_USER="$CF_TURN_USER"
export M78_REMOTE_TURN_CRED="$CF_TURN_CRED"

# Scrub the raw mint response from process memory — best effort; the
# creds live on in the exported env, which is intentional.
unset MINT_RESPONSE

exec "${REPO_ROOT}/scripts/m78-nat-turn-remote.sh"
