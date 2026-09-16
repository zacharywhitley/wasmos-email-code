# v86 POSIX-extension WIT (v0.1.0) — design note

`wit/posix.wit` is the contract through which a wasm component (e.g.
[python-wasm](https://github.com/tegmentum/python-wasm)) reaches the
v86 guest's Linux kernel for things WASI does not provide. As of
v0.1.0 the surface is intentionally one thing:

> spawn a real Linux process inside the guest, and talk to it through
> wasi:io streams.

## Why this shape

`compute.rs` already encodes the doctrine: **"Never route compute
through x86 unless required for compatibility."** v86's job in a
composed application isn't to host a *second runtime* (a guest-resident
CPython, a guest-resident node, …) — it is to be the **compatibility
escape hatch** for the POSIX bits wasip2 doesn't model. The shortest
useful escape hatch is "spawn a process":

- `subprocess.Popen` / `os.system` from python-wasm: routed to a real
  `execve()` inside the guest.
- Unported native C extensions / wheels: wrapped as a small native
  sidecar that the wasm Python launches via `spawn` and talks to over
  the resource's stdin/stdout/stderr streams.
- Multi-process Python (`multiprocessing.Process` with
  `start_method='spawn'`): each worker is a Linux process inside the
  guest.

All three use the same primitive: **spawn a process, get back stdio
streams, wait for an exit status, signal it if you have to.**

## What v0.1.0 deliberately does NOT cover

`v86:posix/process` is **only** the process-spawning surface. Per the
WIT preamble, the following are out of scope at v0.1.0 and will land
in sibling interfaces (or a follow-on minor version) if a concrete
caller needs them:

- **In-component "cheap syscalls."** Things like `signal-to-self`,
  `signalfd`, `ptrace`, bare `fork` without `exec`, or in-component
  `/proc` reads about the *calling* component itself. These would
  expose much more surface, mostly so the caller can do things it
  can't already do inside wasip2's process model. If a need surfaces,
  add a `v86:posix/signals` (or similar) — don't expand `process`.
- **Shared filesystem between caller and child.** Wiring a host
  directory into the guest at a known path so the spawned process and
  the wasm caller see the same files goes through v86's existing
  virtiofs / volume-mount machinery, configured at component-spawn
  time. The `process` interface intentionally does not model it.
- **Long-lived resident services with a custom protocol.** That's the
  superseded model — see python-wasm's
  `docs/tier1-v86-integration.md`. If something genuinely needs a
  long-lived sidecar, `spawn` it and keep the resource handle around;
  don't invent a separate "resident worker" abstraction.

## Status

Contract-only at v0.1.0, same as the sibling `boot.wit`, `device.wit`,
and `v86-platform.wit`. The current `v86-component` crate exports a
plain `wasi:cli/command` world; an implementation that maps `spawn`
into a guest-side `execve` (likely via a small in-guest exec helper
the v86 init talks to, since the v86 emulator itself doesn't dispatch
syscalls) is a follow-up change tracked under the same WIT versioning
discipline as the existing typed-but-unwired contracts.

## Where it composes

`python-wasm` builds a `python.component.wasm` that imports
`v86:posix/process` (alongside its existing capability imports). A
composectl plan plugs that import against a `v86.component.wasm` that
exports the same. The composed artifact is content-addressed and
slotted into the `py-package` registry as one backend for the
`native-v86` tier — i.e. the `env` digest a `py_offload.run` call
selects when a Python package's native-only path needs the escape
hatch. See python-wasm's
`docs/tier1-v86-integration.md` for the consumer side.
