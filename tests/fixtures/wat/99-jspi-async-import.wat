;; Option E Phase 2k.2 — component fixture for the JSPI transpile
;; round-trip test.
;;
;; Structure (deliberately shaped like `81-host-imported.wat` so the
;; existing transpile-emitter path is exercised, with the sole
;; difference being that the import is opted into `--async-imports`):
;;
;;   - component-level import "async-double" — a sync-WIT func
;;     `(x: u32) -> u32`. When the transpile emitter is invoked with
;;     `--async-imports=async-double` the JS binding gets wrapped in
;;     `new WebAssembly.Suspending(async (...args) => { ... })`.
;;   - canon lower "async-double" → core func in a synthetic env
;;     instance.
;;   - core module `$app` imports env.async-double, calls it with the
;;     caller-supplied arg, returns whatever the JS side resolved to.
;;   - core module `$app` also exports a minimal bump-allocator
;;     `cabi_realloc` (PR3.5a) so the Asyncify runtime driver's
;;     `bindInstance` step can allocate its 16 KiB scratch stack for
;;     the non-JSPI fallback path exercised by tests/asyncify.rs.
;;   - component export "call" — canon lift of `$app`'s call func.
;;
;; The round-trip test in tests/transpile.rs:
;;   1. Transpiles this fixture with `--async-imports=async-double`,
;;   2. Verifies the emitted JS has the `WebAssembly.Suspending` wrap +
;;      the JSPI availability guard,
;;   3. Instantiates under Node with an async JS impl for async-double,
;;   4. Reaches the raw wasm `call` export via `_instances[0].call`,
;;      wraps it in `WebAssembly.promising`, invokes with x=21,
;;   5. Asserts the returned value is 42 (i.e. the async impl's
;;      microtask-tick + `x * 2` resolution suspended the wasm frame
;;      and its resolved value was lifted back through the transpile
;;      pipeline correctly).
(component
  (type $ad_ty (func (param "x" u32) (result u32)))
  (import "async-double" (func $ad_h (type $ad_ty)))
  (core func $ad_c (canon lower (func $ad_h)))
  (core instance $env_i (export "async-double" (func $ad_c)))
  (core module $app
    (import "env" "async-double" (func $ad (param i32) (result i32)))
    (memory (export "memory") 2)
    ;; Bump pointer starts at 1024 to reserve the low-address region
    ;; for any wasm-side scratch state that might be added later.
    (global $bump (mut i32) (i32.const 1024))
    (func $call (export "call") (param i32) (result i32)
      local.get 0
      call $ad
    )
    ;; Minimal cabi_realloc bump allocator — never frees, aligns the
    ;; returned pointer up to `align`, and grows memory in whole pages
    ;; when the bump crosses the current memory.size boundary. Enough
    ;; to satisfy the Asyncify driver's `bindInstance` scratch-stack
    ;; allocation without dragging in a real allocator.
    (func $cabi_realloc (export "cabi_realloc")
      (param $old_ptr i32) (param $old_size i32)
      (param $align i32) (param $new_size i32) (result i32)
      (local $ptr i32)
      (local $end i32)
      ;; ptr = ($bump + align-1) & ~(align-1)
      global.get $bump
      local.get $align
      i32.const 1
      i32.sub
      i32.add
      local.get $align
      i32.const 1
      i32.sub
      i32.const -1
      i32.xor
      i32.and
      local.tee $ptr
      local.get $new_size
      i32.add
      local.tee $end
      global.set $bump
      ;; if end > memory.size * 65536: grow by ceil((end - size*65536) / 65536) pages
      block $ok
        local.get $end
        memory.size
        i32.const 16
        i32.shl
        i32.le_u
        br_if $ok
        local.get $end
        memory.size
        i32.const 16
        i32.shl
        i32.sub
        i32.const 65535
        i32.add
        i32.const 16
        i32.shr_u
        memory.grow
        drop
      end
      local.get $ptr
    )
  )
  (core instance $app_i (instantiate $app
    (with "env" (instance $env_i))
  ))
  (alias core export $app_i "call" (core func $call))
  (alias core export $app_i "memory" (core memory $mem))
  (type $call_ty (func (param "x" u32) (result u32)))
  (func $call_l (type $call_ty) (canon lift (core func $call) (memory $mem)))
  (export "call" (func $call_l))
)
