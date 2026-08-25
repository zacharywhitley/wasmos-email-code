;; Fixture 49-composed-async-list-handle-string-runtime — functional
;; companion to 49-composed-async-list-handle-string.wat and the
;; list-of-handle-tuple sibling of 46-composed-async-record-pod-runtime
;; and 47-composed-async-record-12-runtime. Same nested-component
;; topology (producer + consumer, both importing an outer-scope T
;; resource), same P3 async lift signature but the core-module bodies
;; actually invoke the P3 canonical intrinsics ([task-return],
;; [future.new], [future.write]) so the emitted .mjs's do-work()
;; can resolve with a concrete list<tuple<own<T>, string>> payload
;; rather than deadlocking at `await t.returnPromise`.
;;
;; DESIGN. Authored per
;;   docs/design-async-phase-c8-wat-fixup.md §Follow-up (planned
;;   `49-composed-async-list-handle-string-runtime` line) layering on
;;   the imported-memory pattern rationale from
;;   docs/design-async-phase-c8-wat-fixup.md §Q2 and
;;   docs/design-async-phase-c8-runtime-fixup-1.md §Fence #1 (i64
;;   pack contract on [future.new] / [future.write] intrinsic
;;   dispatch).
;;
;; PAYLOAD LAYOUT. Uses `list<tuple<own<T>, string>>` matching the
;; base 49-composed-async-list-handle-string.wat surface exactly.
;; The transpiler resolves this to WitPrimType::ListOfHandleStringTuple
;; with per-element size 12 bytes (own<T> handle: 4 + string ptr: 4 +
;; string len: 4) at align 4, plus an outer 8-byte fat-pointer
;; (list ptr + list len) as the future payload proper. Producer
;; allocates:
;;   list_body   = realloc(0, 0, 4, 12)   -- one 12-byte element
;;   [list_body + 0]  = <handle=1>        -- placeholder own<T>
;;   [list_body + 4]  = <str_ptr>         -- filled from _writeString
;;   [list_body + 8]  = <str_len>
;;   list_header = realloc(0, 0, 4, 8)    -- the future payload
;;   [list_header + 0] = list_body
;;   [list_header + 4] = 1                -- one element
;; then [future.write](writable, list_header). Consumer's do-work
;; propagates the readable handle unchanged; the bridge pump
;; (_bridgeEndpoint) copies the 8-byte list header and cross-mints
;; the per-element handles + strings via
;; _copyListOfHandleStringTuple.
;;
;; SEMANTICS NOTE — the "runtime" suffix denotes intrinsic-dispatch
;; wiring for snapshot fidelity, NOT that this WAT round-trips end-
;; to-end under Node. Actual round-trip execution requires (a) a
;; live host-side T resource insertion via `_hostResources.insertT`
;; and (b) the bridge pump's list-of-handle-tuple cross-mint path
;; to survive; neither is exercised by `cargo test --lib`. The
;; snapshot ensures the emit path lays out every helper correctly.
;;
;; Imported-memory pattern (per C8-wat-fixup): identical to
;; 47-runtime's structure — each nested component instantiates a
;; $..._mem_host core module FIRST; its memory is aliased at
;; outer-component scope BEFORE canon aliases declare their
;; (memory ...) option; the main core module IMPORTS that memory.
;; Rationale: docs/design-async-phase-c8-wat-fixup.md §Q2.
;;
;; Outer-scope T import (per base 49 fixture): the transpiler doesn't
;; yet support exported resources, so `T` is imported at the outer
;; (root) component from a host interface; producer and consumer
;; both import T via `(sub resource)` satisfied with the outer's
;; imported T instance member.
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/49-composed-async-list-handle-string-runtime.wat \
;;     -o tests/fixtures/wasm/49-composed-async-list-handle-string-runtime.wasm
(component
  (import "root:iface/host" (instance $host_iface
    (export "T" (type (sub resource)))))
  (alias export $host_iface "T" (type $t))
  (type $tuple_hs_r (tuple (own $t) string))
  (type $list_hs_r  (list $tuple_hs_r))
  (type $fut_lhs_r  (future $list_hs_r))
  (type $produce_ty_r (func async (result $fut_lhs_r)))

  (component $producer
    (import "T" (type $t (sub resource)))
    (type $tuple_hs (tuple (own $t) string))
    (type $list_hs  (list $tuple_hs))
    (type $fut_lhs  (future $list_hs))
    (type $produce_ty (func async (result $fut_lhs)))

    ;; Memory-host module — instantiated FIRST so its memory is visible
    ;; to canon-alias (memory ...) options BEFORE main-module instantiate.
    (core module $prod_mem_host (memory (export "memory") 1))
    (core instance $prod_mem_i (instantiate $prod_mem_host))
    (alias core export $prod_mem_i "memory" (core memory $prod_mem))

    ;; Canon aliases — future.new/write bind to $prod_mem; task.return's
    ;; (memory ...) is functionally benign for the single-handle-arg
    ;; shape (its param IS the u32 readable-future handle; no memory
    ;; dereference), but retained for consistency.
    (core func $canon_future_new   (canon future.new $fut_lhs))
    (core func $canon_task_return
      (canon task.return (result u32) (memory $prod_mem)))
    (core func $canon_future_write
      (canon future.write $fut_lhs async (memory $prod_mem)))

    (core module $prod_mod
      ;; Import memory from the outer memory-host — the guest AND the
      ;; canonical-intrinsic reads share one page.
      (import "mem" "memory" (memory 1))
      (import "" "[task-return]"  (func $task_return  (param i32)))
      (import "" "[future.new]"   (func $future_new   (result i64)))
      (import "" "[future.write]" (func $future_write (param i32 i32) (result i32)))

      ;; Bump allocator — hands back 16 for the first call, 32 for the
      ;; second, etc. Sufficient for the produce body's three allocations
      ;; (list body 12B, list header 8B, string bytes 2B) inside 1 page.
      (global $bump (mut i32) (i32.const 16))
      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
        (local $p i32)
        global.get $bump
        local.tee $p
        ;; align_up($bump + size, 4) — always 4-align next slot.
        local.get 3
        i32.add
        i32.const 3
        i32.add
        i32.const -4
        i32.and
        global.set $bump
        local.get $p)

      ;; Pre-canned two-byte ASCII string "hi" laid out at data offset
      ;; 512 (well past the bump-allocator's slop). The producer copies
      ;; it into a bump-allocated slot so realloc-shape matches what a
      ;; real guest would emit; the bytes-at-fixed-offset avoid needing
      ;; a memcpy inside the WAT for a two-byte payload.
      (data (i32.const 512) "hi")

      (func $produce (export "produce") (result i32)
        (local $packed i64) (local $writable i32) (local $readable i32)
        (local $list_body i32) (local $list_header i32) (local $str_ptr i32)

        ;; list_body = realloc(0, 0, 4, 12) — one 12-byte tuple element
        i32.const 0 i32.const 0 i32.const 4 i32.const 12
        call $realloc
        local.set $list_body

        ;; str_ptr = realloc(0, 0, 1, 2) — 2-byte "hi" string body
        i32.const 0 i32.const 0 i32.const 1 i32.const 2
        call $realloc
        local.set $str_ptr

        ;; Copy the pre-canned "hi" (data offset 512) into str_ptr.
        local.get $str_ptr
        i32.const 512
        i32.load16_u
        i32.store16

        ;; [list_body + 0] = handle=1 (placeholder — host_iface's T
        ;; table is populated by `_hostResources.insertT` if the caller
        ;; ever round-trips this fixture; snapshot emit does not care).
        local.get $list_body
        i32.const 1
        i32.store

        ;; [list_body + 4] = str_ptr
        local.get $list_body
        i32.const 4
        i32.add
        local.get $str_ptr
        i32.store

        ;; [list_body + 8] = 2  (string length in bytes)
        local.get $list_body
        i32.const 8
        i32.add
        i32.const 2
        i32.store

        ;; list_header = realloc(0, 0, 4, 8) — the 8-byte future payload
        i32.const 0 i32.const 0 i32.const 4 i32.const 8
        call $realloc
        local.set $list_header

        ;; [list_header + 0] = list_body
        local.get $list_header
        local.get $list_body
        i32.store

        ;; [list_header + 4] = 1  (list length in elements)
        local.get $list_header
        i32.const 4
        i32.add
        i32.const 1
        i32.store

        ;; packed = [future.new]() — i64: writable<<32 | readable
        call $future_new
        local.tee $packed
        i32.wrap_i64
        local.set $readable
        local.get $packed
        i64.const 32
        i64.shr_u
        i32.wrap_i64
        local.set $writable

        ;; [future.write](writable, list_header) — deliver the list payload
        local.get $writable
        local.get $list_header
        call $future_write
        drop

        ;; [task-return](readable)
        local.get $readable
        call $task_return

        ;; CALLBACK_EXIT — synchronous task.return above.
        i32.const 0)

      (func $cb (export "cb") (param i32 i32 i32) (result i32)
        i32.const 0)
    )

    (core instance $prod_ci (instantiate $prod_mod
      (with "mem" (instance
        (export "memory" (memory $prod_mem))))
      (with "" (instance
        (export "[task-return]"  (func $canon_task_return))
        (export "[future.new]"   (func $canon_future_new))
        (export "[future.write]" (func $canon_future_write))))))

    (alias core export $prod_ci "produce"       (core func $produce))
    (alias core export $prod_ci "cb"            (core func $prod_cb))
    (alias core export $prod_ci "cabi_realloc"  (core func $prod_realloc))
    ;; NOTE: $prod_mem already at outer scope; do not re-alias from $prod_ci.

    (func $produce_l (type $produce_ty)
      (canon lift (core func $produce)
        (memory $prod_mem)
        (realloc (core func $prod_realloc))
        async
        (callback (core func $prod_cb))))
    (export "produce" (func $produce_l))
  )
  (instance $prod_inst (instantiate $producer (with "T" (type $t))))

  (component $consumer
    (import "T" (type $t (sub resource)))
    (type $tuple_hs (tuple (own $t) string))
    (type $list_hs  (list $tuple_hs))
    (type $fut_lhs  (future $list_hs))
    (type $produce_ty (func async (result $fut_lhs)))
    (import "prod" (instance $imp
      (export "produce" (func (type $produce_ty)))))
    (alias export $imp "produce" (func $import_produce))

    (core module $cons_mem_host (memory (export "memory") 1))
    (core instance $cons_mem_i (instantiate $cons_mem_host))
    (alias core export $cons_mem_i "memory" (core memory $cons_mem))

    (core func $lowered_produce
      (canon lower (func $import_produce) async (memory $cons_mem)))

    (core func $cons_canon_task_return
      (canon task.return (result u32) (memory $cons_mem)))

    (core module $cons_mod
      (import "mem" "memory" (memory 1))
      (import "cons_wire" "produce" (func $lowered_produce (param i32) (result i32)))
      (import "" "[task-return]"  (func $task_return  (param i32)))

      ;; Real bump allocator — the cross-scope bridge pump for a
      ;; list<tuple<own<T>, string>> payload allocates SEPARATE slots
      ;; for (a) the readable-future handle scratch from
      ;; canon.lower(async), (b) the destination scheduler's pump-
      ;; side scratch for the future's 8-byte list header,
      ;; (c) `_copyListOfHandleStringTuple`'s fresh 12-byte tuple
      ;; body allocation, (d) `_copyString`'s fresh body allocation
      ;; per per-element string, and (e) `_liftFuture`'s bridged-
      ;; endpoint fallback scratch. A degenerate `return 16` realloc
      ;; collides all five at offset 16 and the deserialize path
      ;; reads its own header/body bytes overwritten by aliasing.
      ;; Fixture 48-composed-async-string-runtime lands the same
      ;; pattern in its own consumer WAT for the same reason (fixup-9
      ;; §7 test plan). Bump pointer lives at memory[0..4], starts
      ;; at 16 so the low page stays available for the counter slot
      ;; itself. Advance by `size` bytes (no alignment fixup — every
      ;; allocation in this fixture is at least 4-aligned by
      ;; construction). Phase C C8-runtime-fixup-11 cascade-shakeout:
      ;; the degenerate realloc was inherited from the pre-fixup-9
      ;; fixture template; snapshot-only tests never surfaced it
      ;; because the emit path is realloc-value-agnostic. Round-trip
      ;; execution under fixup-11's driver surfaces the aliasing.
      ;; See docs/design-async-phase-c8-runtime-fixup-11.md §9 and
      ;; the fixup-9 sibling comment at 48-runtime.wat:219-234.
      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
        (local $p i32)
        ;; p = memory[0..4] as u32
        i32.const 0
        i32.load
        local.tee $p
        ;; if p == 0, initialize bump pointer to 16 so the counter
        ;; slot stays untouched.
        i32.eqz
        if
          i32.const 16
          local.set $p
        end
        ;; memory[0..4] = p + size
        i32.const 0
        local.get $p
        local.get 3
        i32.add
        i32.store
        ;; return p
        local.get $p)

      ;; do-work — propagate the producer's future handle. The bridge
      ;; pump (_bridgeEndpoint) copies the 8-byte list header + walks
      ;; the per-element (handle, string) tuples across memories via
      ;; _copyListOfHandleStringTuple (see src/marshal.rs).
      (func $do_work (export "do-work") (result i32)
        (local $scratch i32)
        i32.const 0 i32.const 0 i32.const 4 i32.const 4
        call $realloc
        local.set $scratch
        local.get $scratch
        call $lowered_produce
        drop
        ;; canon lower(async) wrote the readable-future handle at [scratch];
        ;; forward it via task-return.
        local.get $scratch
        i32.load
        call $task_return
        i32.const 0)

      (func $cb (export "cb") (param i32 i32 i32) (result i32) i32.const 0)
    )

    (core instance $cons_ci
      (instantiate $cons_mod
        (with "mem" (instance
          (export "memory" (memory $cons_mem))))
        (with "cons_wire" (instance
          (export "produce" (func $lowered_produce))))
        (with "" (instance
          (export "[task-return]" (func $cons_canon_task_return))))))

    (alias core export $cons_ci "do-work"       (core func $do_work))
    (alias core export $cons_ci "cb"            (core func $cons_cb))
    (alias core export $cons_ci "cabi_realloc"  (core func $cons_realloc))

    (func $do_work_l (type $produce_ty)
      (canon lift (core func $do_work)
        (memory $cons_mem)
        (realloc (core func $cons_realloc))
        async
        (callback (core func $cons_cb))))
    (export "do-work" (func $do_work_l))
  )
  (instance $cons_inst
    (instantiate $consumer
      (with "T" (type $t))
      (with "prod" (instance $prod_inst))))
  (alias export $cons_inst "do-work" (func $root_do_work))
  (export "do-work" (func $root_do_work) (func (type $produce_ty_r)))
)
