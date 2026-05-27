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

## Status: Phase 1 scaffolding only

This crate **compiles + validates** but doesn't yet drive a working
end-to-end spawn. Pending pieces (per
[`../../docs/posix-spawn-impl.md`](../../docs/posix-spawn-impl.md)):

1. **In-guest helper** — `workspace/posix-helper.sh` (Phase 1: busybox
   shell-script poll loop using a plaintext wire format; will migrate
   to native i686-musl + bincode in Phase 2).
2. **`workspace/init` change** — launch the helper in the background
   at boot before dropping to the shell.
3. **Stream piping (`StdioSpec::Piped`)** — Phase 2. Currently `spawn`
   returns `SpawnError::ExecFailed("stdin=PIPE not supported until Phase 2; …")`
   on any PIPE stdio. Phase 2 adds auxiliary `<seq>-{stdin,stdout,stderr}.dat`
   files in the mailbox and wraps each side in `wasi:io/streams`.

Until (1) + (2) land, `spawn` returns:
* `SpawnError::GuestNotReady` if `/workspace/posix-mailbox/` doesn't
  exist (preserves the stub's contract for callers branching on this).
* `SpawnError::ExecFailed("in-guest posix-helper unresponsive — …")`
  if the dir exists but no response appears within
  `V86_POSIX_HELPER_TIMEOUT_MS` (default 30s).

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
