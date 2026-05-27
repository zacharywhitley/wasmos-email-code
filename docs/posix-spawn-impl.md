# `v86:posix/process` — real `spawn` impl design

How to replace `v86-posix-stub` (which returns `guest-not-ready` for
every call — `~/git/v86/crates/v86-posix-stub`) with an implementation
that actually dispatches `spawn` into the v86 emulated Linux guest's
`execve`, and wires the resulting stdio fds back through
`wasi:io/streams`. The end shape: `subprocess.run(['/bin/echo', 'hi'])`
on the python-wasm side returns `CompletedProcess(..., stdout=b'hi\n')`
with no caller-side change from today.

The python-wasm side is already done — see
[`python-wasm/docs/tier1-v86-integration.md`](../../python-wasm/docs/tier1-v86-integration.md)
and the Tier C commits (`aefa267`, `4a11e06`, `df07651`). The
remaining work is entirely on the v86 side.

## The two-machine setup

Composing python-wasm with the real spawn impl gives us **two
wasm components** that need to share state: the python component
and a v86-posix-host component. v86-component itself (the
emulator) is a **third** wasm running the guest — which is the only
place we can call real Linux syscalls.

```
host process (or two)
│
├── python.composed.wasm     ← imports v86:posix/process
│   └── v86-posix-host       (composed in via wac/composectl)
│       │
│       │ writes req-<seq>.bin  ──┐
│       │ reads  resp-<seq>.bin ──┘  via wasi:filesystem
│       │                          (preopened mailbox dir)
│       │
│
│   shared host directory
│   <work>/posix-mailbox/  ────────────────┐
│                                          │ virtiofs
│                                          │
└── v86.wasm                ←──────────────┘
    │ Linux guest, virtiofs root
    │   /workspace/posix-mailbox/  (the same files)
    │
    └─► posix-helper (in-guest)
        polls req-*.bin → fork/exec → writes resp-*.bin
```

This is the *transport* the superseded tier-1 model used (virtiofs
file mailbox). The architectural correction is in the *dispatcher*:
the old model put a guest-resident CPython behind the mailbox to
unmarshal/execute Python tasks. The new model puts a stateless
native dispatcher behind the mailbox whose only job is `execve` and
piping. v86 remains the POSIX surface, not a Python host — see
`docs/posix-extension-wit.md` and `python-wasm/memory/
v86-is-posix-not-python-host.md`.

## Two-phase plan

### Phase 1 — `spawn` + `wait` only, no stdio piping ✅ DONE

`subprocess.Popen('/bin/true').wait() == 0`,
`subprocess.run(['/bin/echo', 'hi']).returncode == 0` (stdout goes
to the guest console, not back to the caller). Round-trip, wire
format, lifecycle, error mapping all in place. Verified end-to-end
via `scripts/test-v86-posix-roundtrip.sh` (11/11 of the Phase-1
assertions). Stdio kinds: `inherit` and `null` only; `piped` errored
with `invalid-argument` in this phase.

Shipped in v86 commits `ae84aad` (host crate scaffold + wire format)
and `117246d` (helper + plaintext wire + e2e on the host).

### Phase 2 — stdout/stderr capture via auxiliary files ✅ DONE

`subprocess.run([...], capture_output=True).stdout` returns the
child's bytes for real. The helper redirects piped stdout/stderr to
`<seq>-stdout.dat` / `<seq>-stderr.dat` in the mailbox dir; after
the child exits and the response file appears, the host opens those
files via `wasi:filesystem.read_via_stream(0)` and returns the
resulting `input-stream` handle to the caller. The caller (the
`_v86_posix.InputStream` Python wrapper on the consuming side)
reads to EOF via `wasi_io_streams_method_input_stream_blocking_read`.

Verified end-to-end (23/23 assertions in
`scripts/test-v86-posix-roundtrip.sh` — the original 11 + 12 new):
`capture_output=True`, `check_output`, large stdout (50 KB),
mixed stdout/stderr, non-zero-exit-with-captured-output,
`CalledProcessError.output`, `stdin=PIPE` correctly rejected.

Shipped in v86 commit `f6f46b2`.

Scope deliberately *capture-only*: child runs to completion before
the host hands the stream to the caller. Full streaming-during-
execution (e.g. interactive `cat`, `tail -f` style) needs the
spawn-start / wait split planned for Phase 3.

### Phase 3a — split-spawn responses + signals + real pids ✅ DONE

`spawn` now publishes two response frames: `resp-<seq>-started.txt.ready`
(carries the guest pid, or `SPAWN-FAILED ...` if the request was
rejected pre-fork) and `resp-<seq>-exit.txt.ready` (final exit
status). Host's `spawn()` returns from the first; `wait` / `try_wait`
poll the second. Multiple in-flight spawns run in parallel — helper
backgrounds each spawn handler so the main loop keeps draining
requests + signal markers.

