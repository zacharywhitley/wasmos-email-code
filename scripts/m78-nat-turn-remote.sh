#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 78 — remote TURN allocation verification over the public
# internet.
#
# M41-nat-turn-live closed the M39-nat-impl-phase2 followup by
# verifying LIVE TURN allocation against a LOCAL coturn on 127.0.0.1
# (loopback only — no packet ever left the machine). That confirmed
# the client, buildIceServers, RFC 8656 allocate/permission/relay
# machinery, and the ICE relay-only policy plumbing all agree end-to-
# end. It did NOT confirm the same works against a real remote TURN
# service — i.e. that the client can actually cross a real NAT and
# get a real WAN relay addr from a service that isn't sitting on
# lo0.
#
# This script closes that last gap. Provider-agnostic — operator
# provides M78_REMOTE_TURN_URL / M78_REMOTE_TURN_USER /
# M78_REMOTE_TURN_CRED for whichever service they've provisioned
# credentials for (Cloudflare Realtime, Twilio, Xirsys, self-hosted
# coturn on a VPS, etc). See docs/milestone-78-nat-turn-remote.md for
# the shortlist of providers and their signup URLs.
#
# What this script proves (when creds are provided and the remote
# service is reachable):
#
#   1. `buildIceServers(env)` under the remote-TURN env line produces
#      the shape the driver.js will pass to `new RTCPeerConnection`.
#      Same helper as M41's shape assertion; the only variable is that
#      the URL is remote rather than 127.0.0.1.
#   2. `turnutils_uclient` against the remote server with the operator
#      credentials receives at least one `Received relay addr:
#      <WAN-IP>:<PORT>` line. That line is the RFC 8656 §7.2
#      XOR-RELAYED-ADDRESS the TURN service allocated on its public
#      interface — the exact value a browser would see as its `relay`
#      local-candidate. Proves the service is up AND the credentials
#      are valid AND the network path from here to the service allows
#      the ALLOCATE handshake to complete.
#   3. `getIceTransportPolicy(env)` returns `'relay'` under
#      `M19_ICE_RELAY_ONLY=1` — same shape check as M41 case 1.
#
# What this script deliberately does NOT prove:
#
#   * Packet round-trip via the relay to an echo peer. A remote-TURN
#     round-trip needs a public UDP-reachable peer to echo back
#     through the relay port; provisioning that requires either a
#     second VPS or a public UDP echo service that isn't reliably
#     available in 2026. The ALLOCATE assertion is a strong enough
#     proof of remote-TURN reachability without it.
#   * That the same allocation works from a browser (as opposed to
#     turnutils_uclient). The M19 mesh demo covers the browser side
#     with the same credentials once the maintainer swaps the local
#     coturn URLs for the remote service's URLs.
#
# Preconditions:
#   * `node` on PATH (any recent version).
#   * `turnutils_uclient` from coturn on PATH (or Homebrew keg-only
#     path). No turnserver / turnutils_peer needed — the remote
#     service provides those.
#   * `M78_REMOTE_TURN_URL` / `M78_REMOTE_TURN_USER` /
#     `M78_REMOTE_TURN_CRED` in the environment. If any is missing
#     the script exits 0 with a "SKIP — no creds" line (CI-friendly:
#     the workflow at .github/workflows.disabled/nat-turn-remote.yml
#     only sets those from repo secrets, so a repo without secrets
#     downgrades to a no-op rather than a red run).
#
# Secrets hygiene:
#   * The plaintext credentials never appear in stdout or any log
#     file — they exist only in process env and in the argv passed to
#     turnutils_uclient (which is exec-only, not printed). All shape-
#     assertion output goes through the same redactor M41 uses.
#   * The observed relay IP is a real WAN address. It is REDACTED
#     (`<WAN-IP>:<PORT>`) in the on-screen summary; the raw uclient
#     log stays in the ephemeral $LOG_DIR (mktemp'd, not committed).
#     Never paste this script's raw log into a public doc without
#     re-running the redactor over it.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m78-nat-turn-remote-XXXXXX)}"
# Operator-provided credentials. Empty defaults trigger the SKIP path
# below; never seed with real credentials here because this script is
# committed to git.
: "${M78_REMOTE_TURN_URL:=}"
: "${M78_REMOTE_TURN_USER:=}"
: "${M78_REMOTE_TURN_CRED:=}"
# uclient tuning — small ALLOCATE burst is enough to prove the
# handshake; longer runs risk hitting per-account quotas on free-tier
# providers (Cloudflare Realtime free tier: 1000 concurrent relays,
# Metered free tier: 50 GB/month).
: "${M78_UCLIENT_N:=1}"
: "${M78_UCLIENT_L:=32}"
# Peer address the client asks the TURN server to relay TO. 8.8.8.8
# accepts UDP silently — the ALLOCATE assertion is unaffected by
# whether the peer echoes; we're proving the ALLOCATE succeeded, not
# a round-trip (see the "does NOT prove" section in the header).
: "${M78_UCLIENT_PEER:=8.8.8.8}"

