;; env_adapter.wat — ADR-008 §Deferred follow-on (Task 45)
;;
;; Hand-written wasm core module fed to `wasm-tools component new` via
;; `--adapt env=env_adapter.wasm` to satisfy the raw `env.host_*` (and
;; `env.wasmcm_host_call`) imports on the runtime-guest core module.
;; With this adapter in place, `wasm-tools component new` completes on
;; the runtime-guest blob and emits the componentized artifact the
;; JVM (Endive), Rust (wasmtime), and Node (wit-js-bindgen) lanes
;; consume via the `wasmos:host/embedder-api@0.1.0` WIT surface.
;;
;; # What each function does — Task 45 update
;;
;; Every export is now a **pass-through** to `wasmos:host/transport@0.1.0`
;; (per `wit/wasmos-host/transport.wit`, the WIT-canonical expression of
;; the runtime-guest's raw C-ABI primitive surface). Task 37 shipped
;; these as `unreachable` stubs; Task 45 wires the WIT interface as
;; component-level imports so any embedder (wasmtime on Rust, Endive on
;; JVM, wit-js-bindgen on Node) implements the transport surface once
;; and the componentized runtime-guest can execute end-to-end.
;;
;; # Signatures
;;
;; Exact signatures match the extern "C" block in
;; `crates/wasmcm-runtime-guest/src/host_imports.rs` AND
;; `wit/wasmos-host/transport.wit`. WIT names use kebab-case
;; (`host-compile`); the wasm-level import string keeps that shape
;; because wit-component canonicalizes WIT names verbatim into the
;; core-wasm import name. The `env.host_*` exports use snake_case to
;; match the raw extern block on the guest side.
;;
;; # Semantic ceiling — ADR-010 Phase 1 partial resolution
;;
;; ADR-010 (accepted 2026-07-24) picks Option A / phased migration:
;; reshape the transport surface onto the Canonical-ABI-native shape
;; over three phases. Phase 1 (the "sneaky path") lands the seven
;; primitives whose current signatures are already memory-safe —
;; `host_engine_capabilities`, `host_func_type_size`,
;; `host_memory_size_pages`, `host_table_size`, `host_global_type_of`,
;; `host_module_imports_count`, `host_module_exports_count`. The
;; pass-through shape below is unchanged (WIT is already CM-native
;; for these seven), so env_adapter itself needs no edits — the
;; Rust-lane `hosts/rust-cm/src/embedder.rs` now implements the
;; corresponding host-trait methods with real bodies instead of
;; TASK45_TRANSPORT_STUB traps.
;;
;; Phase 2 primitives (memory-touching — take `u32 ptr` args or write
;; through `out-err-ptr` / `out-ptr`) still surface as pass-throughs
;; here. The host trap tag (TASK45_TRANSPORT_STUB) still fires the
;; first time a Phase-2 primitive is invoked. Phase 2 lands when
;; env_adapter grows a `list<u8>` ↔ pointer-shape marshaling shim
;; (the two-memory bridging problem: env_adapter's own linear memory
;; and the runtime-guest's linear memory are separate module memories
;; after componentization).
;;
;; Phase 3 primitive (`wasmcm-host-call`) is the callback-driven
;; inverse direction; its natural resolution is to retire the
;; pointer-shape import in favour of the CM-native
;; `wasmos:host/embedder-callbacks.host-call` already implemented
;; by every embedder.
;;
;; # Determinism
;;
;; No data section, no memories, no globals, no start function — just
;; type-and-function declarations plus trivial local-forwarding bodies.
;; `wasm-tools parse env_adapter.wat` is byte-for-byte deterministic
;; across runs.

(module
  ;; -----------------------------------------------------------------
  ;; Imports — one row per WIT `host-*` primitive.
  ;; -----------------------------------------------------------------

  (import "wasmos:host/transport@0.1.0" "host-engine-capabilities"
    (func $ext_host_engine_capabilities (result i64)))

  (import "wasmos:host/transport@0.1.0" "host-compile"
    (func $ext_host_compile (param i32 i32 i32) (result i64)))
  (import "wasmos:host/transport@0.1.0" "host-instantiate"
    (func $ext_host_instantiate (param i64 i32 i32 i32) (result i64)))
  (import "wasmos:host/transport@0.1.0" "host-instantiate-with-imports"
    (func $ext_host_instantiate_with_imports (param i64 i32 i32 i32) (result i64)))
  (import "wasmos:host/transport@0.1.0" "host-instance-export-func"
    (func $ext_host_instance_export_func (param i64 i32 i32 i32) (result i64)))
  (import "wasmos:host/transport@0.1.0" "host-instance-export-memory"
    (func $ext_host_instance_export_memory (param i64 i32 i32 i32) (result i64)))
  (import "wasmos:host/transport@0.1.0" "host-instance-export-table"
    (func $ext_host_instance_export_table (param i64 i32 i32 i32) (result i64)))
  (import "wasmos:host/transport@0.1.0" "host-instance-export-global"
    (func $ext_host_instance_export_global (param i64 i32 i32 i32) (result i64)))

  (import "wasmos:host/transport@0.1.0" "host-func-type-of"
    (func $ext_host_func_type_of (param i64 i32 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-func-type-size"
    (func $ext_host_func_type_size (param i64) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-call"
    (func $ext_host_call (param i64 i32 i32 i32 i32 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-create-host-func"
    (func $ext_host_create_host_func (param i64 i32 i32 i32) (result i64)))

  (import "wasmos:host/transport@0.1.0" "host-memory-type-of"
    (func $ext_host_memory_type_of (param i64 i32)))
  (import "wasmos:host/transport@0.1.0" "host-memory-size-pages"
    (func $ext_host_memory_size_pages (param i64) (result i64)))
  (import "wasmos:host/transport@0.1.0" "host-memory-grow"
    (func $ext_host_memory_grow (param i64 i64 i32) (result i64)))
  (import "wasmos:host/transport@0.1.0" "host-memory-read"
    (func $ext_host_memory_read (param i64 i64 i64 i32 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-memory-write"
    (func $ext_host_memory_write (param i64 i64 i32 i64 i32) (result i32)))

  (import "wasmos:host/transport@0.1.0" "host-memory-read-u8"
    (func $ext_host_memory_read_u8 (param i64 i64 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-memory-read-u16"
    (func $ext_host_memory_read_u16 (param i64 i64 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-memory-read-u32"
    (func $ext_host_memory_read_u32 (param i64 i64 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-memory-read-u64"
    (func $ext_host_memory_read_u64 (param i64 i64 i32) (result i64)))
  (import "wasmos:host/transport@0.1.0" "host-memory-read-f32"
    (func $ext_host_memory_read_f32 (param i64 i64 i32) (result f32)))
  (import "wasmos:host/transport@0.1.0" "host-memory-read-f64"
    (func $ext_host_memory_read_f64 (param i64 i64 i32) (result f64)))

  (import "wasmos:host/transport@0.1.0" "host-memory-write-u8"
    (func $ext_host_memory_write_u8 (param i64 i64 i32 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-memory-write-u16"
    (func $ext_host_memory_write_u16 (param i64 i64 i32 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-memory-write-u32"
    (func $ext_host_memory_write_u32 (param i64 i64 i32 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-memory-write-u64"
    (func $ext_host_memory_write_u64 (param i64 i64 i64 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-memory-write-f32"
    (func $ext_host_memory_write_f32 (param i64 i64 f32 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-memory-write-f64"
    (func $ext_host_memory_write_f64 (param i64 i64 f64 i32) (result i32)))

  (import "wasmos:host/transport@0.1.0" "host-table-type-of"
    (func $ext_host_table_type_of (param i64 i32)))
  (import "wasmos:host/transport@0.1.0" "host-table-size"
    (func $ext_host_table_size (param i64) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-table-grow"
    (func $ext_host_table_grow (param i64 i32 i32 i64 i64 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-table-get"
    (func $ext_host_table_get (param i64 i32 i32 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-table-set"
    (func $ext_host_table_set (param i64 i32 i32 i64 i64 i32) (result i32)))

  (import "wasmos:host/transport@0.1.0" "host-global-type-of"
    (func $ext_host_global_type_of (param i64) (result i64)))
  (import "wasmos:host/transport@0.1.0" "host-global-get"
    (func $ext_host_global_get (param i64 i32)))
  (import "wasmos:host/transport@0.1.0" "host-global-set"
    (func $ext_host_global_set (param i64 i32 i64 i64 i32) (result i32)))

  (import "wasmos:host/transport@0.1.0" "host-release-module"
    (func $ext_host_release_module (param i64 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-release-instance"
    (func $ext_host_release_instance (param i64 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-release-func"
    (func $ext_host_release_func (param i64 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-release-memory"
    (func $ext_host_release_memory (param i64 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-release-table"
    (func $ext_host_release_table (param i64 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-release-global"
    (func $ext_host_release_global (param i64 i32) (result i32)))

  (import "wasmos:host/transport@0.1.0" "host-module-imports-count"
    (func $ext_host_module_imports_count (param i64) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-module-exports-count"
    (func $ext_host_module_exports_count (param i64) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-module-import-at"
    (func $ext_host_module_import_at (param i64 i32 i32 i32) (result i32)))
  (import "wasmos:host/transport@0.1.0" "host-module-export-at"
    (func $ext_host_module_export_at (param i64 i32 i32 i32) (result i32)))

  (import "wasmos:host/transport@0.1.0" "wasmcm-host-call"
    (func $ext_wasmcm_host_call (param i32 i32 i32 i32 i32 i32 i32) (result i32)))

  ;; -----------------------------------------------------------------
  ;; Exports — one row per raw `env.host_*` name the runtime-guest
  ;; declares in `host_imports.rs`. Each body forwards its parameters
  ;; verbatim to the matching WIT import above.
  ;; -----------------------------------------------------------------

  (func (export "host_engine_capabilities") (result i64)
    call $ext_host_engine_capabilities)

  (func (export "host_compile") (param i32 i32 i32) (result i64)
    local.get 0
    local.get 1
    local.get 2
    call $ext_host_compile)
  (func (export "host_instantiate") (param i64 i32 i32 i32) (result i64)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_instantiate)
  (func (export "host_instantiate_with_imports") (param i64 i32 i32 i32) (result i64)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_instantiate_with_imports)
  (func (export "host_instance_export_func") (param i64 i32 i32 i32) (result i64)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_instance_export_func)
  (func (export "host_instance_export_memory") (param i64 i32 i32 i32) (result i64)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_instance_export_memory)
  (func (export "host_instance_export_table") (param i64 i32 i32 i32) (result i64)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_instance_export_table)
  (func (export "host_instance_export_global") (param i64 i32 i32 i32) (result i64)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_instance_export_global)

  (func (export "host_func_type_of") (param i64 i32 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    call $ext_host_func_type_of)
  (func (export "host_func_type_size") (param i64) (result i32)
    local.get 0
    call $ext_host_func_type_size)
  (func (export "host_call") (param i64 i32 i32 i32 i32 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    local.get 4
    local.get 5
    call $ext_host_call)
  (func (export "host_create_host_func") (param i64 i32 i32 i32) (result i64)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_create_host_func)

  (func (export "host_memory_type_of") (param i64 i32)
    local.get 0
    local.get 1
    call $ext_host_memory_type_of)
  (func (export "host_memory_size_pages") (param i64) (result i64)
    local.get 0
    call $ext_host_memory_size_pages)
  (func (export "host_memory_grow") (param i64 i64 i32) (result i64)
    local.get 0
    local.get 1
    local.get 2
    call $ext_host_memory_grow)
  (func (export "host_memory_read") (param i64 i64 i64 i32 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    local.get 4
    call $ext_host_memory_read)
  (func (export "host_memory_write") (param i64 i64 i32 i64 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    local.get 4
    call $ext_host_memory_write)

  (func (export "host_memory_read_u8") (param i64 i64 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    call $ext_host_memory_read_u8)
  (func (export "host_memory_read_u16") (param i64 i64 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    call $ext_host_memory_read_u16)
  (func (export "host_memory_read_u32") (param i64 i64 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    call $ext_host_memory_read_u32)
  (func (export "host_memory_read_u64") (param i64 i64 i32) (result i64)
    local.get 0
    local.get 1
    local.get 2
    call $ext_host_memory_read_u64)
  (func (export "host_memory_read_f32") (param i64 i64 i32) (result f32)
    local.get 0
    local.get 1
    local.get 2
    call $ext_host_memory_read_f32)
  (func (export "host_memory_read_f64") (param i64 i64 i32) (result f64)
    local.get 0
    local.get 1
    local.get 2
    call $ext_host_memory_read_f64)

  (func (export "host_memory_write_u8") (param i64 i64 i32 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_memory_write_u8)
  (func (export "host_memory_write_u16") (param i64 i64 i32 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_memory_write_u16)
  (func (export "host_memory_write_u32") (param i64 i64 i32 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_memory_write_u32)
  (func (export "host_memory_write_u64") (param i64 i64 i64 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_memory_write_u64)
  (func (export "host_memory_write_f32") (param i64 i64 f32 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_memory_write_f32)
  (func (export "host_memory_write_f64") (param i64 i64 f64 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_memory_write_f64)

  (func (export "host_table_type_of") (param i64 i32)
    local.get 0
    local.get 1
    call $ext_host_table_type_of)
  (func (export "host_table_size") (param i64) (result i32)
    local.get 0
    call $ext_host_table_size)
  (func (export "host_table_grow") (param i64 i32 i32 i64 i64 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    local.get 4
    local.get 5
    call $ext_host_table_grow)
  (func (export "host_table_get") (param i64 i32 i32 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_table_get)
  (func (export "host_table_set") (param i64 i32 i32 i64 i64 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    local.get 4
    local.get 5
    call $ext_host_table_set)

  (func (export "host_global_type_of") (param i64) (result i64)
    local.get 0
    call $ext_host_global_type_of)
  (func (export "host_global_get") (param i64 i32)
    local.get 0
    local.get 1
    call $ext_host_global_get)
  (func (export "host_global_set") (param i64 i32 i64 i64 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    local.get 4
    call $ext_host_global_set)

  (func (export "host_release_module") (param i64 i32) (result i32)
    local.get 0
    local.get 1
    call $ext_host_release_module)
  (func (export "host_release_instance") (param i64 i32) (result i32)
    local.get 0
    local.get 1
    call $ext_host_release_instance)
  (func (export "host_release_func") (param i64 i32) (result i32)
    local.get 0
    local.get 1
    call $ext_host_release_func)
  (func (export "host_release_memory") (param i64 i32) (result i32)
    local.get 0
    local.get 1
    call $ext_host_release_memory)
  (func (export "host_release_table") (param i64 i32) (result i32)
    local.get 0
    local.get 1
    call $ext_host_release_table)
  (func (export "host_release_global") (param i64 i32) (result i32)
    local.get 0
    local.get 1
    call $ext_host_release_global)

  (func (export "host_module_imports_count") (param i64) (result i32)
    local.get 0
    call $ext_host_module_imports_count)
  (func (export "host_module_exports_count") (param i64) (result i32)
    local.get 0
    call $ext_host_module_exports_count)
  (func (export "host_module_import_at") (param i64 i32 i32 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_module_import_at)
  (func (export "host_module_export_at") (param i64 i32 i32 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $ext_host_module_export_at)

  ;; -----------------------------------------------------------------
  ;; Wall 2: host-provider callback dispatch (inverse direction).
  ;; -----------------------------------------------------------------
  (func (export "wasmcm_host_call")
        (param i32 i32 i32 i32 i32 i32 i32) (result i32)
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    local.get 4
    local.get 5
    local.get 6
    call $ext_wasmcm_host_call)
)
