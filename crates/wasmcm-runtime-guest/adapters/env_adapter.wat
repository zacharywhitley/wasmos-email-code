;; env_adapter.wat — ADR-008 §Deferred follow-on
;;
;; Hand-written wasm core module fed to `wasm-tools component new` via
;; `--adapt env=env_adapter.wasm` to satisfy the raw `env.host_*` (and
;; `env.wasmcm_host_call`) imports on the runtime-guest core module.
;; With this adapter in place, `wasm-tools component new` completes on
;; the runtime-guest blob and emits the componentized artifact the
;; JVM (Endive), Rust (wasmtime), and Node (wit-js-bindgen) lanes
;; consume via the `wasmos:host/embedder-api@0.1.0` WIT surface.
;;
;; # What each function does
;;
;; Every export is a trap (`unreachable`). The componentized blob's
;; WIT surface is currently the ADR-008 scaffold (Task 36) whose
;; resource methods are all TODO stubs except
;; `host-provider.constructor` — and that constructor's body reaches
;; `RuntimeState::register_host_provider`, which does not call any
;; `env.host_*` primitive. So no reachable code path from the
;; componentized surface fires the adapter's traps, and componentized
;; consumers can drive the current scaffold end-to-end.
;;
;; A future round replaces these traps with `wasmos:host/transport`
;; imports (per `wit/wasmos-host/transport.wit`) so the componentized
;; blob's WIT surface grows a real host-implemented transport interface
;; and the raw `env.host_*` block in `host_imports.rs` can be retired.
;; See ADR-008 §Deferred bullet "Whether embedder-callbacks.host-call
;; supersedes env.wasmcm_host_call in the componentized blob."
;;
;; # Signatures
;;
;; Exact signatures match the extern "C" block in
;; `crates/wasmcm-runtime-guest/src/host_imports.rs`. LTO stripping
;; on the release-profile guest blob currently keeps only 12 of the 47
;; declared imports actually reachable; the adapter exports all 47
;; anyway so a future guest-code change that lights up a previously
;; dead extern does not silently break `wasm-tools component new`.
;;
;; # Determinism
;;
;; No data section, no memories, no globals, no start function — just
;; type-and-function declarations. `wasm-tools parse env_adapter.wat`
;; is byte-for-byte deterministic across runs.

