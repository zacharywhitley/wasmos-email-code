#!/bin/busybox sh
# posix-helper — in-guest dispatcher for v86:posix/process spawn + signal
# requests.
#
# Polls /workspace/posix-mailbox/req-*.txt.ready and signal-*.txt.ready,
# parses each frame (see ~/git/v86/crates/v86-posix-wire/src/lib.rs for
# the wire format v2), forks + execs the requested program, writes the
# split-response frames (started + exit) back. Each spawn handler runs
# in a backgrounded subshell so multiple in-flight children are fine.
#
# Phase 3a supports: INHERIT / NULL stdio, PIPED stdout / PIPED stderr,
# real signal delivery via signal-<seq>-<signum>.txt.ready markers,
# real guest pids in the STARTED response.
#
# Phase 3a does NOT yet support: stdin=Piped (needs FIFO + lifetime
# management; tracked for Phase 3b).
#
# Phase 4 plans: native i686-musl helper rewrite. Wire is plaintext on
# purpose so the rewrite is independent of any callers.

set -u

MAILBOX="${POSIX_MAILBOX:-/workspace/posix-mailbox}"
LOG="${POSIX_HELPER_LOG:-/workspace/posix-helper.log}"
POLL_SLEEP="${POSIX_HELPER_POLL_INTERVAL:-0.05}"

mkdir -p "$MAILBOX"
echo "posix-helper: starting (v2 / Phase 3a); mailbox=$MAILBOX" >>"$LOG"

# ---------------------------------------------------------------------------
# Response writers — atomic temp → rename
# ---------------------------------------------------------------------------

# write_started <seq> "STARTED <pid>"   or   "SPAWN-FAILED <kind> <message>"
write_started() {
    SEQ="$1"; BODY="$2"
    TMP="$MAILBOX/resp-$SEQ-started.txt"
    READY="$MAILBOX/resp-$SEQ-started.txt.ready"
    {
        echo "V 2"
        echo "SEQ $SEQ"
        echo "$BODY"
    } > "$TMP"
    mv "$TMP" "$READY"
}

# write_exit <seq> "OUTCOME exited <code>"   or   "OUTCOME signaled <signum>"
write_exit() {
    SEQ="$1"; BODY="$2"
    TMP="$MAILBOX/resp-$SEQ-exit.txt"
    READY="$MAILBOX/resp-$SEQ-exit.txt.ready"
    {
        echo "V 2"
        echo "SEQ $SEQ"
        echo "$BODY"
    } > "$TMP"
    mv "$TMP" "$READY"
}