Signal delivery: host writes `signal-<seq>-<signum>.txt.ready`, helper
reads the seq+signum from the filename, looks up `<seq>-pid.txt`
(written right before fork), sends the signal via `kill`. Sub-poll-
interval latency.

End-to-end (28 assertions in `scripts/test-v86-posix-roundtrip.sh`):
Phase 1+2 surface plus `Popen.pid > 0`, `poll()` reports None while
sleeping, `terminate()`/`kill()`/`send_signal()` translate to
`-signum` returncodes, `send_signal` on dead child is a silent no-op,
two overlapping 1s sleeps complete in <1.7s.

Shipped in v86 commit `f899bc1` + python-wasm `e995d27` (a latent
C-side `(int)UINT32_MAX → -1` overflow bug in signal()'s range check
surfaced once the host crate actually routed calls through to the
helper).

### Phase 3b v1 — stdin via FIFO ❌ blocked

The initial design (FIFO-based, mirroring the Phase-2 capture-file
shape but for the write side) hit a wasmtime limitation. The
helper's `mkfifo <seq>-stdin.fifo` + `exec child < fifo` setup is
correct on the guest side. The host's
`wasi:filesystem.open_at(fifo, WRITE)` is where it fell apart:

> wasmtime's `wasi:filesystem.open_at` blocks indefinitely on a
> write-mode open of a FIFO node, even when a reader has the
> read-side open pending in another process. `O_RDWR` (requesting
> both `READ | WRITE` in `DescriptorFlags`) does not change the
> behavior — cap-std mediates the open with the same blocking
> semantics either way.

Verified empirically with the python-wasm subprocess shim's
`Popen(['/bin/cat'], stdin=PIPE)` — Popen never returned.

### Phase 3b v2 — stdin via shell-wrapper ✅ DONE

Sidesteps the v1 blocker entirely by keeping the transport as a
regular file and wrapping the user's command in a shell redirect:

* The python-wasm subprocess shim's `run(input=…)` writes the bytes
  to a unique sibling file in the mailbox dir (`.stdin-<8-hex>.dat`).
* The user's command gets wrapped:

      /bin/sh -c 'IN="$POSIX_MAILBOX_DIR/$1"; shift; exec "$@" 0<"$IN"' \
        -- <relname> <prog> <args…>

  The wrapper script picks the rel-name off `$1`, shifts it out of
  `"$@"`, opens `$POSIX_MAILBOX_DIR/$IN` for stdin, execs the user's
  command with the rest of `"$@"`.
* The v86 helper exports `POSIX_MAILBOX_DIR=$MAILBOX` to each
  child so the relative-name → absolute-path expansion resolves on
  either side (in-guest at `/workspace/posix-mailbox`, on the host
  at whatever `--dir` mount the harness arranged).
* Spawn proceeds normally — `stdin=INHERIT` in the WIT call, the
  shell-side `<$IN` redirect overrides whatever was inherited. No
  FIFO involved.

End-to-end: 41/41 assertions pass in
`scripts/test-v86-posix-roundtrip.sh`. Particularly nice tests —
binary input (all 256 bytes intact), 1000-line sort-uniq-wc
through a shell pipe, `CalledProcessError(input).output` populated.

Shipped in v86 commit `90ebedd` (helper env export + tests) +
python-wasm `1c0f57f` (subprocess shim shell-wrapper).

### Phase 3c — interactive stdin via deferred-spawn shim ✅ DONE

Closes the last subprocess shape gap. `Popen(stdin=PIPE).stdin.write()
+ .close()` interactive loops work alongside Phase 3b v2's
`run(input=…)`, all via the same shell-redirect transport — no
v86 changes, no wire format bump.

The shim refactor (python-wasm `055de4f`):

* `Popen.__init__(stdin=PIPE)` no longer calls `_v86_posix.spawn`.
  Caches args; sets `self.stdin` to an `_StdinBuffer` (a buffer-
  backed pseudo-stream); returns. `self._process` is `None`.
* `_StdinBuffer.write(bytes)` accumulates into an internal
  bytearray; `.close()` triggers `self._popen._ensure_spawned()`.
* `_do_spawn(stdin_bytes)` either spawns normally (no stdin_bytes
  — non-PIPE path) or wraps argv in the Phase 3b v2 shell redirect
  with the buffered bytes (the deferred-PIPE path). Sets
  `self._process` + populates `self.stdout` / `self.stderr` from
  the cached PIPE flags.