echo "[m78-e2e] repo root: $REPO_ROOT"
echo "[m78-e2e] log dir:   $LOG_DIR"

ICE_MOD="./crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/ice-config.mjs"

# SKIP path when creds are missing. Exit 0 so CI passes cleanly on
# repos without the secrets provisioned.
if [ -z "$M78_REMOTE_TURN_URL" ] || [ -z "$M78_REMOTE_TURN_USER" ] || [ -z "$M78_REMOTE_TURN_CRED" ]; then
    echo "[m78-e2e] SKIP — no remote TURN credentials provided"
    echo "         set M78_REMOTE_TURN_URL / M78_REMOTE_TURN_USER / M78_REMOTE_TURN_CRED"
    echo "         see docs/milestone-78-nat-turn-remote.md for provider shortlist"
    exit 0
fi

# Resolve turnutils_uclient on PATH first, then the macOS Homebrew
# keg-only path. When neither probe finds it, downshift to shape-only.
find_bin() {
    local bin="$1"
    if command -v "$bin" >/dev/null 2>&1; then
        command -v "$bin"
        return 0
    fi
    if [ -x "/opt/homebrew/opt/coturn/bin/$bin" ]; then
        echo "/opt/homebrew/opt/coturn/bin/$bin"
        return 0
    fi
    if [ -x "/usr/local/opt/coturn/bin/$bin" ]; then
        echo "/usr/local/opt/coturn/bin/$bin"
        return 0
    fi
    return 1
}

UCLIENT="$(find_bin turnutils_uclient || true)"
LIVE_MODE=1
if [ -z "$UCLIENT" ]; then
    echo "[m78-e2e] turnutils_uclient not found on PATH — downshifting to shape-only"
    echo "[m78-e2e]   install with: brew install coturn   (macOS)"
    echo "[m78-e2e]                 apt install coturn    (Debian/Ubuntu)"
    LIVE_MODE=0
else
    echo "[m78-e2e] turnutils_uclient: $UCLIENT"
fi

UCLIENT_LOG="$LOG_DIR/uclient.log"

# ---- shape assertion helper (identical shape to M41's) ---------------
run_shape_case() {
    local name="$1"
    local env_line="$2"
    local pred="$3"
    local case_log="$LOG_DIR/case-${name}.log"

    # shellcheck disable=SC2086
    if ! env -i PATH="$PATH" HOME="$HOME" NODE_PATH="${NODE_PATH:-}" ${env_line} node --input-type=module -e "
import { buildIceServers, redactIceServers, stringifyRedacted, getIceTransportPolicy } from '$ICE_MOD';
const logs = [];
const iceServers = buildIceServers(process.env, (m) => logs.push(m));
const redacted = redactIceServers(iceServers);
const iceTransportPolicy = getIceTransportPolicy(process.env);
const ok = (() => { ${pred} })();
if (!ok) {
    console.error('CASE FAILED: $name');
    console.error('resolved (redacted):', JSON.stringify(redacted, null, 2));
    console.error('iceTransportPolicy:', iceTransportPolicy);
    console.error('logs:', logs.join(' | '));
    process.exit(1);
}
console.log('resolved (redacted):', stringifyRedacted(iceServers));
console.log('iceTransportPolicy:', iceTransportPolicy);
console.log('logs:', logs.join(' | '));
" > "$case_log" 2>&1; then
        echo "  FAIL $name"
        cat "$case_log"
        exit 1
    fi
    echo "  ok   $name"
    # Redact the URL host from the shape output — the URL is not a
    # secret but we don't want the provider host name leaking to
    # committed transcripts if someone pastes this run's output.
    sed -e "s|$M78_REMOTE_TURN_URL|<TURN-URL>|g" "$case_log" | sed 's/^/       /'
}

# ======================================================================
# Case 1 (shape) — remote-TURN relay-only env line yields the
# RTCPeerConnection config the driver will use in production against
# a real NAT-traversal-required peer.
# ======================================================================
echo "[m78-e2e] case 1: env → remote-TURN relay-only iceServers + iceTransportPolicy shape"
run_shape_case "shape-remote-relay-only" \
    "M19_TURN_URLS=$M78_REMOTE_TURN_URL M19_TURN_USERNAME=$M78_REMOTE_TURN_USER M19_TURN_CREDENTIAL=$M78_REMOTE_TURN_CRED M19_ICE_RELAY_ONLY=1" \
    "
    if (iceServers.length !== 2) return false;
    if (iceServers[0].urls[0] !== 'stun:stun.l.google.com:19302') return false;
    const turn = iceServers[1];
    if (!turn.urls || turn.urls.length !== 1) return false;
    if (turn.username !== process.env.M19_TURN_USERNAME) return false;
    if (turn.credential !== process.env.M19_TURN_CREDENTIAL) return false;
    if (iceTransportPolicy !== 'relay') return false;
    if (redacted[1].username !== '<TURN-USERNAME>') return false;
    if (redacted[1].credential !== '<TURN-CREDENTIAL>') return false;
    return true;
    "

