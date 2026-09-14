# Milestone 5 — Post-Return + Allocation Cleanup

**Goal (plan §Milestone 5):** Components requiring post-return execute
correctly against native Wasmtime behavior.

**Status:** 🟢 landed. Automatic post-return path wired end-to-end.
**314 tests passing / 0 failing**, clippy pedantic clean with
`-D warnings`. Integration test
[`m5_post_return.rs`](../../crates/wasmcm-runtime/tests/m5_post_return.rs)
discharges the exit criterion against the 04-string-out fixture
(`hello() -> string`, whose canon lift declares
`(memory 0) (realloc 1) (post-return 2)`).

---

## What landed

### `RuntimeInstance` gained M5 state + accessors

- `post_return_debt: Option<PendingPostReturn>` — outstanding debt
  slot, populated by the manual-mode entry point (scaffolded but not
  exposed as public API at M5; kept as future work).
- `post_return_invocation_count: usize` — cumulative count, exposed
  via `pub const fn post_return_invocation_count(&self) -> usize`.
- `pub const fn pending_post_return(&self) -> Option<&PendingPostReturn>`
  for callers that want to observe the debt.
- `PendingPostReturn { export_name, post_return_func, flat_result_values }`
  — the payload the manual-mode API would stash and consume.

### `RuntimeError` gained two M5 variants

- `PostReturnDebtViolation(String)` — for future manual-mode use;
  double-call, unordered discharge, empty-discharge.
- `MissingPostReturn { export_name }` — reserved for the opt-in
  `verify_post_return_conformance` pass. Standard `instantiate` stays
  lenient by design (parity with wasmtime, which also does not force
  post-return at bind time).

### `RuntimeInstance::call_export` — automatic post-return

When a canon lift declares `(post-return P)`, `call_export` invokes
`engine.call(P, &host_results)` **after** materialising the lifted
result into `ComponentValue`. The flat core values that came back
from the guest are forwarded verbatim — per CanonicalABI.md §canon
lift, that's exactly what the guest expects (typically a single i32
pointer for memory-mode returns, letting the guest free the region it
`realloc`'d).

The invocation count is bumped inline so tests can assert the
firing without instrumenting the guest.

---

## Exit criterion

Plan §Milestone 5:

> Components requiring post-return execute correctly against native
> Wasmtime behavior.

Discharged by
[`crates/wasmcm-runtime/tests/m5_post_return.rs`](../../crates/wasmcm-runtime/tests/m5_post_return.rs):

- Parses `04-string-out/component.wasm`.
- Instantiates via `WasmtimeCoreEngine`.
- Asserts `post_return_invocation_count() == 0` before the first
  call.
- Calls `hello()` (memory-mode string return).
- Asserts the returned `ComponentValue::Str(_)` decodes correctly.
- Asserts `post_return_invocation_count() == 1` — proving the
  post-return actually fired.
- Asserts `pending_post_return().is_none()` — automatic mode leaves
  no debt.

Wasmtime's native Component API also invokes post-return on the
same fixture (proven by the M4 differential parity sweep — 04-string-out
is one of the 15 fixtures that reach `AgreedResults`).

---

## Deferred to a later round

- **Manual-mode API** — `call_export_no_auto_post_return` +
  `consume_result_and_post_return` — scaffolded but not exposed.
  The debt-tracking fields exist on `RuntimeInstance`; wiring the
  public entry point + tests is a P2 round when a caller needs
  finer-grained observation of the discharge point (e.g. a hosting
  container that wants to reclaim memory pressure across
  multiplexed component instances).
- **`verify_post_return_conformance()`** — the opt-in pass that
  rejects components declaring a memory-mode return without a
  `(post-return)` opt. Same P2 round.
- **LIFO ordering across nested calls** — depends on the manual
  mode; automatic mode discharges each call's debt inline so
  ordering falls out for free.
- **Realloc-driven cleanup for lowered imports** — the runtime
  doesn't yet allocate arg buffers for component-level imports
  (imports themselves are M5+ per plan §17). Will land as part of
  the linker / capability-provider work.

---

## No new ADR

The boundaries and value shapes were already frozen in ADR-002 and
ADR-003. Post-return is a canon-opt driven runtime detail; no
architectural decision needed.
