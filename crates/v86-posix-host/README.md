# `v86-posix-host`

Host-side wasm component that exports `v86:posix/process@0.1.0` for
real — backed by a file mailbox in `/workspace/posix-mailbox/` that an
in-guest helper drains via `fork` + `execve`.

Drop-in replacement for `v86-posix-stub`: same WIT export world,
different content digest. Once an in-guest helper is in place, swap
the python-wasm compose plug:

    V86_POSIX_COMPONENT_WASM=$(pwd)/target/wasm32-wasip2/release/v86_posix_host.wasm \
        make -C ~/git/python-wasm python-composed

and `subprocess.run([...])` starts hitting the helper instead of
returning `guest-not-ready`.

## Build

    cargo build --release --target wasm32-wasip2 -p v86-posix-host

Output: `target/wasm32-wasip2/release/v86_posix_host.wasm` (~220 KB).
Validates as a wasi-p2 component; exports `v86:posix/process@0.1.0`
verbatim from [`../../wit/posix.wit`](../../wit/posix.wit).

## Status: Phase 1 + 2 + 3a + 3b shipped

* **Phase 1** — `spawn` + `wait`, INHERIT / NULL stdio.
* **Phase 2** — `stdout` / `stderr` = PIPE returns real `wasi:io/streams`
  handles. `subprocess.run([...], capture_output=True).stdout` returns
  the child's bytes verbatim.
* **Phase 3a** — split-spawn responses (started + exited), real guest
  pids, signal delivery via marker files, multiple in-flight spawns
  run in parallel. `Popen.pid` / `terminate()` / `kill()` /
  `send_signal()` actually do something now.
* **Phase 3b** — `subprocess.run([...], input=b'…', capture_output=True)`
  works via a shell-redirect wrapper on the shim side (sidesteps the
  wasmtime wasi:filesystem-on-FIFO blocker the v1 design hit; see
  `docs/posix-spawn-impl.md`). 41/41 roundtrip assertions including
  binary input round-trip + non-trivial shell pipelines.
* **Phase 3c** — interactive `Popen(stdin=PIPE).stdin.write()` loops
  ⏸ (still rejected with `OSError(EINVAL)`; needs deferred-spawn
  shim restructure or a wasi:fs FIFO fix upstream).

Both ends of the protocol exist:

* **Host** — this crate. Builds clean for `wasm32-wasip2`, validates,
  exports `v86:posix/process@0.1.0`.
* **In-guest helper** — [`workspace/posix-helper.sh`](workspace/posix-helper.sh).
  Busybox sh poll loop. Reads `req-<seq>.txt.ready`, parses the
  plaintext wire (see [`../v86-posix-wire/src/lib.rs`](../v86-posix-wire/src/lib.rs)),
  forks + execs, writes `resp-<seq>.txt.ready`. ~150 lines.
* **Example `workspace/init`** — [`workspace/init.template`](workspace/init.template).
  Mounts pseudo-fs, launches `posix-helper.sh` in the background,
  prints `[init] posix-helper-ready pid=N` (suitable for v86 snapshot
  triggers), then drops to a busybox shell. Copy-and-customise.

### To use it end-to-end

```sh
# 1. Build the host crate.
cargo build --release --target wasm32-wasip2 -p v86-posix-host

# 2. Stage a workspace that includes the helper.
mkdir -p /tmp/v86-spawn-test/workspace
cp ~/git/v86/crates/v86-posix-host/workspace/init.template \
   /tmp/v86-spawn-test/workspace/init
cp ~/git/v86/crates/v86-posix-host/workspace/posix-helper.sh \
   /tmp/v86-spawn-test/workspace/
chmod +x /tmp/v86-spawn-test/workspace/init \
         /tmp/v86-spawn-test/workspace/posix-helper.sh

# 3. Boot v86 with that workspace mounted; the helper starts
#    automatically, listening on /workspace/posix-mailbox/.
#    (See ~/git/v86/scripts/capture-shell-ready.sh for the V86_*
#    env vars to use.)

# 4. From the python-wasm side, point V86_POSIX_COMPONENT_WASM at the
#    built host artifact and compose:
V86_POSIX_COMPONENT_WASM=~/git/v86/target/wasm32-wasip2/release/v86_posix_host.wasm \
    make -C ~/git/python-wasm python-composed

# 5. Run the composed python.wasm with the same mailbox dir mounted
#    in. subprocess.run(['/bin/true']).returncode is now 0.
```

### What's still pending

* **Interactive stdin write loops** — Phase 3c.
  `subprocess.Popen(['/bin/cat'], stdin=PIPE)` followed by
  `.stdin.write()` / `.stdin.close()` / `.stdout.read()`
  incrementally. Phase 3b v2's shell-wrapper trick covers
  `run(input=)` / `communicate(input=)` (input known upfront)
  but not the interactive case. Two paths forward — either a
  wasmtime wasi:filesystem fix that unblocks FIFO write-opens
  (the real root cause), or a python-wasm shim restructure that
  defers spawn until `stdin.close()` and passes the buffered
  bytes through the same Phase 3b v2 wrapper. The latter is a
  single shim-side change with no v86 surface; tracked.
* **Native helper** — Phase 1 + 2 + 3a + 3b use busybox sh
  because no i686-unknown-linux-musl Rust toolchain is installed.
  The wire format is plaintext on purpose so a native rewrite is
  independent of any callers. Would be useful for tighter timing
  + non-blocking I/O groundwork, but not strictly required.

### Stub-compat error mapping

Until the helper is actually running, `spawn` returns:

| Condition | `SpawnError` variant |
|---|---|
| `/workspace/posix-mailbox/` doesn't exist | `GuestNotReady` (same as v86-posix-stub) |
| Mailbox dir present but no response within `V86_POSIX_HELPER_TIMEOUT_MS` | `ExecFailed("in-guest posix-helper unresponsive — …")` |
| Helper writes malformed `resp-<seq>.txt` | `ExecFailed("helper returned malformed response: …")` |

## Wire format

See [`../v86-posix-wire/src/lib.rs`](../v86-posix-wire/src/lib.rs) for
the canonical `SpawnRequest` / `SpawnResponse` types and the bincode
encoding. Files:

    <mailbox>/
        next-seq                    ← monotonic counter hint
        req-<seq>.bin               ← host writes
        req-<seq>.bin.ready         ← rename target signalling completeness
        resp-<seq>.bin              ← helper writes
        resp-<seq>.bin.ready        ← rename target ditto

## Configuration

| Env var | Default | Meaning |
|---|---|---|
| `V86_POSIX_MAILBOX_DIR` | `/workspace/posix-mailbox` | Where to write requests + poll responses |
| `V86_POSIX_HELPER_TIMEOUT_MS` | `30000` | Per-spawn deadline for the response file to appear |

## Replacing this with `v86-component` exports later

If/when `v86-component` proper grows the same `v86:posix/process`
export (no separate dispatcher, no virtiofs mailbox — same wasm runs
both the emulator and the spawn surface), this crate becomes
unnecessary and the python-wasm compose plug points at v86-component
instead. The WIT is unchanged either way.
