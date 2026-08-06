#!/bin/sh
# entrypoint for the wasmos-daemon Cloudflare Containers image.
#
# Runs two processes:
#   1. wasmos-daemon serve   — the RPC daemon, listening on the Unix socket
#                              at $WASMOS_SOCKET.
#   2. socat TCP-LISTEN:...  — bridges CF's TCP port (defaultPort in the
#                              Worker) to the Unix socket. Every HTTP byte
#                              is passed through unmodified, so the CF
#                              Worker's `Authorization: Bearer <token>`
#                              header reaches the daemon intact (G3 auth
#                              passthrough).
#
# The socket is 0600 owned by uid 65532 (same uid this script runs as),
# so socat's UNIX-CONNECT works without additional perms.
#
# tini is PID 1 (see ENTRYPOINT in Dockerfile), so a SIGTERM from CF's
# lifecycle manager reaches this script; the trap propagates to both
# children.

set -eu

: "${WASMOS_SOCKET:?WASMOS_SOCKET must be set (see Dockerfile ENV)}"
: "${WASMOS_CF_TCP_PORT:=8080}"

# Start the daemon in the background. Its own supervisor (`serve` command)
# does the mkdir / chmod dance on the socket dir.
/usr/local/bin/wasmos-daemon serve &
DAEMON_PID=$!

# Wait for the socket to appear before starting socat. The daemon writes
# the socket during boot; polling avoids a race where socat starts,
# fails to connect, and exits before the daemon is ready.
#
# 30 * 0.2s = 6s ceiling. If the daemon can't come up in 6 seconds on a
# fresh CF instance, something is genuinely wrong and failing fast is
# better than a slow-loop.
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
# TCP-LISTEN binds on all interfaces (0.0.0.0) by default — CF's ingress
# proxy connects to the container over its private VM network, and CF's
# platform requires binding on 0.0.0.0 (not 127.0.0.1).
socat "TCP-LISTEN:${WASMOS_CF_TCP_PORT},fork,reuseaddr" \
      "UNIX-CONNECT:${WASMOS_SOCKET}" &
SOCAT_PID=$!

# Signal handling. tini normally handles this, but adding an explicit
# trap makes local `docker stop` (without --init) behave the same.
trap 'kill -TERM "$SOCAT_PID" "$DAEMON_PID" 2>/dev/null || true' TERM INT

# Wait for either process to exit; propagate its exit code so CF's
# lifecycle sees a real failure instead of an infinite hang.
wait -n "$DAEMON_PID" "$SOCAT_PID"
EXIT_CODE=$?

# Try to shut down the other process cleanly so audit log flush isn't
# aborted mid-write.
kill -TERM "$SOCAT_PID" "$DAEMON_PID" 2>/dev/null || true
wait "$SOCAT_PID" "$DAEMON_PID" 2>/dev/null || true

exit "$EXIT_CODE"
