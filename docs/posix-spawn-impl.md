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

### Phase 1 — `spawn` + `wait` only, no stdio piping

Goal: `subprocess.Popen('/bin/true').wait()` returns `0`,
`subprocess.run(['/bin/echo', 'hi']).returncode` is `0` (stdout goes
to the guest console, not back to the caller). Proves the round-trip,
the wire format, the lifecycle, the error mapping. ~300 lines of
new Rust + ~100 lines of shell on the guest side.

Only stdio kind supported in phase 1: `inherit` and `null`. `piped`
returns a `spawn-error.exec-failed` until phase 2.

### Phase 2 — stdio piping via auxiliary files

Each `spawn` with `piped` stdio gets a fresh `<seq>-{stdin,stdout,stderr}.dat`
file in the mailbox dir. The helper redirects the corresponding fd
to a pipe whose other end is `tee`'d into the file (write-side) or
read from the file (read-side). The host wraps each file in a
`wasi:io/streams` adapter — `InputStream` polls the file for new
bytes, `OutputStream` appends to it. Stream EOF is signalled by a
sentinel-rename (`<seq>-stdout.dat` → `<seq>-stdout.dat.closed`)
written by the helper when the child exits.

This is the part that gets complicated; we're emulating a kernel
pipe with virtiofs files + polling. Several tricky cases:
backpressure (host writes faster than guest reads), partial reads,
ordering (close vs final bytes). All deferable until Phase 1 is
solid.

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
| 1 | `docs/posix-spawn-impl.md` | this commit |
| 2 | `crates/v86-posix-wire/` — shared serde types | this commit |
| 3 | `crates/v86-posix-host/` — wasm component, host-side mailbox protocol skeleton (compiles + validates, doesn't work end-to-end yet) | this commit |
| 4 | `workspace/posix-helper.sh` — phase 1 shell-script helper | next session |
| 5 | `workspace/init` — launch the helper | next session |
| 6 | End-to-end Phase 1 smoke test from the python-wasm side: `subprocess.run(['/bin/true']).returncode == 0` | next session |
| 7 | Native i686-musl helper rewrite + bincode wire | follow-up |
| 8 | Phase 2 stdio piping | follow-up |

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
