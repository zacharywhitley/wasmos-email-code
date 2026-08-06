#!/bin/sh
# entrypoint for the wasmos-daemon Fly.io Machines image.
#
# Runs two processes under tini (PID 1):
#   1. wasmos-daemon serve      — the RPC daemon, listening on the Unix
#                                 socket at $WASMOS_SOCKET.
#   2. socat TCP-LISTEN:...     — bridges Fly's internal_port (TCP) to
#                                 the Unix socket. Raw bytes proxied
#                                 unchanged, so `Authorization: Bearer
#                                 <token>` reaches the daemon intact
#                                 (G3 auth passthrough).
#
# The socket is 0600 owned by uid 65532 (same uid this script runs as),
# so socat's UNIX-CONNECT works without additional perms.
#
# Signal handling: tini forwards SIGTERM from Fly's Firecracker rc.stop
# to this script; the trap propagates to both children so a `fly deploy`
# rolling-update doesn't leak socat or corrupt the audit chain mid-write.
#
# NB: this is functionally the same script as
# deploy/container/cloudflare/entrypoint.sh — the "TCP-wrap a UDS
# daemon" problem is identical across cloud targets. If a third target
# lands, factor to a shared helper.

set -eu

: "${WASMOS_SOCKET:?WASMOS_SOCKET must be set (see Dockerfile ENV)}"
: "${WASMOS_TCP_PORT:=${WASMOS_FLY_TCP_PORT:-8080}}"

# Start the daemon in the background. Its own supervisor does the
# mkdir / chmod dance on the socket dir.
/usr/local/bin/wasmos-daemon serve &
DAEMON_PID=$!

# Wait for the socket to appear before starting socat. Polling avoids a
# race where socat starts, fails to connect, and exits before the
# daemon is ready. 30 * 0.2s = 6s ceiling; failing fast beats a slow
# loop if the daemon genuinely can't come up.
for _ in $(seq 1 30); do
    if [ -S "$WASMOS_SOCKET" ]; then
        break
    fi
    sleep 0.2
done

if [ ! -S "$WASMOS_SOCKET" ]; then
    echo "entrypoint: daemon socket $WASMOS_SOCKET did not appear within 6s" >&2
    kill "$DAEMON_PID" 2>/dev/null || true
    exit 1
fi

# fork,reuseaddr: socat spawns a child per accepted TCP connection so
#                 concurrent RPC calls don't serialize.
# 0.0.0.0 bind: Fly's ingress proxy connects over the private VM
#                 network; the daemon must bind on all interfaces,
#                 not just 127.0.0.1.
socat "TCP-LISTEN:${WASMOS_TCP_PORT},fork,reuseaddr" \
      "UNIX-CONNECT:${WASMOS_SOCKET}" &
SOCAT_PID=$!

# Belt-and-suspenders trap in addition to tini — makes local
# `docker stop` (without --init) behave the same as `fly deploy`
# rolling-update.
trap 'kill -TERM "$SOCAT_PID" "$DAEMON_PID" 2>/dev/null || true' TERM INT

wait -n "$DAEMON_PID" "$SOCAT_PID"
EXIT_CODE=$?

# Clean shutdown of the other process so audit log flush isn't aborted.
kill -TERM "$SOCAT_PID" "$DAEMON_PID" 2>/dev/null || true
wait "$SOCAT_PID" "$DAEMON_PID" 2>/dev/null || true

exit "$EXIT_CODE"
