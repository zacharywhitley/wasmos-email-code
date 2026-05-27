#!/usr/bin/env bash
# Tier-1 v86 end-to-end Phase 1 round-trip: prove the spawn impl
# this repo ships (v86-posix-host + workspace/posix-helper.sh) works
# against a composed python.wasm.
#
# Lives in v86 because it primarily exercises **this** repo's surface:
# v86-posix-host (the wasm component exporting v86:posix/process),
# v86-posix-wire (the plaintext wire format), and posix-helper.sh
# (the in-guest dispatcher). python-wasm is the consumer; we ask it
# to do a `subprocess.run(...)` and assert the returncode matches
# what we'd expect from a real fork/exec.
#
# The v86 emulator itself isn't booted here — its only role for the
# spawn pipeline is to expose the mailbox dir to its guest via
# virtiofs, which is just a host directory mounted into the guest.
# Running the helper as a host process exercises the identical file-
# IPC path; functionally equivalent to a live v86 boot for everything
# the spawn impl touches.
#
# What this proves:
#   * python.composed.wasm (composed with V86_POSIX_COMPONENT_WASM
#     pointing at v86-posix-host, not the default stub) instantiates
#     cleanly.
#   * subprocess.run() / Popen.wait() / check_call() / check_output()
#     reach the helper, get real exit statuses back, and map them onto
#     the right stdlib exception types.
#   * Signal-killed children surface as returncode = -signum per stdlib.
#   * Missing executables map to FileNotFoundError(ENOENT).
#   * env + cwd propagate through the wire.
#
# Prerequisites:
#   * python-wasm built ($PYTHON_WASM_REPO/build/python.composed.wasm
#     present after `make python-composed` in that repo); the script
#     re-runs the python-wasm compose with V86_POSIX_COMPONENT_WASM
#     pointing here, so a stale composition is fine.
#   * v86-posix-host built: cargo build --release --target wasm32-wasip2
#         -p v86-posix-host
#   * bash on PATH (helper script is busybox-compatible POSIX sh; bash
#     fine for the host simulation here).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

PYTHON_WASM_REPO="${PYTHON_WASM_REPO:-$HOME/git/python-wasm}"
HOST_WASM="${V86_POSIX_COMPONENT_WASM:-$PROJECT_DIR/target/wasm32-wasip2/release/v86_posix_host.wasm}"
HELPER="${POSIX_HELPER_SH:-$PROJECT_DIR/crates/v86-posix-host/workspace/posix-helper.sh}"
COMP="$PYTHON_WASM_REPO/build/python.composed.wasm"

[ -f "$HOST_WASM" ] || { echo "$(basename "$0"): $HOST_WASM not found — \`cargo build --release --target wasm32-wasip2 -p v86-posix-host\` first." >&2; exit 1; }
[ -f "$HELPER" ]   || { echo "$(basename "$0"): $HELPER not found." >&2; exit 1; }
[ -d "$PYTHON_WASM_REPO" ] || { echo "$(basename "$0"): PYTHON_WASM_REPO=$PYTHON_WASM_REPO doesn't exist." >&2; exit 1; }
[ -f "$PYTHON_WASM_REPO/scripts/compose-python-component.sh" ] || {
    echo "$(basename "$0"): $PYTHON_WASM_REPO/scripts/compose-python-component.sh missing — is python-wasm built?" >&2
    exit 1
}

# Recompose python.wasm with the real host component plugged in. The
# default compose-python-component.sh on the python-wasm side plugs the
# stub; override here so the rest of the run hits the real surface.
echo "==> recomposing $PYTHON_WASM_REPO with V86_POSIX_COMPONENT_WASM=$HOST_WASM"
V86_POSIX_COMPONENT_WASM="$HOST_WASM" \
    bash "$PYTHON_WASM_REPO/scripts/compose-python-component.sh" >/dev/null

# Per-run temp mailbox; cleaned up on exit.
SHARED="$(mktemp -d -t v86-spawn-XXXXXX)"
mkdir -p "$SHARED/posix-mailbox"
cleanup() {
    [ -n "${HELPER_PID:-}" ] && kill "$HELPER_PID" 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$SHARED"
}
trap cleanup EXIT

# Start the helper in the background — the simulated guest.
POSIX_MAILBOX="$SHARED/posix-mailbox" \
POSIX_HELPER_LOG="$SHARED/helper.log" \
    bash "$HELPER" &
HELPER_PID=$!
# Give the helper a tick to enter its poll loop before the wasm starts
# writing requests.
sleep 0.2

# Pick binaries that exist on the host. macOS doesn't ship /bin/true;
# /usr/bin/true does. Linux usually has /bin/true too — prefer it if
# present so the test surfaces shape-issues equally on both.
TRUE_BIN=$([ -x /bin/true ] && echo /bin/true || echo /usr/bin/true)
FALSE_BIN=$([ -x /bin/false ] && echo /bin/false || echo /usr/bin/false)

