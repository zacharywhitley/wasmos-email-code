# Milestones

Design docs for each milestone in the WasmCM implementation plan.
Each doc synthesizes research and adversarial critique into a plan
that implementation can start from directly.

| # | Milestone | Doc | Status |
|---|---|---|---|
| 0 | Feasibility & host ABI | [`../phase-0/`](../phase-0/) | ✅ complete |
| 1 | Parser + Validator + IR | [`M1-parser-validator-ir.md`](M1-parser-validator-ir.md) | 🟢 landed; zero disagreements on 525-file wasm-tools corpus (see [sweep](m1-corpus-sweep.md)) |
| 2 | Core-engine abstraction | [`M2-core-engine-abstraction.md`](M2-core-engine-abstraction.md) | 🟢 landed; mock + wasmtime-core adapters; wasmtime 47.0.2; all P0+P1 reviews addressed |
| 3 | Scalar canonical ABI | [`M3-scalar-canonical-abi.md`](M3-scalar-canonical-abi.md) | 🟢 landed; runtime + oracle + parity; 0 disagreements; review round pending |
| 4 | Strings + aggregate types | [`M4-aggregate-canonical-abi.md`](M4-aggregate-canonical-abi.md) | 🟢 landed; 15/15 execution-parity fixtures agree with wasmtime Component API |
| 5 | Post-return + cleanup | [`M5-post-return.md`](M5-post-return.md) | 🟢 landed; automatic post-return path verified against 04-string-out |
| 6 | Resources | [`M6-resources.md`](M6-resources.md) | 🟢 landed; own/borrow lift/lower, per-instance generational tables, canon `resource.new`/`.drop`/`.rep` dispatch, cross-component transfer, borrow-scope enforcement, and dtor cache |
| 7 | Full synchronous instantiation | [`M7-synchronous-composition.md`](M7-synchronous-composition.md) | 🟢 landed; cross-component canon lift/lower call materialization complete; 13-composition fixture executes end-to-end and agrees with the native wasmtime oracle |
| 8 | Endive execution | [`M8-endive-execution.md`](M8-endive-execution.md) | 🟢 landed; `WasmcmRuntimeGuestLoader` runs `wasmcm_runtime_guest.wasm` through unmodified Endive; 10/10 Java tests |
| 9 | Fiji / Svalinn acceptance | — | ⏸ deferred — Tegmentum-internal integration; no access to those repos |
| 10 | Generated canonical adapters | — | 🟡 POC landed as `crates/wasmcm-adapter-gen/` — generates validated core-Wasm adapter bytes for scalar signatures; aggregate + hot-path integration deferred |
| 11 | Portable runtime packaging | [`M11-portable-packaging.md`](M11-portable-packaging.md) | 🟢 landed; `crates/wasmcm-runtime-guest/` cross-compiles to `wasm32-unknown-unknown` → ~1.0 MB blob; [engine-onboarding guide](../engine-onboarding.md) |

Each milestone doc references its raw research + design artifacts
under `mN-artifacts/`.
