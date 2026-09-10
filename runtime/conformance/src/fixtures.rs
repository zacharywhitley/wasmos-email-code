//! Inline component/module fixtures the conformance suite generates
//! on demand.
//!
//! Deliberately does NOT depend on `runtime/fixtures/` — that crate
//! (Phase 3b) builds real cargo-component guests. Here we only use
//! WAT that `wat::parse_str` can render at runtime, so the
//! conformance crate compiles in a stock Rust environment without
//! cargo-component installed.
//!
//! Every fixture is a plain `Bytes` blob — the conformance checks
//! wrap it in [`wasmos_runtime_api::ComponentSource::Bytes`] with a
//! descriptive name.

use bytes::Bytes;

/// The smallest legal component — no imports, no exports. Serves as
/// the "control" input for compile + instantiate path tests.
pub fn empty_component() -> Bytes {
    Bytes::from(wat::parse_str("(component)").expect("wat::parse_str on empty component"))
}

/// The smallest legal core module — no imports, no exports.
pub fn empty_module() -> Bytes {
    Bytes::from(wat::parse_str("(module)").expect("wat::parse_str on empty module"))
}

/// A core-Wasm module that IMPORTS a host fn + exports a fn that
/// calls the import. Used by the Phase 6.5.a core-module-imports
/// conformance check to prove the abstraction wires
/// `CoreImports` handlers into the module's linker correctly.
///
/// Shape: `import "env" "double" (func (param i32) (result i32))`
/// + `export "call-double" (func (param i32) (result i32))` that
/// calls the imported `double`.
pub fn calls_import_module() -> Bytes {
    let wat = r#"
        (module
          (import "env" "double" (func $double (param i32) (result i32)))
          (func (export "call-double") (param i32) (result i32)
            local.get 0
            call $double))
    "#;
    Bytes::from(wat::parse_str(wat).expect("wat::parse_str on calls-import module"))
}

/// A core-Wasm module with an exported `add(i32, i32) -> i32` and
/// `mul(i64, i64) -> i64`. Used by the Phase 6.5 core-module
/// direct-call primitive conformance check — a genuine TypedFunc-
/// style call round-trip through the abstraction's
/// `ModuleInstance::call_function` + `CoreValue`.
pub fn add_module() -> Bytes {
    let wat = r#"
        (module
          (func (export "add") (param i32 i32) (result i32)
            local.get 0
            local.get 1
            i32.add)
          (func (export "mul") (param i64 i64) (result i64)
            local.get 0
            local.get 1
            i64.mul))
    "#;
    Bytes::from(wat::parse_str(wat).expect("wat::parse_str on add core module"))
}

/// A core-Wasm module that IMPORTS a shared memory + exports byte
/// load/store fns against it. Used by the Phase 6.5.b shared-memory-
/// import conformance check to prove the abstraction wires a
/// consumer-created [`wasmos_runtime_api::SharedMemory`] into the
/// module's linker as an imported memory that both host and guest
/// can observe.
///
/// Shape: `import "env" "mem" (memory 1 1 shared)` + two exports:
///   * `load(offset: i32) -> i32` — returns the unsigned byte at
///     `offset`.
///   * `store(offset: i32, value: i32)` — writes the low byte of
///     `value` at `offset`.
///
/// Wasm-threads validation requires a shared memory to declare an
/// explicit max, hence `1 1 shared` rather than `1 shared`.
pub fn shared_memory_import_module() -> Bytes {
    let wat = r#"
        (module
          (import "env" "mem" (memory 1 1 shared))
          (func (export "load") (param $offset i32) (result i32)
            local.get $offset
            i32.load8_u)
          (func (export "store") (param $offset i32) (param $value i32)
            local.get $offset
            local.get $value
            i32.store8))
    "#;
    Bytes::from(wat::parse_str(wat).expect("wat::parse_str on shared-memory-import module"))
}