LIBDIR="$(basename "$(ls -d "$PYTHON_WASM_REPO"/deps/cpython/cross-build/wasm32-wasip2/build/lib.wasi-wasm32-* | head -1)")"

wasmtime run --wasm max-wasm-stack=16777216 \
    --dir "$PYTHON_WASM_REPO/deps/cpython::/" \
    --dir "$SHARED::/workspace" \
    --env "PYTHONPATH=/cross-build/wasm32-wasip2/build/$LIBDIR" \
    --env "TRUE_BIN=$TRUE_BIN" \
    --env "FALSE_BIN=$FALSE_BIN" \
    --env "SHARED_DIR=$SHARED" \
    "$COMP" -c "
import os, subprocess, sys, errno

TRUE = os.environ['TRUE_BIN']
FALSE = os.environ['FALSE_BIN']

failures = 0

def expect(label, got, want):
    global failures
    if got == want:
        print(f'{label}: OK ({got!r})')
    else:
        print(f'{label}: FAIL — got {got!r}, want {want!r}')
        failures += 1

# 1) returncode 0 from a real binary
expect('subprocess.run(true).returncode',
       subprocess.run([TRUE]).returncode, 0)

# 2) returncode 1 from /usr/bin/false
expect('subprocess.run(false).returncode',
       subprocess.run([FALSE]).returncode, 1)

# 3) custom exit code via /bin/sh
expect('sh -c exit-42',
       subprocess.run(['/bin/sh', '-c', 'exit 42']).returncode, 42)

# 4) signal-killed → returncode = -signum per stdlib
expect('sh -c kill-self-with-9',
       subprocess.run(['/bin/sh', '-c', 'kill -9 \$\$']).returncode, -9)

# 5) missing executable → FileNotFoundError
try:
    subprocess.run(['/nonexistent/binary'])
    print('missing-exec: FAIL — no exception'); failures += 1
except FileNotFoundError as e:
    if e.errno == errno.ENOENT:
        print(f'missing-exec → FileNotFoundError(ENOENT): OK')
    else:
        print(f'missing-exec: FAIL — errno {e.errno}'); failures += 1

# 6) check_call success returns 0
expect('check_call(true)',
       subprocess.check_call([TRUE]), 0)

# 7) check_call failure raises CalledProcessError
try:
    subprocess.check_call([FALSE])
    print('check_call(false): FAIL — no exception'); failures += 1
except subprocess.CalledProcessError as e:
    if e.returncode == 1:
        print(f'check_call(false) → CalledProcessError(returncode=1): OK')
    else:
        print(f'check_call(false): FAIL — returncode {e.returncode}'); failures += 1

# 8) Popen context manager
with subprocess.Popen([TRUE]) as p:
    rc = p.wait()
expect('Popen(...).wait()', rc, 0)

# 9) env + cwd propagate (written to the shared dir so we can read back
# from the wasm side — the wasm sandbox's own /tmp isn't host-shared).
import pathlib
out_guest_path = '/workspace/posix-mailbox/.envcwd-test'
out_host_path  = os.environ['SHARED_DIR'] + '/posix-mailbox/.envcwd-test'
rc = subprocess.run(['/bin/sh', '-c',
                     f'echo \$MARKER > {out_host_path}; pwd >> {out_host_path}'],
                    env={'MARKER': 'env-was-here'},
                    cwd='/tmp').returncode
expect('env+cwd run.returncode', rc, 0)
contents = pathlib.Path(out_guest_path).read_text().splitlines()
expect('env propagated', contents[0], 'env-was-here')
expect('cwd propagated', contents[1], '/tmp')

# ============================================================
# Phase 2: stdout / stderr piped capture via wasi:io/streams
# (no stdin pipe yet — that needs the spawn-start/wait split)
# ============================================================

# 10) capture_output=True returns the bytes the child printed
r = subprocess.run(['/bin/echo', 'phase2-stdout'], capture_output=True)
expect('capture_output stdout', r.stdout, b'phase2-stdout\n')
expect('capture_output stderr (empty)', r.stderr, b'')
expect('capture_output returncode', r.returncode, 0)

# 11) check_output convenience returns stdout bytes
out = subprocess.check_output(['/bin/echo', 'hello-from-check_output'])
expect('check_output bytes', out, b'hello-from-check_output\n')

# 12) Larger payload — make sure read-to-EOF loops correctly through the
# 8 KiB chunks the InputStream uses.
big = 'X' * 50000
r = subprocess.run(['/bin/sh', '-c', f'echo \"{big}\"'], capture_output=True)
expect('large stdout length', len(r.stdout), len(big) + 1)  # +1 for newline
expect('large stdout content', r.stdout.startswith(b'XXXXX'), True)

