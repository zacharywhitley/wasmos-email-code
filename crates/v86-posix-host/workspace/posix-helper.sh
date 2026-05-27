#!/bin/busybox sh
# posix-helper — in-guest dispatcher for v86:posix/process spawn requests.
#
# Polls /workspace/posix-mailbox/req-*.txt.ready, parses each plaintext
# frame (see ~/git/v86/crates/v86-posix-wire/src/lib.rs for the wire format),
# forks + execs the requested program, writes the exit status back as
# resp-<seq>.txt.ready.
#
# Phase 1: INHERIT and NULL stdio only. PIPE is rejected with
# `spawn-failed invalid-argument "stdin=PIPE not supported until Phase 2"`.
#
# Phase 2 native rewrite is tracked in
# ~/git/v86/docs/posix-spawn-impl.md and will:
#   * switch the wire to bincode (lose the shell-script-friendliness),
#   * stream stdio bytes through auxiliary virtiofs files,
#   * support signal delivery.
#
# Run as: workspace/init backgrounds this before dropping to the shell.

set -u

MAILBOX="${POSIX_MAILBOX:-/workspace/posix-mailbox}"
LOG="${POSIX_HELPER_LOG:-/workspace/posix-helper.log}"
POLL_INTERVAL_MS="${POSIX_HELPER_POLL_MS:-50}"

# busybox-sh has no sub-second sleep; use the closest fraction available.
case "$POLL_INTERVAL_MS" in
    *)
        # 0.05s — busybox sleep accepts decimals on most builds.
        POLL_SLEEP="0.05"
        ;;
esac

mkdir -p "$MAILBOX"
echo "posix-helper: starting; mailbox=$MAILBOX" >>"$LOG"