# ======================================================================
# Case 2 (LIVE) — real ALLOCATE against the remote TURN service.
# Grep for `Received relay addr:` (RFC 8656 §7.2 XOR-RELAYED-ADDRESS)
# in the uclient log; that line is the proof this whole path works
# over the public internet.
# ======================================================================
if [ "$LIVE_MODE" = "1" ]; then
    echo "[m78-e2e] case 2: LIVE — real ALLOCATE against remote TURN service"

    # Parse the operator-supplied URL. Expected forms:
    #   turn:host:port           → -p PORT, no -T
    #   turns:host:port          → -p PORT, -S (TLS)
    #   turn:host:port?transport=udp / ?transport=tcp
    # uclient wants the host as a positional arg and the port via -p.
    # We split on the last ':' before any '?'. For real-world use the
    # operator's URL usually fits one of these; if not, override the
    # uclient invocation directly.
    url="$M78_REMOTE_TURN_URL"
    url_scheme="${url%%:*}"        # turn / turns
    url_rest="${url#*:}"           # host:port[?transport=...]
    url_rest="${url_rest%%\?*}"    # strip ?transport=... suffix
    turn_host="${url_rest%:*}"
    turn_port="${url_rest##*:}"
    if [ -z "$turn_host" ] || [ -z "$turn_port" ] || [ "$turn_host" = "$turn_port" ]; then
        echo "  FAIL live-remote-alloc: could not parse host/port from '$url'"
        echo "                          expected form 'turn:host:port' or 'turns:host:port'"
        exit 1
    fi

    tls_flag=""
    if [ "$url_scheme" = "turns" ]; then
        tls_flag="-S"
    fi

    # `-T` picks TCP transport to the TURN server (matches most
    # public providers' 443 endpoints, avoids the UDP-blocking
    # workplace-firewall scenario). Providers that only offer UDP
    # (Metered free tier: turn:openrelay.metered.ca:80 UDP) can
    # override via M78_UCLIENT_EXTRA.
    : "${M78_UCLIENT_TRANSPORT:=-T}"

    if ! "$UCLIENT" \
            -v \
            $tls_flag \
            $M78_UCLIENT_TRANSPORT \
            -u "$M78_REMOTE_TURN_USER" \
            -w "$M78_REMOTE_TURN_CRED" \
            -p "$turn_port" \
            -e "$M78_UCLIENT_PEER" \
            -n "$M78_UCLIENT_N" \
            -l "$M78_UCLIENT_L" \
            "$turn_host" > "$UCLIENT_LOG" 2>&1; then
        # Non-zero from uclient is common when there's no echo peer;
        # we only care if the ALLOCATE succeeded. Fall through to the
        # relay-count check.
        :
    fi

    RELAY_COUNT=$(grep -c "Received relay addr" "$UCLIENT_LOG" || true)
    if [ "$RELAY_COUNT" -lt 1 ]; then
        echo "  FAIL live-remote-alloc: no 'Received relay addr' line in uclient log"
        echo "                          service unreachable OR credentials rejected"
        # Redact the URL host + any leaked WAN IPs before tailing to
        # console (tail is stdout, not committed, but keep the hygiene).
        tail -40 "$UCLIENT_LOG" | \
            sed -e "s|$turn_host|<TURN-HOST>|g" \
                -e 's/[0-9]\{1,3\}\.[0-9]\{1,3\}\.[0-9]\{1,3\}\.[0-9]\{1,3\}/<IP>/g'
        exit 1
    fi

    # Redact the observed relay IP + port for the summary line — the
    # relay IP is a real WAN address belonging to the TURN service.
    # Pattern is generic v4-dotted-quad → <WAN-IP>; port digits after
    # the colon → <PORT>.
    RELAY_LINE=$(grep "Received relay addr" "$UCLIENT_LOG" | head -1 | \
        sed -E 's/[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}:[0-9]+/<WAN-IP>:<PORT>/g')

    echo "  ok   live-remote-alloc"
    echo "       relay-addr surfaces: $RELAY_COUNT (expected >= 1)"
    echo "       first relay-addr line (redacted): $RELAY_LINE"
else
    echo "[m78-e2e] case 2: LIVE — SKIPPED (turnutils_uclient not installed)"
fi

echo
if [ "$LIVE_MODE" = "1" ]; then
    echo "m78-nat-turn-remote: 2/2 cases pass (1 shape + 1 live remote ALLOCATE)"
else
    echo "m78-nat-turn-remote: 1/1 shape case passes (LIVE mode SKIPPED)"
fi