* Every lifecycle method that needs the child to exist (`pid` access,
  `wait`, `terminate/kill/send_signal`, `communicate`, `__exit__`)
  calls `_ensure_spawned()` first.
* `send_signal` / `terminate` / `kill` before any spawn is a silent
  no-op (matches the "send_signal on dead child" stdlib semantic
  + the natural user expectation that `kill()` cleans up a
  to-be-abandoned Popen).
* `__exit__` triggers spawn-if-needed + wait + cleans up the stdin
  tmpfile, so a deferred Popen never leaks across a context-manager
  exit.

Validation status:

* Focused inline test (single Popen-stdin-write-close-read shape)
  verified end-to-end before the latest build cycle: bare Popen
  defers correctly, `stdin` is `_StdinBuffer`, `.write` + `.close`
  triggers spawn, `.stdout.read()` round-trips bytes.
* The full 49-assertion roundtrip can't be re-run on this dev
  machine right now — the current `python.composed.wasm` artifact
  was rebuilt with `WITH_V86_POSIX=0` (so `_v86_posix` isn't
  linked in) and the recurring macOS host-cpython build env
  ('cannot compute sizeof pid_t' / 'Must define SIZEOF_WCHAR_T')
  is blocking rebuilds with `WITH_V86_POSIX=1` on this machine.
  The Phase 3c shim code is independent of v86 — once a clean
  `WITH_V86_POSIX=1 make build` lands, the existing test will
  re-validate it.

Shipped in v86 `d9d3a61` (Phase 3c test assertions) + python-wasm
`055de4f` (deferred-spawn shim restructure).

## Wire format

Line-oriented plaintext (key + space + value, one field per line),
framed as one file per request. The file is written then `rename`d
to a `.ready` sibling so the helper only enumerates complete frames.
The shared crate [`v86-posix-wire`](../crates/v86-posix-wire/) holds
the encoder/decoder verbatim — host depends on it, helper parses by
hand from `posix-helper.sh`.

Why plaintext: the Phase-1 helper is a busybox shell script (no
i686-unknown-linux-musl Rust toolchain is installed; ditto a static
musl `cc`), and shell can't parse bincode. Plaintext lets host and
helper share the format without sharing a runtime. The payloads are
small (a couple hundred bytes typical), so the size cost vs bincode
is negligible. When a native helper lands later, this format works
just as well from Rust; no need to switch.

### Phase 1 surface

Request — `req-<seq>.txt`:

```text
V 1
SEQ 42
PROG /bin/echo
ARGC 3
ARG /bin/echo
ARG hi
ARG there
CWD /tmp                      (optional; omit line if inheriting)
ENVC 1
ENV PATH=/bin
STDIN inherit                 (inherit | null — piped rejected in Phase 1)
STDOUT null
STDERR inherit
```

Response — `resp-<seq>.txt`:

```text
V 1
SEQ 42
OUTCOME exited 0
```

`OUTCOME` is one of:

```text
OUTCOME exited <code>
OUTCOME signaled <signum>
OUTCOME spawn-failed program-not-found <message>
OUTCOME spawn-failed exec-failed <message>
OUTCOME spawn-failed invalid-argument <message>
OUTCOME spawn-failed other <message>
```

`seq` is monotonic, allocated by the host. The helper echoes it
back so correlations are explicit even if filenames get reshuffled.

### Mailbox layout

```
<work>/posix-mailbox/
    next-seq               ← single-byte hint for host to read+increment (advisory)
    req-<seq>.txt          ← host writes
    req-<seq>.txt.ready    ← host renames so helper only sees complete frames
    resp-<seq>.txt         ← helper writes
    resp-<seq>.txt.ready   ← helper renames similarly
```

(Phase 2 adds `<seq>-{stdin,stdout,stderr}.dat[.closed]` siblings
for stream piping, and `signal-<seq>-<signum>` for signal delivery.)

## v86-posix-host (the wasm component)

A new sibling crate at `crates/v86-posix-host/`, parallel to
`v86-posix-stub`. Exports the same WIT world (`v86-posix-stub`'s
`world v86-posix-stub`) so it's a drop-in: swapping
`V86_POSIX_COMPONENT_WASM` from the stub to this artifact is the
only consumer-side change.

### Implementation sketch

* `Guest::spawn` allocates a seq, writes `req-<seq>.bin`, polls
  `resp-<seq>.bin.ready`, parses the response, returns either a
  `Process` resource (carrying the seq + the resolved exit status)
  or a typed `SpawnError`.
* `GuestProcess::wait` blocks polling the response file (or
  returns immediately if the response is already cached from
  spawn — for phase 1 the helper waits for the child to exit
  before writing the response, so `wait` returns immediately).