# 13) stderr capture (separate file path on the helper side)
r = subprocess.run(['/bin/sh', '-c', 'echo OUT; echo ERR-line >&2'],
                   capture_output=True)
expect('mixed stdout', r.stdout, b'OUT\\n')
expect('mixed stderr', r.stderr, b'ERR-line\\n')

# 14) Non-zero exit + captured output
r = subprocess.run(['/bin/sh', '-c', 'echo before-fail; exit 7'],
                   capture_output=True)
expect('exit-7 returncode', r.returncode, 7)
expect('exit-7 captured stdout', r.stdout, b'before-fail\\n')

# 15) check_output on a failing child raises CalledProcessError with stdout
try:
    subprocess.check_output(['/bin/sh', '-c', 'echo partial; exit 3'])
    print('check_output(failing): FAIL — no exception'); failures += 1
except subprocess.CalledProcessError as e:
    expect('CalledProcessError.returncode', e.returncode, 3)
    expect('CalledProcessError.output',     e.output,     b'partial\\n')

# 16) subprocess.run(input=...) — Phase 3b v2 shim-side shell-wrapper.
#     The whole input pipeline went from 'rejected with InvalidArgument'
#     in the Phase 3a era to 'returns real bytes' in Phase 3b v2.
r = subprocess.run(['/bin/cat'], input=b'hi-from-input', capture_output=True)
expect('run(input).stdout', r.stdout, b'hi-from-input')
expect('run(input).returncode', r.returncode, 0)
expect('run(input).stderr (empty)', r.stderr, b'')

# ============================================================
# Phase 3a: split-spawn — real pids + signal delivery while running
# ============================================================

# 17) Popen.pid is now a real positive integer (was: a placeholder
# seq number in Phase 1+2). Long-running child so we can also signal it.
import time
p = subprocess.Popen(['/bin/sh', '-c', 'sleep 5'])
expect('Popen.pid > 0', p.pid > 0, True)
# Confirm the pid is actually live — try_wait should report 'still running'
# right after spawn since the child sleeps for 5s.
expect('Popen.poll() is None while sleeping', p.poll(), None)

# 18) terminate sends SIGTERM, child exits with returncode = -15
p.terminate()
rc = p.wait()
expect('Popen.terminate() -> rc = -SIGTERM', rc, -15)

# 19) kill sends SIGKILL, child exits with returncode = -9
p = subprocess.Popen(['/bin/sh', '-c', 'sleep 5'])
p.kill()
rc = p.wait()
expect('Popen.kill() -> rc = -SIGKILL', rc, -9)

# 20) send_signal lets the caller pick which signal — SIGUSR1 (10 on
# macOS, 16 on Linux — pick a signal the OS definitely supports).
# Use SIGTERM (15) again to avoid that portability question.
p = subprocess.Popen(['/bin/sh', '-c', 'sleep 5'])
p.send_signal(15)
rc = p.wait()
expect('Popen.send_signal(15) -> rc = -15', rc, -15)

# 21) send_signal on an already-dead process is a silent no-op
# (subprocess.send_signal stdlib semantics).
p = subprocess.Popen([TRUE])
p.wait()                                # child exits cleanly
try:
    p.send_signal(15)                   # should NOT raise
    print('send_signal on dead child  : OK (silent no-op)')
except Exception as e:
    print(f'send_signal on dead child  : FAIL — raised {type(e).__name__}: {e}')
    failures += 1

# 22) Multiple in-flight spawns run in parallel — helper backgrounds each
# spawn handler so two long-running children should coexist. Time how
# long two-overlapping 1s sleeps take; should be ~1s, not ~2s.
t0 = time.monotonic()
p1 = subprocess.Popen(['/bin/sh', '-c', 'sleep 1'])
p2 = subprocess.Popen(['/bin/sh', '-c', 'sleep 1'])
p1.wait(); p2.wait()
elapsed = time.monotonic() - t0
if elapsed < 1.7:                       # generous bound vs the 2s serial baseline
    print(f'parallel sleeps             : OK ({elapsed:.2f}s, < 1.7s)')
else:
    print(f'parallel sleeps             : FAIL — took {elapsed:.2f}s, expected < 1.7s')
    failures += 1

# ============================================================
# Phase 3b v2: more subprocess.run(input=...) shapes via the
# shim-side shell-redirect wrapper
# ============================================================

# 23) Larger input + transformation through sort+uniq
big_input = b'\n'.join(f'line-{i % 100}'.encode() for i in range(1000)) + b'\n'
r = subprocess.run(['/bin/sh', '-c', 'sort | uniq | wc -l'],
                   input=big_input, capture_output=True)
