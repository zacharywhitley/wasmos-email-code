M12c shared AsyncTaskTable — unignore + close-out plan
======================================================

Goal
----
Unignore and turn green the three `#[ignore]`d tests in
`crates/wasmcm-runtime/tests/m12c_call_export_async_lift.rs`:

  1. `foo_scalar_roundtrip`         (line 53 pre-edit)
  2. `bar_aggregate_roundtrip`      (line 92 pre-edit)
  3. `foo_yielding_lift_roundtrip`  (line 254 pre-edit)

Where things stand on branch base (main @ d3cd70b)
--------------------------------------------------
The `SharedAsyncTaskTable = Arc<nospin::Mutex<AsyncTaskTable>>`
wiring described in `docs/m12c-call-export-async-lift.md` §15.7
(option A) has already landed on main:

- `Runtime` owns `async_task: SharedAsyncTaskTable`
  (`crates/wasmcm-runtime/src/lib.rs:359`,
  constructed in `runtime_impl.rs:128`).
- Every `RuntimeInstance` produced by
  `Runtime::instantiate_with_ref_imports` clones that same Arc into
  its own `async_task` field
  (`runtime_impl.rs:1455`), so the outer's `task.return` trampoline
  and the nested projection view's `call_export_async_core`
  dispatch loop see the same table.
- Every `async_task` accessor
  (`context_get`/`context_set`/`take_return_value`/
  `task_return_completed`/`backpressure_count`,
  `runtime_instance/mod.rs:828-868`) goes through the shared Arc.
- The `task.return` trampoline captures the shared Arc directly
  (`trampolines.rs:1989`) instead of reaching through a per-
  instance registry.

Empirical confirmation
----------------------
`cargo test -p wasmcm-runtime --all-features
--test m12c_call_export_async_lift -- --ignored --nocapture`
already produces:

    test foo_scalar_roundtrip ... ok
    test bar_aggregate_roundtrip ... ok
    test foo_yielding_lift_roundtrip ... FAILED
        (Engine(Trap(Other("invalid handle"))))

So the §15.7 fix is landed; only the `#[ignore]` annotations are
stale. Removing them turns tests 1 and 2 green immediately with no
runtime code change.

Test 3 (`foo_yielding_lift_roundtrip`)
--------------------------------------
The test's docstring anticipates two outcomes; today's failure is
OUTCOME A (trap under wasmtime), while the current `#[ignore]`
reason claims OUTCOME B (returns 0 instead of 42). The design doc
§15.8 explicitly parks this fixture:

> the existing `foo_yielding_lift_roundtrip` fixture stays ignored
> because wasmtime runs `spawn_local` synchronously; a JSPI-alike
> scheduler shim is a follow-up.

Whichever way the fixture is going to run under wasmtime, the fix
lives outside the §15.7 shared-AsyncTaskTable scope this branch
covers — the fixture drives `wit_stream::new` +
`wit_bindgen::spawn_local` + async stream read/write, none of
which the shared-async_task work touched.

Plan of record
--------------
1. Un-ignore tests 1 and 2 (`foo_scalar_roundtrip`,
   `bar_aggregate_roundtrip`) — no runtime code change; the §15.7
   fix has already landed on main. Commit as
   `test(runtime): unignore m12c async-lift scalar + aggregate
    round-trips (§15.7 landed)`.
2. Investigate test 3 briefly. If the trap is a small fixture
   or trampoline bug within m12c scope, fix it and unignore. If it
   turns out to require the JSPI-alike scheduler shim that
   §15.8 parks as a follow-up, refresh the `#[ignore]` reason to
   match reality (OUTCOME A trap, not the OUTCOME B "returns 0"
   text) and report a scoping question back to the caller.
3. `cargo build -p wasmcm-runtime --all-features` and
   `cargo test -p wasmcm-runtime --all-features` must be green
   (no regressions in the 305 currently passing tests).

Branch: `feat/m12c-shared-async-task-table`. No push, no merge.