(module
  ;; -----------------------------------------------------------------
  ;; Capabilities.
  ;; -----------------------------------------------------------------
  (func (export "host_engine_capabilities") (result i64) unreachable)

  ;; -----------------------------------------------------------------
  ;; Modules / instances.
  ;; -----------------------------------------------------------------
  (func (export "host_compile")
        (param i32 i32 i32) (result i64) unreachable)
  (func (export "host_instantiate")
        (param i64 i32 i32 i32) (result i64) unreachable)
  (func (export "host_instantiate_with_imports")
        (param i64 i32 i32 i32) (result i64) unreachable)
  (func (export "host_instance_export_func")
        (param i64 i32 i32 i32) (result i64) unreachable)
  (func (export "host_instance_export_memory")
        (param i64 i32 i32 i32) (result i64) unreachable)
  (func (export "host_instance_export_table")
        (param i64 i32 i32 i32) (result i64) unreachable)
  (func (export "host_instance_export_global")
        (param i64 i32 i32 i32) (result i64) unreachable)

  ;; -----------------------------------------------------------------
  ;; Functions.
  ;; -----------------------------------------------------------------
  (func (export "host_func_type_of")
        (param i64 i32 i32) (result i32) unreachable)
  (func (export "host_func_type_size")
        (param i64) (result i32) unreachable)
  (func (export "host_call")
        (param i64 i32 i32 i32 i32 i32) (result i32) unreachable)
  (func (export "host_create_host_func")
        (param i64 i32 i32 i32) (result i64) unreachable)

  ;; -----------------------------------------------------------------
  ;; Memory.
  ;; -----------------------------------------------------------------
  (func (export "host_memory_type_of")
        (param i64 i32) unreachable)
  (func (export "host_memory_size_pages")
        (param i64) (result i64) unreachable)
  (func (export "host_memory_grow")
        (param i64 i64 i32) (result i64) unreachable)
  (func (export "host_memory_read")
        (param i64 i64 i64 i32 i32) (result i32) unreachable)
  (func (export "host_memory_write")
        (param i64 i64 i32 i64 i32) (result i32) unreachable)

  (func (export "host_memory_read_u8")
        (param i64 i64 i32) (result i32) unreachable)
  (func (export "host_memory_read_u16")
        (param i64 i64 i32) (result i32) unreachable)
  (func (export "host_memory_read_u32")
        (param i64 i64 i32) (result i32) unreachable)
  (func (export "host_memory_read_u64")
        (param i64 i64 i32) (result i64) unreachable)
  (func (export "host_memory_read_f32")
        (param i64 i64 i32) (result f32) unreachable)
  (func (export "host_memory_read_f64")
        (param i64 i64 i32) (result f64) unreachable)

  (func (export "host_memory_write_u8")
        (param i64 i64 i32 i32) (result i32) unreachable)
  (func (export "host_memory_write_u16")
        (param i64 i64 i32 i32) (result i32) unreachable)
  (func (export "host_memory_write_u32")
        (param i64 i64 i32 i32) (result i32) unreachable)
  (func (export "host_memory_write_u64")
        (param i64 i64 i64 i32) (result i32) unreachable)
  (func (export "host_memory_write_f32")
        (param i64 i64 f32 i32) (result i32) unreachable)
  (func (export "host_memory_write_f64")
        (param i64 i64 f64 i32) (result i32) unreachable)

  ;; -----------------------------------------------------------------
  ;; Tables.
  ;; -----------------------------------------------------------------
  (func (export "host_table_type_of")
        (param i64 i32) unreachable)
  (func (export "host_table_size")
        (param i64) (result i32) unreachable)
  (func (export "host_table_grow")
        (param i64 i32 i32 i64 i64 i32) (result i32) unreachable)
  (func (export "host_table_get")
        (param i64 i32 i32 i32) (result i32) unreachable)
  (func (export "host_table_set")
        (param i64 i32 i32 i64 i64 i32) (result i32) unreachable)

  ;; -----------------------------------------------------------------
  ;; Globals.
  ;; -----------------------------------------------------------------
  (func (export "host_global_type_of")
        (param i64) (result i64) unreachable)
  (func (export "host_global_get")
        (param i64 i32) unreachable)
  (func (export "host_global_set")
        (param i64 i32 i64 i64 i32) (result i32) unreachable)

  ;; -----------------------------------------------------------------
  ;; Resource release.
  ;; -----------------------------------------------------------------
  (func (export "host_release_module")
        (param i64 i32) (result i32) unreachable)
  (func (export "host_release_instance")
        (param i64 i32) (result i32) unreachable)
  (func (export "host_release_func")
        (param i64 i32) (result i32) unreachable)
  (func (export "host_release_memory")
        (param i64 i32) (result i32) unreachable)
  (func (export "host_release_table")
        (param i64 i32) (result i32) unreachable)
  (func (export "host_release_global")
        (param i64 i32) (result i32) unreachable)

  ;; -----------------------------------------------------------------
  ;; Module introspection.
  ;; -----------------------------------------------------------------
  (func (export "host_module_imports_count")
        (param i64) (result i32) unreachable)
  (func (export "host_module_exports_count")
        (param i64) (result i32) unreachable)
  (func (export "host_module_import_at")
        (param i64 i32 i32 i32) (result i32) unreachable)
  (func (export "host_module_export_at")
        (param i64 i32 i32 i32) (result i32) unreachable)

  ;; -----------------------------------------------------------------
  ;; Wall 2: host-provider callback dispatch (inverse direction).
  ;; -----------------------------------------------------------------
  (func (export "wasmcm_host_call")
        (param i32 i32 i32 i32 i32 i32 i32) (result i32) unreachable)
)
