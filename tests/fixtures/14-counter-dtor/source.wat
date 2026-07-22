;; 14-counter-dtor — same shape as 12-counter-resource but the
;; resource type carries an explicit `(dtor F)`. Used by the
;; M6 cross-component tests to prove automatic dtor invocation
;; on `RuntimeInstance::drop_resource`.
;;
;; Guest core module owns the counter slots in linear memory (same
;; layout as 12-counter-resource) and exposes a `counter-dtor`
;; core func that BUMPS a "dtor-called" counter kept at address 4092
;; (slot 1023 * 4 = 4092 = end of first page - 4 bytes).
;;
;; The wasmcm-runtime harness reads that address after a
;; `drop_resource` call and asserts the counter was incremented,
;; which proves the dtor fired between "handle drops" and "slot
;; reclaims".
(component
  (core module $m
    (memory (export "mem") 1)

    ;; counter-new(initial) -> slot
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

    ;; counter-inc(slot)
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

    ;; counter-val(slot) -> u32
    (func (export "counter-val") (param $slot i32) (result i32)
      i32.const 4
      local.get $slot
      i32.const 4
      i32.mul
      i32.add
      i32.load)

    ;; counter-dtor(slot) — invoked automatically by the runtime
    ;; when a `resource.drop` fires. Bumps the "dtor invocation
    ;; count" cell at address 4092. The rep (slot) is available
    ;; on the stack if a future test wants to reject specific
    ;; slot ordinals, but this fixture just counts.
    (func (export "counter-dtor") (param $slot i32)
      i32.const 4092
      i32.const 4092
      i32.load
      i32.const 1
      i32.add
      i32.store)

    ;; dtor-count() -> u32 — exposed so the host can observe how
    ;; many times counter-dtor has fired. Lift-only export on the
    ;; component side lets the M6 test assert the observed value.
    (func (export "dtor-count") (result i32)
      i32.const 4092
      i32.load)
  )

  (core instance $inst (instantiate $m))

  ;; Resource with a destructor. `dtor` names a core func in the
  ;; component's core-func space; we alias the guest's counter-dtor
  ;; export up first so it lands in that space.
  (alias core export $inst "counter-dtor" (core func $dtor))
  (type $counter (resource (rep i32) (dtor (func $dtor))))

  (export $counter-ex "counter" (type $counter))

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

  (func (export "dtor-count")
    (result u32)
    (canon lift (core func $inst "dtor-count")))
)
