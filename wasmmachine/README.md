# `wasmmachine` — Campaign II product shell

Minimal placeholder. Public-facing documentation lives in the
Campaign II doc, not here, until the shell can honestly describe
what it does rather than what it aspires to.

See [`docs/research/campaign-ii-product-spine.md`](../docs/research/campaign-ii-product-spine.md).

## Current milestone

**Milestone 1 — Machine Lifecycle and Connection.** The shell
today implements only `create`: it registers a named machine
with declared authority on disk and prints a capability-shaped
summary. `start`, `connect`, `stop`, `resume`, `destroy`,
`list` are the next breaks and each one earns the next
milestone step by discovery, not by prior planning.

```
cargo run --release -p wasmmachine -- create dev
```

The machine record lives under `$XDG_STATE_HOME/wasmmachine/`
(default: `~/.local/state/wasmmachine/`), with
`$WASMMACHINE_STATE_DIR` as an explicit override.

## Acceptance tests (not yet passing)

> **A.** Can I create a WasmMachine, connect to it, and use it
> like a machine without giving it my Mac?

> **B.** Can I install and use Claude Code inside that machine
> to do real development work?

No public README copy here until both tests pass.
