// spill-store.js — runtime-dispatch wrapper exporting the
// `df:runtime/spill-store@0.1.0` ABI. Routes to whichever concrete
// backend the Worker (or Node) has installed via `setBackend`.
//
// The jco-rewritten transpiled JS imports from this file (via
// `../spill-store.js`); we expose the four named functions and
// delegate at call time so the page can pick memory vs OPFS without
// re-instantiating the wasm.

let backend = null;
let budgetBytes = 0n;

export function setBackend(b) {
  backend = b;
}

/// Set the per-query memory budget the wasm kernel will read via
/// `memoryBudget()`. Serves a dual role:
/// 1. The `df:runtime/spill-store::set-budget` WIT import,
///    called by `BrowserBackend::set_memory_budget` from inside
///    the wasm component (PLAN-browser-host-followups.md
///    Phase A). The QueryRuntime's per-session budget flows
///    here automatically once the artifact is wired.
/// 2. Direct JS-side calls, for tests / demos that want to
///    force a budget before the wasm session starts. Now
///    optional — A.5 removed the redundant call from the
///    spill-validation harness.
/// `0` = unlimited.
export function setBudget(b) {
  budgetBytes = typeof b === 'bigint' ? b : BigInt(b);
}

export function storeBlob(bytes) {
  if (!backend) throw 'spill-store: no backend installed (call setBackend)';
  return backend.storeBlob(bytes);
}
export function loadBlob(id) {
  if (!backend) throw 'spill-store: no backend installed';
  return backend.loadBlob(id);
}
export function dropBlob(id) {
  if (!backend) throw 'spill-store: no backend installed';
  return backend.dropBlob(id);
}
export function residentBytes() {
  if (!backend) return 0n;
  return backend.residentBytes();
}

export function memoryBudget() {
  return budgetBytes;
}