# ---------------------------------------------------------------------------
# Spawn handler — backgrounded subshell. Forks child, writes started
# response, waits for child, writes exit response.
# ---------------------------------------------------------------------------
handle_spawn() {
    REQ_READY="$1"
    SEQ=$(basename "$REQ_READY" | sed -e 's/^req-//' -e 's/\.txt\.ready$//')

    # ---- parse the request ----
    VERSION=""
    PROG=""
    CWD=""
    STDIN="inherit"
    STDOUT="inherit"
    STDERR="inherit"
    ARGS_FILE=$(mktemp 2>/dev/null || echo "$MAILBOX/.args.$$.$SEQ")
    ENV_FILE=$(mktemp 2>/dev/null || echo "$MAILBOX/.env.$$.$SEQ")
    : > "$ARGS_FILE"
    : > "$ENV_FILE"

    while IFS= read -r LINE; do
        [ -z "$LINE" ] && continue
        KEY="${LINE%% *}"
        VAL="${LINE#* }"
        [ "$KEY" = "$LINE" ] && VAL=""
        case "$KEY" in
            V)      VERSION="$VAL" ;;
            SEQ)    : ;;
            PROG)   PROG="$VAL" ;;
            ARGC)   : ;;
            ARG)    printf '%s\n' "$VAL" >> "$ARGS_FILE" ;;
            CWD)    CWD="$VAL" ;;
            ENVC)   : ;;
            ENV)    printf '%s\n' "$VAL" >> "$ENV_FILE" ;;
            STDIN)  STDIN="$VAL" ;;
            STDOUT) STDOUT="$VAL" ;;
            STDERR) STDERR="$VAL" ;;
            *)      : ;;
        esac
    done < "$REQ_READY"

    rm -f "$REQ_READY" "$MAILBOX/req-$SEQ.txt"

    # ---- validation; spawn-failure goes ONLY in the started response ----
    if [ "$VERSION" != "2" ]; then
        write_started "$SEQ" "SPAWN-FAILED invalid-argument wire version mismatch (got '$VERSION', helper supports 2)"
        rm -f "$ARGS_FILE" "$ENV_FILE"
        return
    fi
    if [ -z "$PROG" ]; then
        write_started "$SEQ" "SPAWN-FAILED invalid-argument PROG missing"
        rm -f "$ARGS_FILE" "$ENV_FILE"
        return
    fi
    # Phase 3b FIFO path is shipped scaffolding-only: wasmtime's
    # wasi:filesystem.open_at blocks on FIFO write-opens, so the host
    # can't actually attach as writer (verified end-to-end). Reject
    # stdin=piped until the redesign lands (likely pre-spawn input
    # via a regular file + a wire-format `stdin_bytes` field; see
    # docs/posix-spawn-impl.md Phase 3b notes).
    STDIN_FIFO=""
    if [ "$STDIN" = "piped" ]; then
        write_started "$SEQ" "SPAWN-FAILED invalid-argument stdin=PIPE WIP: wasi:filesystem-on-FIFO blocker, use INHERIT or NULL"
        rm -f "$ARGS_FILE" "$ENV_FILE"
        return
    fi

    # Pre-fork existence check: with split-spawn the helper has to commit
    # to STARTED <pid> before exec runs, so 'program-not-found' (exec-
    # failure) is no longer detectable from the exit code path. Do the
    # check explicitly: absolute paths via test -x, PATH-resolved names
    # via 'command -v' (POSIX). cd into CWD first so a relative PROG +
    # CWD shape resolves the way exec would.
    PROG_CHECK_DIR="${CWD:-$PWD}"
    if [ ! -e "$PROG" ]; then
        # Treat as PATH-resolvable or definitively missing
        if [ -z "$(cd "$PROG_CHECK_DIR" 2>/dev/null && command -v "$PROG" 2>/dev/null)" ]; then
            write_started "$SEQ" "SPAWN-FAILED program-not-found $PROG"
            rm -f "$ARGS_FILE" "$ENV_FILE"
            return
        fi
    elif [ ! -x "$PROG" ]; then
        write_started "$SEQ" "SPAWN-FAILED exec-failed $PROG: permission denied (not executable)"
        rm -f "$ARGS_FILE" "$ENV_FILE"
        return
    fi

    # ---- stdio redirections ----
    STDOUT_CAP="$MAILBOX/$SEQ-stdout.dat"
    STDERR_CAP="$MAILBOX/$SEQ-stderr.dat"
    [ "$STDOUT" = "piped" ] && : > "$STDOUT_CAP"
    [ "$STDERR" = "piped" ] && : > "$STDERR_CAP"

    redir_for() {
        case "$1" in
            null)    [ "$2" = "in" ] && echo "</dev/null" || echo ">/dev/null" ;;
            piped)
                if [ "$2" = "in" ]; then
                    echo "<$3"     # $3 = $STDIN_FIFO
                else
                    echo ">$3"     # $3 = capture file
                fi
                ;;
            inherit) echo "" ;;
            *)       echo "" ;;
        esac
    }
    REDIR_IN=$(redir_for "$STDIN"  in  "$STDIN_FIFO")
    REDIR_OUT=$(redir_for "$STDOUT" out "$STDOUT_CAP")
    REDIR_ERR=$(redir_for "$STDERR" err "$STDERR_CAP")
    case "$REDIR_ERR" in
        ">"*) REDIR_ERR="2${REDIR_ERR}" ;;
    esac

    # Build argv shell-quoted into a string we can eval. Single-quote
    # wrap each token + escape embedded single quotes.
    ARGV_QUOTED=""
    while IFS= read -r A; do
        Q=$(printf '%s\n' "$A" | sed "s/'/'\\\\''/g")
        ARGV_QUOTED="$ARGV_QUOTED '$Q'"
    done < "$ARGS_FILE"
    [ -z "$ARGV_QUOTED" ] && ARGV_QUOTED="'$(printf '%s' "$PROG" | sed "s/'/'\\\\''/g")'"

    # ---- env file as `KEY=VAL\n` pairs ----
    # Helper subshell exports each line before exec.

    # ---- Fork child in background within THIS function so we can wait $PID ----
    # The env apply + cwd happen in a sub-subshell so they don't leak; the
    # child is launched via `exec` inside that subshell so $! is the child's
    # actual pid (bash semantics: a backgrounded exec wraps it correctly).
    (
        # Phase 3b v2 hook: expose the mailbox dir to the child via env so
        # python-wasm's shell-redirect-wrapper for subprocess.run(input=…)
        # can reference a per-call <seq>-stdin.dat file by relative path
        # without needing to know the host-vs-guest absolute prefix.
        # See docs/posix-spawn-impl.md Phase 3b v2.
        export POSIX_MAILBOX_DIR="$MAILBOX"
        # Apply env vars from the request (these can override
        # POSIX_MAILBOX_DIR if the caller really wants to).
        while IFS= read -r KV; do
            [ -z "$KV" ] && continue
            export "$KV"
        done < "$ENV_FILE"
        if [ -n "$CWD" ]; then
            cd "$CWD" 2>/dev/null || {
                echo "posix-helper: cd failed: $CWD" >>"$LOG"
                exit 127
            }
        fi
        eval "exec $ARGV_QUOTED $REDIR_IN $REDIR_OUT $REDIR_ERR"
    ) &
    CHILD_PID=$!

    # Record pid for signal dispatch, then publish started.
    echo "$CHILD_PID" > "$MAILBOX/$SEQ-pid.txt"
    write_started "$SEQ" "STARTED $CHILD_PID"

    # Wait for the child, decode rc → exit response.
    wait "$CHILD_PID"
    RC=$?
    rm -f "$ARGS_FILE" "$ENV_FILE" "$MAILBOX/$SEQ-pid.txt"
    # Phase 3b cleanup: remove the stdin fifo. Host's open of the write
    # side will have already returned by now if the caller used it; if
    # the caller never opened it, the child's read-side open is still
    # blocked. That's the caller's bug — the helper's main loop is
    # protected because the wait + cleanup run inside this handler's
    # backgrounded subshell, not the main poll loop.
    [ -n "$STDIN_FIFO" ] && rm -f "$STDIN_FIFO"

    if [ "$RC" -gt 128 ] && [ "$RC" -lt 255 ]; then
        SIGNUM=$((RC - 128))
        write_exit "$SEQ" "OUTCOME signaled $SIGNUM"
    else
        write_exit "$SEQ" "OUTCOME exited $RC"
    fi
}