# ---------------------------------------------------------------------------
# Per-request handler. Reads the .ready file, dispatches, writes response.
# Sub-shelled so a failure on one request doesn't poison the loop.
# ---------------------------------------------------------------------------
handle_request() {
    REQ_READY="$1"
    SEQ=$(basename "$REQ_READY" | sed -e 's/^req-//' -e 's/\.txt\.ready$//')
    RESP_TMP="$MAILBOX/resp-$SEQ.txt"
    RESP_READY="$MAILBOX/resp-$SEQ.txt.ready"

    # ---- parse the request ----
    VERSION=""
    PROG=""
    CWD=""
    STDIN="inherit"
    STDOUT="inherit"
    STDERR="inherit"
    # Args and env collected as positional lists; we shell-evaluate them
    # later via "$@" pivot using set --.
    ARGS_FILE=$(mktemp 2>/dev/null || echo "$MAILBOX/.args.$$")
    ENV_FILE=$(mktemp 2>/dev/null || echo "$MAILBOX/.env.$$")
    : > "$ARGS_FILE"
    : > "$ENV_FILE"

    while IFS= read -r LINE; do
        [ -z "$LINE" ] && continue
        KEY="${LINE%% *}"
        VAL="${LINE#* }"
        # Empty value case: KEY-only line means VAL == LINE; clear it.
        [ "$KEY" = "$LINE" ] && VAL=""
        case "$KEY" in
            V)      VERSION="$VAL" ;;
            SEQ)    : ;;   # already captured from filename
            PROG)   PROG="$VAL" ;;
            ARGC)   : ;;
            ARG)    printf '%s\n' "$VAL" >> "$ARGS_FILE" ;;
            CWD)    CWD="$VAL" ;;
            ENVC)   : ;;
            ENV)    printf '%s\n' "$VAL" >> "$ENV_FILE" ;;
            STDIN)  STDIN="$VAL" ;;
            STDOUT) STDOUT="$VAL" ;;
            STDERR) STDERR="$VAL" ;;
            *)      : ;;  # ignore unknown keys for forward-compat
        esac
    done < "$REQ_READY"

    # ---- request cleanup happens regardless of success ----
    rm -f "$REQ_READY" "$MAILBOX/req-$SEQ.txt"

    # ---- wire-version check ----
    if [ "$VERSION" != "1" ]; then
        write_response "$SEQ" "$RESP_TMP" "$RESP_READY" \
            "spawn-failed invalid-argument" \
            "wire version mismatch (got '$VERSION', helper supports 1)"
        rm -f "$ARGS_FILE" "$ENV_FILE"
        return
    fi
    if [ -z "$PROG" ]; then
        write_response "$SEQ" "$RESP_TMP" "$RESP_READY" \
            "spawn-failed invalid-argument" "PROG missing"
        rm -f "$ARGS_FILE" "$ENV_FILE"
        return
    fi
    # Phase 2: stdout/stderr=piped redirect to capture files; stdin=piped
    # is rejected until Phase 3 (needs spawn-start/wait split).
    if [ "$STDIN" = "piped" ]; then
        write_response "$SEQ" "$RESP_TMP" "$RESP_READY" \
            "spawn-failed invalid-argument" \
            "stdin=PIPE not supported until Phase 3; use INHERIT or NULL"
        rm -f "$ARGS_FILE" "$ENV_FILE"
        return
    fi

    # ---- map stdio specs to redirections ----
    # null:    >/dev/null (out) or </dev/null (in)
    # inherit: no redirection
    # piped (Phase 2, out only): >$MAILBOX/<seq>-{stdout,stderr}.dat
    STDOUT_CAP="$MAILBOX/$SEQ-stdout.dat"
    STDERR_CAP="$MAILBOX/$SEQ-stderr.dat"
    # Pre-create capture files so the helper-side open completes even if
    # the child exits before writing anything; the host wants to read
    # them unconditionally when StdioSpec::Piped was set.
    [ "$STDOUT" = "piped" ] && : > "$STDOUT_CAP"
    [ "$STDERR" = "piped" ] && : > "$STDERR_CAP"

    redir_for() {
        # $1 = spec, $2 = "in"|"out"|"err", $3 = path-for-piped (out/err only)
        case "$1" in
            null)    [ "$2" = "in" ] && echo "</dev/null" || echo ">/dev/null" ;;
            piped)
                [ "$2" = "in" ] && echo ""  || echo ">$3"   # in-piped already rejected
                ;;
            inherit) echo "" ;;
            *)       echo "" ;;
        esac
    }
    REDIR_IN=$(redir_for "$STDIN"  in)
    REDIR_OUT=$(redir_for "$STDOUT" out "$STDOUT_CAP")
    REDIR_ERR=$(redir_for "$STDERR" err "$STDERR_CAP")
    # Map err redirection to fd 2 — redir_for emits the body only.
    case "$REDIR_ERR" in
        ">"*) REDIR_ERR="2${REDIR_ERR}" ;;
    esac

    # ---- spawn (subshell + exec; wait + capture status) ----
    # Build argv positional list from ARGS_FILE; pipe through awk-free read.
    # The eval is unavoidable here — we need to interpolate the redir
    # operators which can't be done with `"$@"` alone. PROG and args are
    # controlled by the host crate which produced this file, not by the
    # untrusted child program, so the eval is over already-host-vetted text.
    (
        # Apply env vars
        while IFS= read -r KV; do
            [ -z "$KV" ] && continue
            export "$KV"
        done < "$ENV_FILE"
        # cwd
        if [ -n "$CWD" ]; then
            cd "$CWD" 2>/dev/null || {
                echo "posix-helper: cd failed: $CWD" >>"$LOG"
                exit 127
            }
        fi
        # Build argv from ARGS_FILE
        set --
        while IFS= read -r A; do
            set -- "$@" "$A"
        done < "$ARGS_FILE"
        # If no ARGs were given, argv[0] = PROG
        [ "$#" -eq 0 ] && set -- "$PROG"
        # exec with the redirs (eval interpolates >/dev/null etc.)
        eval "exec \"\$@\" $REDIR_IN $REDIR_OUT $REDIR_ERR"
    )
    CHILD_RC=$?

    rm -f "$ARGS_FILE" "$ENV_FILE"

    # busybox sh, like bash, reports signal kills as rc = 128 + signum.
    # Decode that back into a Signaled response.
    if [ "$CHILD_RC" -gt 128 ] && [ "$CHILD_RC" -lt 255 ]; then
        SIGNUM=$((CHILD_RC - 128))
        write_response "$SEQ" "$RESP_TMP" "$RESP_READY" \
            "signaled" "$SIGNUM"
        return
    fi
    if [ "$CHILD_RC" -eq 127 ]; then
        write_response "$SEQ" "$RESP_TMP" "$RESP_READY" \
            "spawn-failed program-not-found" "$PROG"
        return
    fi
    # Normal exit
    write_response "$SEQ" "$RESP_TMP" "$RESP_READY" "exited" "$CHILD_RC"
}

# write_response <seq> <tmp_path> <ready_path> <outcome-prefix> <outcome-tail>
# OUTCOME line:
#   exited <code>
#   signaled <signum>
#   spawn-failed <kind> <message>
write_response() {
    SEQ="$1"; TMP="$2"; READY="$3"; PREFIX="$4"; TAIL="$5"
    {
        echo "V 1"
        echo "SEQ $SEQ"
        echo "OUTCOME $PREFIX $TAIL"
    } > "$TMP"
    mv "$TMP" "$READY"
}

# ---------------------------------------------------------------------------
# Main loop. busybox sh has no glob-failed-to-match behavior that's
# idiomatic across builds; the `for f in ...` with a presence check is
# the portable shape.
# ---------------------------------------------------------------------------
while true; do
    for REQ in "$MAILBOX"/req-*.txt.ready; do
        [ -e "$REQ" ] || continue
        handle_request "$REQ" 2>>"$LOG"
    done
    sleep "$POLL_SLEEP" 2>/dev/null || sleep 1
done
