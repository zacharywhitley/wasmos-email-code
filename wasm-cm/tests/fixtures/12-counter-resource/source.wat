;; 12-counter-resource — one resource type end-to-end.
;;
;; Exercises the M6 baseline:
;;   * one component-defined resource `counter (rep i32)`
;;   * three canon-lifted methods on the resource
;;
;; The core module keeps every counter's live value in its own linear
;; memory. The i32 the guest calls "rep" is a slot index into that
;; memory: slot 0 is the free-slot cursor, slot N (N>=1) is a counter.
;; The runtime layers a `ResourceTable` on top: each host-visible
;; `own<counter>` handle wraps a slot index, and the runtime
;; translates handle <-> rep at the canon boundary.
;;
;; NOTE: the guest does NOT import canon `resource.new` / `.rep` /
;; `.drop` here. The M6 wiring runs the handle <-> rep translation
;; inside the runtime's canon lift/lower, which keeps the fixture
;; small enough to author by hand while still driving every table
;; operation. The full spec path — guest imports canon builtins as
;; core funcs — lands with the M7 cross-component transfer work.
(component
  (core module $m
    (memory (export "mem") 1)

    ;; counter-new(initial) -> slot
    ;;   * slot = *(u32 at offset 0)
    ;;   * memory[4 + slot*4] = initial
    ;;   * bump the cursor
    ;;   * return slot
    (func (export "counter-new") (param $initial i32) (result i32)
      (local $slot i32)
      (local $addr i32)
      i32.const 0
      i32.load
      local.set $slot
      i32.const 4
      local.get $slot
      i32.const 4
      i32.mul
      i32.add
      local.set $addr
      local.get $addr
      local.get $initial
      i32.store
      i32.const 0
      local.get $slot
      i32.const 1
      i32.add
      i32.store
      local.get $slot)

    ;; counter-inc(slot) - memory[4 + slot*4] += 1
    (func (export "counter-inc") (param $slot i32)
      (local $addr i32)
      i32.const 4
      local.get $slot
      i32.const 4
      i32.mul
      i32.add
      local.set $addr
      local.get $addr
      local.get $addr
      i32.load
      i32.const 1
      i32.add
      i32.store)

    ;; counter-val(slot) -> memory[4 + slot*4]
    (func (export "counter-val") (param $slot i32) (result i32)
      i32.const 4
      local.get $slot
      i32.const 4
      i32.mul
      i32.add
      i32.load)
  )

  (core instance $inst (instantiate $m))

  (type $counter (resource (rep i32)))

  ;; The resource itself has to be exported (by name) BEFORE the
  ;; method / constructor exports reference it — otherwise a
  ;; component export whose type quotes `borrow<counter>` fails the
  ;; wasmparser "all valtypes referenced by an export must
  ;; themselves be exported" rule. Aliased through a new typeidx
  ;; so the export sits on the correct sort.
  (export $counter-ex "counter" (type $counter))

  ;; The `[constructor]resource` / `[method]resource.op` naming is
  ;; the CM export convention: it teaches the validator that a
  ;; borrow<T> may appear as a method's self parameter, which is
  ;; otherwise rejected on a bare component-level export.
  (func (export "[constructor]counter")
    (param "initial" u32)
    (result (own $counter-ex))
    (canon lift (core func $inst "counter-new")))

  (func (export "[method]counter.increment")
    (param "self" (borrow $counter-ex))
    (canon lift (core func $inst "counter-inc")))

  (func (export "[method]counter.value")
    (param "self" (borrow $counter-ex))
    (result u32)
    (canon lift (core func $inst "counter-val")))
)