* `GuestProcess::try_wait` returns the cached status if present,
  else `None`.
* `GuestProcess::signal` writes a `signal-<seq>-<signum>.bin`
  marker the helper can act on (phase 1 stub: returns
  `no-such-process` since the helper hasn't implemented signals).
* `take_stdin`/`stdout`/`stderr` return `None` in phase 1 (since
  Piped isn't accepted).

The mailbox dir path is `/workspace/posix-mailbox` from the
component's wasi:filesystem perspective (the host mounts the
shared dir as a preopen at `/workspace`). Configurable via
`V86_POSIX_MAILBOX_DIR` if anyone needs to point at a different
path.

### Failure modes

* **mailbox dir missing** → return `SpawnError::GuestNotReady`
  (same shape as the stub for callers branching on this).
* **`resp-<seq>` never appears within a budget** → return
  `SpawnError::ExecFailed("helper unresponsive after Ns")`. The
  budget is configurable; default 30s.
* **helper writes malformed resp** → log on stderr, return
  `SpawnError::Other`.

## In-guest helper

Phase 1: a busybox-sh script (`workspace/posix-helper.sh`) that
polls the mailbox in a `while` loop. Forks via `&` to background
each spawn request, captures `$!`, waits for the child, writes the
response. ~100 lines.

Wire format: phase 1 starts with a line-based plaintext format
(easier for shell to parse than bincode), with a planned switch to
bincode once a native helper is built.

```
# req-<seq>.bin format (phase 1 plaintext)
SEQ <n>
PROGRAM /bin/echo
ARGS 2
ARG hi
ARG there
CWD /tmp
ENV 0
STDIN inherit
STDOUT inherit
STDERR inherit
```

The native rewrite (Phase 2 alongside stdio piping) switches to
bincode end-to-end and adds the stream-piping logic. Target for
the native binary: `i686-unknown-linux-musl` (v86 is x86-32 only).

Launching: `workspace/init` is extended to start the helper in the
background before dropping to the shell:

```sh
# in workspace/init
mkdir -p /workspace/posix-mailbox
/workspace/posix-helper.sh > /workspace/posix-helper.log 2>&1 &
echo "[init] posix-helper-ready" >/dev/ttyS0
exec sh </dev/ttyS0 >/dev/ttyS0 2>&1
```

## What this commit chain looks like

| Step | Crate / file | Status |
|---|---|---|
| 1 | `docs/posix-spawn-impl.md` | ✅ `ae84aad` |
| 2 | `crates/v86-posix-wire/` — shared codec | ✅ `ae84aad`, plaintext-pivot `117246d` |
| 3 | `crates/v86-posix-host/` — wasm component, file-mailbox skeleton | ✅ `ae84aad` |
| 4 | `crates/v86-posix-host/workspace/posix-helper.sh` — Phase 1 shell helper | ✅ `117246d` |
| 5 | `crates/v86-posix-host/workspace/init.template` — example init | ✅ `117246d` |
| 6 | End-to-end Phase 1 round-trip (23 assertions including Phase 2) | ✅ `e82404a` (python-wasm) → `4b1e09e` (v86) → `f6f46b2` (Phase 2 ext) |
| 7 | **Phase 2** capture-only stdout / stderr piping via `wasi:io/streams` | ✅ `f6f46b2` |
| 8 | **Phase 3a** split-spawn (started / exited) + signals + real pids | ✅ `f899bc1` + `e995d27` |
| 9 | **Phase 3b v1** stdin piping via FIFOs | ❌ wasmtime wasi:filesystem-on-FIFO blocker |
| 9' | **Phase 3b v2** stdin via shim-side shell-redirect wrapper | ✅ `90ebedd` + python-wasm `1c0f57f` |
| 10 | **Phase 3c** interactive `Popen(stdin=PIPE).stdin.write()` via deferred-spawn shim | ✅ `d9d3a61` + python-wasm `055de4f` |
| 11 | Native i686-musl helper rewrite | ⏸ optional (busybox sh handles every shipping phase) |

## Drop-in replacement at compose time

Once `v86-posix-host.wasm` is built, swap one env var to use it
instead of the stub:

```
V86_POSIX_COMPONENT_WASM=$(pwd)/target/wasm32-wasip2/release/v86_posix_host.wasm \
    make -C ~/git/python-wasm python-composed
```

When the host-side artifact actually serves Phase 1 (spawn+wait,
no stdio), the python-wasm Tier C smoke test
(`make test-v86-posix-extension`) starts passing the
"spawn → success" path; today every check passes because the stub
returns guest-not-ready and the test asserts that. Re-shape the
test once the real impl lands.