# ---------------------------------------------------------------------------
# Signal handler — synchronous, runs in the main loop.
# ---------------------------------------------------------------------------
handle_signal() {
    SIG_READY="$1"
    BASE=$(basename "$SIG_READY")           # signal-<seq>-<signum>.txt.ready
    STEM="${BASE%.txt.ready}"               # signal-<seq>-<signum>
    STEM="${STEM#signal-}"                  # <seq>-<signum>
    SEQ="${STEM%-*}"
    SIGNUM="${STEM##*-}"

    PID=""
    [ -f "$MAILBOX/$SEQ-pid.txt" ] && PID=$(cat "$MAILBOX/$SEQ-pid.txt" 2>/dev/null)

    if [ -n "$PID" ]; then
        # busybox / bash: kill -<n> <pid> — silent failure if PID is gone.
        kill "-$SIGNUM" "$PID" 2>/dev/null \
            && echo "posix-helper: sent signal $SIGNUM to seq=$SEQ pid=$PID" >>"$LOG" \
            || echo "posix-helper: kill -$SIGNUM $PID failed (already exited?) seq=$SEQ" >>"$LOG"
    else
        echo "posix-helper: signal seq=$SEQ but no pid file" >>"$LOG"
    fi

    rm -f "$SIG_READY" "$MAILBOX/signal-$SEQ-$SIGNUM.txt"
}

# ---------------------------------------------------------------------------
# Main loop — dispatch both spawn requests + signal markers.
# ---------------------------------------------------------------------------
while true; do
    for REQ in "$MAILBOX"/req-*.txt.ready; do
        [ -e "$REQ" ] || continue
        handle_spawn "$REQ" 2>>"$LOG" &
    done
    for SIG in "$MAILBOX"/signal-*.txt.ready; do
        [ -e "$SIG" ] || continue
        handle_signal "$SIG" 2>>"$LOG"
    done
    sleep "$POLL_SLEEP" 2>/dev/null || sleep 1
done