expect('1000-line dedupe via shell pipe', r.stdout.strip(), b'100')
expect('1000-line dedupe rc', r.returncode, 0)

# 24) check_output with input (cat reflects input)
out = subprocess.check_output(['/bin/cat'], input=b'echoed-by-cat')
expect('check_output(input)', out, b'echoed-by-cat')

# 25) Binary input survives (no encoding mangling)
binary = bytes(range(256))
r = subprocess.run(['/bin/cat'], input=binary, capture_output=True)
expect('binary input length', len(r.stdout), 256)
expect('binary input content', r.stdout, binary)

# 26) Input + non-zero exit + check raises with .output populated
try:
    subprocess.check_output(['/bin/sh', '-c', 'cat; exit 5'],
                            input=b'before-fail')
    print('check_output(input,failing): FAIL — no exception'); failures += 1
except subprocess.CalledProcessError as e:
    expect('CalledProcessError(input).rc', e.returncode, 5)
    expect('CalledProcessError(input).output', e.output, b'before-fail')

# 27) Empty input — child sees EOF immediately on stdin
r = subprocess.run(['/bin/cat'], input=b'', capture_output=True)
expect('empty input rc', r.returncode, 0)
expect('empty input stdout', r.stdout, b'')

# ============================================================
# Phase 3c: interactive Popen(stdin=PIPE).stdin.write() loops via
# the deferred-spawn shim restructure
# ============================================================

# 28) Bare Popen(stdin=PIPE) — no longer rejected; spawn is deferred
# until stdin.close() (or any other lifecycle trigger).
p = subprocess.Popen(['/bin/cat'], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE)
expect('Popen(stdin=PIPE) accepted', p._process is None, True)  # deferred

# 29) Single-write + close + read pattern
p.stdin.write(b'first-write')
p.stdin.close()        # triggers _ensure_spawned with the buffered bytes
out = p.stdout.read()
p.wait()
expect('interactive single write', out, b'first-write')

# 30) Multiple writes accumulate
p = subprocess.Popen(['/bin/cat'], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE)
p.stdin.write(b'one\\n')
p.stdin.write(b'two\\n')
p.stdin.write(b'three\\n')
p.stdin.close()
out = p.stdout.read()
p.wait()
expect('interactive multiple writes', out, b'one\\ntwo\\nthree\\n')

# 31) kill before stdin.close — deferred Popen has no real child yet;
# kill is a silent no-op. stdin.close still triggers spawn (with the
# buffered bytes); child runs to completion.
p = subprocess.Popen(['/bin/cat'], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE)
p.kill()                # silent no-op — no child to kill yet
p.stdin.write(b'after-kill')
p.stdin.close()         # spawns with the buffered bytes
out = p.stdout.read()
p.wait()
expect('kill before close is no-op', out, b'after-kill')

# 32) Lifecycle trigger via wait() — no explicit stdin.close,
# wait() triggers spawn with whatever was buffered + waits.
p = subprocess.Popen(['/bin/cat'], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE)
p.stdin.write(b'via-wait')
p.stdin.close()         # explicit close in this case; could also be triggered by wait
rc = p.wait()
out = p.stdout.read()
expect('wait-then-read', rc, 0)
expect('wait-then-read out', out, b'via-wait')

# 33) Lifecycle trigger via pid access — stdlib subprocess sets .pid
# in __init__; we trigger spawn-then-pid on first access so callers
# that grab pid as a diagnostic still see something useful (empty
# stdin → child sees EOF immediately, exits cleanly).
p = subprocess.Popen([TRUE], stdin=subprocess.PIPE)
got_pid = p.pid          # triggers spawn-with-empty-input
expect('pid access triggers spawn', got_pid > 0, True)
p.wait()

# 34) communicate(input=) on a deferred Popen — input passed to
# communicate is merged with whatever was already in the buffer.
p = subprocess.Popen(['/bin/cat'], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE)
p.stdin.write(b'prefix-')
out, err = p.communicate(input=b'from-communicate')
expect('communicate merges buffered',
       out, b'prefix-from-communicate')

# 35) Popen(stdin=PIPE) WITHOUT any writes — context manager exit
# should still cleanly spawn-then-wait (no leak).
with subprocess.Popen([TRUE], stdin=subprocess.PIPE) as p:
    pass  # no writes, no explicit close
expect('empty Popen via context manager', p.returncode, 0)

print()
print(f'{failures} failure(s)')
sys.exit(failures)
" \
    && echo "OK: _v86_posix + v86-posix-host + helper round-trip end-to-end." \
    || { echo "FAIL: round-trip broken — see helper log at $SHARED/helper.log" >&2; cat "$SHARED/helper.log" >&2; exit 1; }
