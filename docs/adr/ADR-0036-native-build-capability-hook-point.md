# ADR 0036 — Native build capability: agent hook point

- **Status:** Options recorded; decision deferred until agent runtime is finalized.
- **Date:** 2026-10-01
- **Related:** [ADR-0035](ADR-0035-native-build-capability.md) (layer invariant); `docs/design/native-build-capability-roadmap.md`

## Context

ADR-0035 shipped the native build capability's foundation: a broker,
a local provider, a `cargo` capability, and a CLI stand-in. The CLI
stand-in exercises the whole chain for a human operator, but the
goal is for an **agent running inside wasmos** to reach `cargo`
transparently. Where that call crosses from guest to host is the
open question.

Three plausible hook points. None is strictly better than the others;
the right pick depends on where the agent ends up running.

## Options

### Option A — WDP wire call

Teach `wdp-server` to expose `native-exec.cargo` as a WDP wire
method. The agent calls through the existing WDP transport; the
server-side handler constructs an `Invocation` and runs it through
the broker.

- **Pros.** Agent runtime is irrelevant — anything that can talk
  WDP (StarlingMonkey, Mohabi, a WASM-free client) uses the same
  endpoint. Zero changes to component imports. The failure path is
  already how every other wdp-server call fails.
- **Cons.** The agent must know the WDP method exists — this isn't
  argv-transparent. `cargo test` inside the agent's component code
  does NOT become a wire call automatically; the agent needs a
  shim (an exec() implementation, a Bash tool override) that
  translates "cargo <args>" into the WDP call.
- **Scope.** Smallest. Adds one wire method, one dispatcher, no
  new WIT.

### Option B — StarlingMonkey host import

Add a `wasmos:exec/cargo` WIT interface (or more general
`wasmos:exec/command`) and have `wdp-runtime-wasmos`'s linker
satisfy it with a Cargo-capability-backed handler. The guest
component imports the interface and invokes it like any other
host call.

- **Pros.** The component declares the capability it wants in its
  world. The linker refuses to satisfy the import unless the
  capability is wired, matching ADR-0021 authority rules. Natural
  fit for StarlingMonkey components (`cargo` becomes a function
  the JS side can call).
- **Cons.** Only works for agents built as components. Any agent
  that currently uses `wasi:cli` to spawn processes still needs a
  shim. Pins the agent to a Wasm world shape — pivoting the agent
  runtime later costs a world revision.
- **Scope.** Medium. New WIT interface + handler + a
  componentize-js binding to make it ergonomic from the JS side.

### Option C — Mohabi host-callbacks

When (if) the agent migrates to Mohabi SpiderMonkey, surface
`cargo` through the existing `wasmos:engine-core/host-callbacks`
interface — the primitive-only callback mechanism D-105 already
wires. A reserved callback id (e.g. `exec.cargo`) hands a JSON
payload to the host.

- **Pros.** Reuses the Mohabi integration already running. No new
  WIT. Minimal surface — the realm sees one callback entry point
  that routes requests.
- **Cons.** Only applies after the agent moves to Mohabi, which is
  not scheduled. The current `host-callbacks` surface is
  primitive-only (bool, number, string); passing structured args
  needs a JSON-over-string convention. Argv transparency still
  needs a JS shim defining `globalThis.exec("cargo", …)`.
- **Scope.** Smallest IF Mohabi is the agent runtime, otherwise N/A.

## Comparison

| Dimension | A (WDP wire) | B (host import) | C (Mohabi callback) |
|---|---|---|---|
| Works with StarlingMonkey agent today | yes | yes | no |
| Works with Mohabi agent (future) | yes | no (needs WIT support) | yes |
| Works with non-Wasm clients | yes | no | no |
| Enforces capability declaration in world | no | **yes** | no |
| Argv transparency ("`cargo test` just works") | no (needs shim) | no (needs shim) | no (needs shim) |
| New WIT required | no | yes | no |

## Non-decision

No option is picked here. All three remain valid depending on which
agent runtime the project commits to for production.

Picking a hook point requires:

1. **Deciding the agent runtime.** StarlingMonkey vs Mohabi vs
   something else. The current Claude Code image runs under
   StarlingMonkey; whether that stays is unresolved.
2. **Deciding the authority model.** If the world declaration is
   the authority gate (Option B), the agent's world defines what
   it may do. If the WDP method is the gate (Option A), the WDP
   peer caps already shipped are the gate.

Both decisions are user calls, not architecture calls.

## Interim

Until a hook point lands, `wasmos-cargo` (the Phase-1 CLI
stand-in) IS the integration surface. It is agent-independent — any
process that can invoke a shell command and read its stdio works.
This is enough for development and for CI pipelines that happen
to run on wasmos-free machines; it is insufficient for an agent
running inside a wasmos-hosted component.