/// A core-Wasm module that imports BOTH a shared memory AND a host
/// function — the composite girder-shape (Phase 6.5.c). Used by the
/// composite conformance check to prove Phase 6.5 (call_function),
/// Phase 6.5.a (core-fn imports), and Phase 6.5.b (shared-memory
/// imports) all wire up together on one instantiation.
///
/// Shape:
///   * `import "env" "mem" (memory 1 1 shared)`
///   * `import "env" "notify" (func (param i32 i32))` — the host
///     service call (offset, len)
///   * `export "process" (param i32) (result i32)` — writes `val`
///     as a byte at offset 0, calls `env.notify(0, 1)` so the host
///     can observe, returns `val * 2`.
///
/// Girder maps this shape onto its real workload: the shared memory
/// is the TVM data region; the imported host fn is a host service
/// (logging, allocation, callbacks); the exported entry point is
/// the guest job. If a real workload's mix regressed the fixture
/// would fail this check first before the sibling girder repo felt
/// any pain.
pub fn girder_shape_composite_module() -> Bytes {
    let wat = r#"
        (module
          (import "env" "mem" (memory 1 1 shared))
          (import "env" "notify" (func $notify (param i32) (param i32)))
          (func (export "process") (param $val i32) (result i32)
            ;; store the low byte of $val at offset 0
            i32.const 0
            local.get $val
            i32.store8
            ;; call env.notify(offset=0, len=1) so the host can
            ;; observe the guest wrote something
            i32.const 0
            i32.const 1
            call $notify
            ;; return $val * 2 so the caller can also validate the
            ;; direct-call return path
            local.get $val
            i32.const 2
            i32.mul))
    "#;
    Bytes::from(wat::parse_str(wat).expect("wat::parse_str on girder-shape composite module"))
}

/// Deliberately malformed bytes — not a WebAssembly binary at all.
/// Compilation MUST reject with [`wasmos_runtime_api::RuntimeError::Compilation`],
/// not a panic and not any other variant.
pub fn malformed_bytes() -> Bytes {
    Bytes::from_static(b"this is definitely not wasm")
}

/// Precompiled-artefact stub carrying a `runtime = "wasmer"` tag.
/// Even before the deserialise attempt, the LTS adapter MUST reject
/// this at the (runtime name, version) triple check because it did
/// not produce the bytes. Payload bytes are irrelevant — they're
/// never read.
pub fn precompiled_from_wrong_runtime() -> (Bytes, &'static str, &'static str) {
    (
        Bytes::from_static(b"pretend-precompiled-bytes"),
        "wasmer",
        "6.0.0",
    )
}

/// A minimal component that exports `add(u32, u32) -> u32` via a
/// canonical lift over an inline core module. Used by the
/// `invocation.call_export_*` conformance checks — the smallest
/// possible component that exercises the dynamic-invoke Value
/// marshalling path end-to-end.
pub fn add_component() -> Bytes {
    let wat = r#"
        (component
          (core module $m
            (func (export "add") (param i32 i32) (result i32)
              local.get 0
              local.get 1
              i32.add))
          (core instance $i (instantiate $m))
          (func (export "add") (param "a" u32) (param "b" u32) (result u32)
            (canon lift (core func $i "add"))))
    "#;
    Bytes::from(wat::parse_str(wat).expect("wat::parse_str on add component"))
}

/// A component whose exported `spin()` runs an infinite core-Wasm
/// loop — used to verify the `wasmos:epoch-interruption` capability
/// actually enforces
/// [`wasmos_runtime_api::ExecutionLimits::execution_deadline`]. A
/// runtime that honours the deadline traps the guest during the
/// spin, surfacing to the caller as an error rather than hanging.
pub fn infinite_spin_component() -> Bytes {
    let wat = r#"
        (component
          (core module $m
            (func (export "spin")
              (loop $l br $l)))
          (core instance $i (instantiate $m))
          (func (export "spin")
            (canon lift (core func $i "spin"))))
    "#;
    Bytes::from(wat::parse_str(wat).expect("wat::parse_str on infinite-spin component"))
}

/// A component whose core module tries to grow linear memory by
/// `pages` (each page is 64 KiB) — the guest-visible export
/// `grow(u32) -> s32` returns the previous page count on success or
/// `-1` on failure. Used by `limits.memory_growth_is_bounded` to
/// verify that a runtime declaring `WASMOS_RESOURCE_LIMITS` actually
/// enforces [`wasmos_runtime_api::ExecutionLimits::memory_bytes`].
///
/// The guest starts with a 1-page memory and can grow to a much
/// larger size if the host permits. With a low memory-bytes cap in
/// [`wasmos_runtime_api::ExecutionContext`], the grow call fails.
pub fn memory_grow_component() -> Bytes {
    let wat = r#"
        (component
          (core module $m
            (memory (export "mem") 1)
            (func (export "grow") (param i32) (result i32)
              local.get 0
              memory.grow))
          (core instance $i (instantiate $m))
          (func (export "grow") (param "pages" u32) (result s32)
            (canon lift (core func $i "grow"))))
    "#;
    Bytes::from(wat::parse_str(wat).expect("wat::parse_str on memory-grow component"))
}

