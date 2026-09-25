# Girder

**A multicore execution substrate for WebAssembly — actor-structured, BEAM-influenced.**

Girder is a host-side runtime that executes many isolated WebAssembly instances
in parallel across CPU cores, coordinating them with an asynchronous scheduler,
typed mailboxes, and a supervision tree. Its purpose is **robust multicore Wasm
execution as a working alternative to the wasi-threads / shared-memory threading
model** — parallelism the way the substrate actually supports it well:
independent instances, each single-threaded internally, run concurrently on a
multi-threaded async runtime.

Targets: **Wasmtime 45.x · Component Model / WIT · Tokio**. Native host
(Linux/macOS) + a browser execution plane over `@tegmentum/wasmos-browser`
(runtime-guest interpreter) + `wit-js-bindgen` (typed facades).

See [`DESIGN.md`](DESIGN.md) (v0.10) for the architecture and
[`IMPLEMENTATION.md`](IMPLEMENTATION.md) for the milestone-by-milestone build
record.

## Status

Past MVP, hardened, with the distributed transport and browser planes built and
gated. Every milestone below is a committed integration test, not a demo.

| Phase | What | Status |
|---|---|---|
| M0 | Walking skeleton — one round-trip through a real component | ✅ |
| M1 | Multicore parallelism — near-linear scaling across performance cores | ✅ |
| M2 | Epoch preemption (§7.4) + supervisor (one-for-one, restart-from-spec) | ✅ |
| M3 | Shared Immutable Regions — zero-copy fan-out for trusted core modules | ✅ |
| M4 | Managed capabilities — enforced inter-actor authority, opt-in | ✅ |
| Post-MVP | Full Managed model (delegate + DFS revoke), incarnation-scoped | ✅ |
| A1–A4 | CI authored, A3 typed `cap-error`, A4 pooled 10k actors | ✅ (CI gated on operator) |
| B1–B3 | Loop-actor world, SIR supervision, opaque incarnations | ✅ |
| T1 | tvm-wasm data plane (spill/load, region-to-region, S6-B raw, S6-C imported zero-copy, ≥4 GiB) | ✅ |
| C1 ph.1–3 | Distributed transport: loopback → TCP → QUIC (off-by-default feature) | ✅ |
| S8/S9/S10/S11 | Cross-node peer-down, remote actor monitor, supervised relocation, membership | ✅ |
| S12 | Control plane as a wasm actor (advise + drive + observe + schedule) | ✅ (13 `c12_*` gates) |
| S13 | Girder in the browser — Tiers C + W + A complete | ✅ (22 `c13_*` gates) |

The full distributed arc is complete at its principled boundary; the remaining
items (transparent clustering, remote `link`/restart trees, gossip/quorum) are
anti-goal-adjacent per §2.3.

## Architecture in one breath

- **`girder-core`** — vocabulary (`ActorRef`, `IncarnationId`, `Message`, fault
  taxonomy). Dependency-free; wasm32-portable.
- **`girder-wasmtime`** — Wasmtime integration: engine config (epochs, pooling,
  shared/multi-mem), component instantiation, actor flavors
  (turn / loop / SIR / tvm / raw-tvm / imported-tvm / turn-wasi). Component
  actors + SIR are wasmos-native via `wasmos-runtime-api` (see
  `docs/design/wasmos-api-redesign/girder-migration-plan.md`); the three
  tvm-integrated core-module actors remain as documented §23 escape hatches
  pending tvm-wasm `ExecutionContext`-shaped install helpers.
- **`girder-runtime`** — scheduler, two-lane mailbox, registry, supervisor,
  capabilities, control-actor driver, distributed router.
- **`girder-transport`** — leaf crate: loopback, TCP, and QUIC (`--features quic`).
- **`girder-cli`** — operator entry point.
- **`web/`** — `@girder/web`: girder's runtime plane in TS over
  `@tegmentum/wasmos-browser` (portable runtime-guest interpreter) with typed
  world facades from `wit-js-bindgen`. Twenty-two `c13_*` Playwright/Chromium
  gates spanning Tier C (cooperative), Tier W (Web Worker + `terminate()`),
  and Tier A (shared-context preemption, including automatic instrumentation
  of components via `wasm-opt --log-execution`).
- **`wit/` · `wit-control/` · `wit-tvm/`** — `girder:actor`, `girder:control`,
  and the composed `tvm-actor` world.

## Build / run

```bash
cargo build --workspace
cargo test  --workspace        # 22+ integration tests
scripts/ci-local.sh            # the local mirror of CI: fmt, clippy -D, tests, demos
scripts/ci-act.sh              # run .github/workflows/ci.yml itself, locally,
                               # via nektos/act in a Linux container (catches
                               # Linux-only deltas the macOS path misses).
                               # Needs Docker reachable at /var/run/docker.sock;
                               # arm64-native on Apple Silicon (no QEMU).
```

Examples that demonstrate each headline §18 gate live under `examples/`
(`parallel_mapreduce`, `fairness`, `supervision`, `sir_zerocopy`, `managed_caps`,
`full_caps`, `scale`, `tvm_zerocopy`, …).

Browser plane:

```bash
cd web
npm install
npx playwright install chromium
npm run test:e2e               # the 22 c13_* browser gates
npm run dev                    # open http://localhost:4319
```

The browser leg requires Node + Playwright browsers and is intentionally a
separate leg from `scripts/ci-local.sh`.

## Honest non-goals (§2.3)

Girder is **not** a pthread/wasi-threads wrapper, a distributed-Erlang clone, a
POSIX-process emulator, a shared-mutable-memory runtime, a guest GC, or a
transparent distributed system. Shared **immutable** regions (SIR, §13.3) are
the lone exception, by design. Actors never observe migration; references to a
gone actor stay `StaleReference`, never silently rebound (§5.3).

## License

Apache-2.0. See [`LICENSE`](LICENSE).
