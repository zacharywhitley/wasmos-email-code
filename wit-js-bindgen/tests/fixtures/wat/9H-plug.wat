;; Phase 2ℓ.12 V7 — plug component core module emulating wit-bindgen
;; 0.36+'s *rep-as-handle* convention for exported resources.
;;
;; The distinguishing marker: this module imports `[resource-new]cell`
;; and `[resource-drop]cell` from the `[export]local:sock/iface-a`
;; runtime namespace BUT does NOT import `[resource-rep]cell` — the
;; compiled export code dereferences the incoming handle directly as
;; the rep pointer, so the runtime `resource_rep` lookup is never
;; called. wit-bindgen-rust v0.36.0 (src/interface.rs:207-248) exhibits
;; exactly this pattern for exported resources.
;;
;; Constructor (`[constructor]cell(init)`) allocates 4 bytes for the
;; rep, writes `init` into them, calls the runtime's [resource-new]
;; with the rep pointer, and returns the resulting handle. Under
;; wit-js-bindgen's runtime `[resource-new] = _rscTableCreateOwn(tbl,
;; rep)` so the returned handle is a JS-side slot index (a small
;; integer like 1 or 2), NOT the rep pointer. That's the wire
;; representation the JS caller sees.
;;
;; Method (`[method]cell.peek(handle)`) dereferences the incoming
;; handle as a rep pointer (`i32.load`) and returns its u32 payload.
;; This is where the rep-as-handle assumption manifests: the caller
;; must pass the rep pointer, not the slot index.
;;
;; Before Phase 2ℓ.12 V7 the sig-typed cross-scope trampoline emitted
;; `_translateHandle(0, 0, handle, borrow)` which re-minted a fresh
;; slot index in the target-scope table. The shim's method then
;; dereferenced that slot index (a small integer) as a pointer →
;; garbage. Phase 2ℓ.12 V7 detects the rep-as-handle pattern and emits
;; `_lookupRep(handle)` instead — reverses the JS-side
;; `_rscTableCreateOwn` to recover the raw rep pointer.
(module
  (import "[export]local:sock/iface-a" "[resource-new]cell"
    (func $rn_cell (param i32) (result i32)))
  (import "[export]local:sock/iface-a" "[resource-drop]cell"
    (func $rd_cell (param i32)))
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 1024))
  (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $heap))
    (local.set $p
      (i32.and
        (i32.add
          (local.get $p)
          (i32.sub (local.get 2) (i32.const 1)))
        (i32.sub (i32.const 0) (local.get 2))))
    (global.set $heap (i32.add (local.get $p) (local.get 3)))
    (local.get $p))

  ;; [constructor]cell(init) -> handle
  ;; Allocate 4-byte rep, write init, call [resource-new](rep), return
  ;; the resulting handle (slot index under wit-js-bindgen's runtime).
  (func (export "local:sock/iface-a#[constructor]cell")
        (param i32) (result i32)
    (local $rep i32)
    (local.set $rep
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 4) (i32.const 4)))
    (i32.store (local.get $rep) (local.get 0))
    (call $rn_cell (local.get $rep)))

  ;; [method]cell.peek(handle) -> u32
  ;; Rep-as-handle: dereference the handle as a rep pointer directly.
  ;; Reads i32 at handle. Under the V7 fix the trampoline delivered
  ;; the rep pointer here, so this load returns the stored `init`
  ;; value. Pre-fix it delivered a slot index (a small int like 1 or
  ;; 2) and the load reads unmapped low memory (returns 0).
  (func (export "local:sock/iface-a#[method]cell.peek")
        (param i32) (result i32)
    (i32.load (local.get 0)))

  ;; [dtor]cell(rep)  — canonical resource-dtor signature: takes the
  ;; rep pointer (NOT the handle). No-op — the arena heap doesn't
  ;; individually free.
  (func (export "local:sock/iface-a#[dtor]cell") (param i32))
)