/// A component that imports a single interface — `example:host/echo`
/// with one method `bump(v: u32) -> u32`. Used by the Phase 6.1
/// component-metadata conformance check to verify
/// `CompiledComponent::imported_instance_names()` returns one entry
/// whose namespace matches `"example:host"`.
///
/// Shape matches the WAT fixture from
/// `runtime/wasmtime/{v48,edge}/tests/host_imports.rs`. Kept in
/// fixtures.rs so both the imports-metadata and Phase-4-unblocker
/// paths can share the source of truth; the tests-side copy predates
/// this fixture crate's growth.
pub fn imports_example_host_component() -> Bytes {
    let wat = r#"
        (component
          (import "example:host/echo"
            (instance $host
              (export "bump" (func (param "v" u32) (result u32)))))
          (core module $shim
            (import "" "bump" (func $bump (param i32) (result i32)))
            (func (export "run") (param i32) (result i32)
              local.get 0
              call $bump))
          (core func $bump (canon lower (func $host "bump")))
          (core instance $inst (instantiate $shim
            (with "" (instance
              (export "bump" (func $bump))))))
          (func (export "run") (param "v" u32) (result u32)
            (canon lift (core func $inst "run"))))
    "#;
    Bytes::from(wat::parse_str(wat).expect("wat::parse_str on imports-example-host component"))
}

/// Phase 6.10 D1 Session 3 — preemption fixture. A component
/// that imports `demo:yield/hook.yield` and exports
/// `count(iters: u32) -> u32` that calls yield `iters` times
/// before returning `iters`. The
/// `preemption.*` conformance checks drive it via
/// `Instance::install_preemption_handler("demo:yield/hook",
/// "yield", ...)` + `call_export_preemptible("count", ...)`.
///
/// Bytes are `wat::parse_str`-produced at call time (cheap;
/// the fixture pattern is shared with the sibling
/// `imports_example_host_component` above).
pub fn preemption_yield_component() -> Bytes {
    let wat = r#"
        (component
          (import "demo:yield/hook" (instance $hook
            (export "yield" (func))))
          (core module $m
            (import "demo:yield/hook" "yield" (func $yield))
            (func (export "count") (param $iters i32) (result i32)
              (local $i i32)
              (local.set $i (i32.const 0))
              (block $done
                (loop $l
                  (br_if $done (i32.ge_s (local.get $i) (local.get $iters)))
                  (call $yield)
                  (local.set $i (i32.add (local.get $i) (i32.const 1)))
                  (br $l)))
              (local.get $iters)))
          (core func $yield_lowered (canon lower (func $hook "yield")))
          (core instance $mi (instantiate $m
            (with "demo:yield/hook" (instance
              (export "yield" (func $yield_lowered))))))
          (func (export "count") (param "iters" u32) (result u32)
            (canon lift (core func $mi "count"))))
    "#;
    Bytes::from(wat::parse_str(wat).expect("wat::parse_str on preemption yield component"))
}

/// Phase 6.10 D1 Session 3 — preemption trap fixture. A
/// component whose exported `trap` fn calls its yield-import
/// once then executes `unreachable`. Used to validate that a
/// non-preemption trap surfaces as
/// `PreemptionOutcome::Trapped(err)` rather than `Preempted`.
pub fn preemption_trap_component() -> Bytes {
    let wat = r#"
        (component
          (import "demo:yield/hook" (instance $hook
            (export "yield" (func))))
          (core module $m
            (import "demo:yield/hook" "yield" (func $yield))
            (func (export "trap")
              (call $yield)
              unreachable))
          (core func $yield_lowered (canon lower (func $hook "yield")))
          (core instance $mi (instantiate $m
            (with "demo:yield/hook" (instance
              (export "yield" (func $yield_lowered))))))
          (func (export "trap") (canon lift (core func $mi "trap"))))
    "#;
    Bytes::from(wat::parse_str(wat).expect("wat::parse_str on preemption trap component"))
}
