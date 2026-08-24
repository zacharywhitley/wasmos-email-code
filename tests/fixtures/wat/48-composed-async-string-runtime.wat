;; Fixture 48-composed-async-string-runtime — functional companion to
;; 48-composed-async-string.wat and the string-payload sibling of the
;; 46/47 -runtime POD-aggregate pair. Same nested-component topology
;; (producer + consumer), same P3 async lift signature but with a
;; pointer-carrying string payload:
;;   `produce: async func() -> future<string>`
;; The core-module bodies actually invoke the P3 canonical intrinsics
;; ([task-return], [future.new], [future.write]) so the emitted .mjs's
;; do-work() resolves with a concrete UTF-8 payload rather than
;; deadlocking at `await t.returnPromise` the way the stub-body sibling
;; 48-composed-async-string.wat does.
;;
;; DESIGN. Authored per
;;   docs/design-async-phase-c8-stacking-a-pod-aggregate-runtime.md §Follow-up (C8-stacking-c)
;;   docs/design-async-phase-c8-wasmtime-round-trip.md §C8-stacking-b/c
;;   docs/design-async-phase-c8-emit-fixup.md §C8-stacking-b (`_copyString`)
;; layering on the imported-memory pattern rationale from
;;   docs/design-async-phase-c8-stacking-a-pod-aggregate-runtime.md.
;;
;; PAYLOAD SHAPE. `future<string>` carries a canonical `(ptr, len)`
;; header (8 bytes, align 4) at the `[future.write]` scratch slot. The
;; body bytes live in a SEPARATE allocation (the string body) — the
;; pump's `elemDesc.copyCross = _copyString(...)` closure reads
;; `(ptr, len)` from the source-scope scratch, allocates a fresh body
;; slot in the destination-scope's memory via `dstRealloc`, memcpys the
;; UTF-8 bytes across, and writes the new `(ptr, len)` into the
;; destination-scope scratch. This is the C6j pointer-carrying-payload
;; contract that no other runtime fixture exercises end-to-end.
;;
;; PAYLOAD VALUE. Producer writes the UTF-8 body "hello" (5 bytes) at
;; a dedicated body slot, then patches the 8-byte header at scratch to
;; `(body, 5)`; consumer's do-work forwards the future handle unchanged;
;; Node driver asserts the resolved payload equals `"hello"` and prints
;; `ROUNDTRIP_OK hello`.
;;
;; Imported-memory pattern (per C8-wat-fixup): identical to
;; 45/46/47-runtime's structure — each nested component instantiates a
;; $..._mem_host core module FIRST; its memory is aliased at
;; outer-component scope BEFORE canon aliases declare their
;; (memory ...) option; the main core module IMPORTS that memory.
;; Rationale: docs/design-async-phase-c8-wat-fixup.md §Q2.
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/48-composed-async-string-runtime.wat \
;;     -o tests/fixtures/wasm/48-composed-async-string-runtime.wasm
(component
  (component $producer
    (type $fut_str (future string))
    (type $produce_ty (func async (result $fut_str)))

    ;; Memory-host module — instantiated FIRST so its memory is visible
    ;; to canon-alias (memory ...) options BEFORE main-module instantiate.
    (core module $prod_mem_host (memory (export "memory") 1))
    (core instance $prod_mem_i (instantiate $prod_mem_host))
    (alias core export $prod_mem_i "memory" (core memory $prod_mem))

    ;; Canon aliases — all three intrinsics bind to $prod_mem.
    ;; The (memory ...) on task.return is functionally benign for the
    ;; single-handle-arg shape (its param IS the u32 readable-future
    ;; handle; no memory dereference), but retained for consistency.
    ;; future.new's (memory ...) is likewise not consulted for the
    ;; i64-packed allocation return, but consistent binding keeps the
    ;; canon-lower emitter's "memory index equals main memory" invariant.
    (core func $canon_future_new   (canon future.new $fut_str))
    (core func $canon_task_return
      (canon task.return (result u32) (memory $prod_mem)))
    ;; future.write reads the (ptr, len) header at the scratch pointer,
    ;; so it MUST bind to the same memory the guest wrote the header to.
    (core func $canon_future_write
      (canon future.write $fut_str async (memory $prod_mem)))

    (core module $prod_mod
      ;; Import memory from the outer memory-host — the guest AND the
      ;; canonical-intrinsic reads share one page.
      (import "mem" "memory" (memory 1))
      (import "" "[task-return]"  (func $task_return  (param i32)))
      (import "" "[future.new]"   (func $future_new   (result i64)))
      (import "" "[future.write]" (func $future_write (param i32 i32) (result i32)))

      ;; realloc — trivial bump allocator with two fixed slots:
      ;;   scratch header (8 bytes, align 4) at offset 16
      ;;   string body   (>= 8 bytes)          at offset 32
      ;; The producer only allocates twice: once for the 8-byte header,
      ;; once for the 5-byte "hello" body. Fixed offsets keep the WAT
      ;; readable and dodge state-tracking across calls.
      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
        (local $size i32)
        local.get 2   ;; align param — unused; always 1 or 4 here
        drop
        local.get 3
        local.set $size
        ;; size==5 => body slot (offset 32); anything else => header slot (16).
        local.get $size
        i32.const 5
        i32.eq
        if (result i32)
          i32.const 32
        else
          i32.const 16
        end)

      (func $produce (export "produce") (result i32)
        (local $packed i64) (local $writable i32) (local $readable i32)
        (local $header i32) (local $body i32)

        ;; header = cabi_realloc(0, 0, 4, 8) — 8-byte (ptr, len) slot.
        i32.const 0 i32.const 0 i32.const 4 i32.const 8
        call $realloc
        local.set $header

        ;; body = cabi_realloc(0, 0, 1, 5) — 5 UTF-8 bytes for "hello".
        i32.const 0 i32.const 0 i32.const 1 i32.const 5
        call $realloc
        local.set $body

        ;; memory[body + 0..5] = "hello" (0x68 0x65 0x6C 0x6C 0x6F)
        local.get $body
        i32.const 0x68              ;; 'h'
        i32.store8
        local.get $body i32.const 1 i32.add
        i32.const 0x65              ;; 'e'
        i32.store8
        local.get $body i32.const 2 i32.add
        i32.const 0x6C              ;; 'l'
        i32.store8
        local.get $body i32.const 3 i32.add
        i32.const 0x6C              ;; 'l'
        i32.store8
        local.get $body i32.const 4 i32.add
        i32.const 0x6F              ;; 'o'
        i32.store8

        ;; memory[header + 0] = body (ptr)
        local.get $header
        local.get $body
        i32.store

        ;; memory[header + 4] = 5 (len)
        local.get $header
        i32.const 4
        i32.add
        i32.const 5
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

        ;; [future.write](writable, header) — deliver the 8-byte header.
        local.get $writable
        local.get $header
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
  (instance $prod_inst (instantiate $producer))

  (component $consumer
    (type $fut_str (future string))
    (type $produce_ty (func async (result $fut_str)))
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
      ;; String payload allocates SEPARATE slots for (a) the readable-
      ;; future handle scratch from canon.lower(async), (b) the
      ;; destination scheduler's pump-side scratch for the future's
      ;; per-element header, (c) `_copyString`'s fresh body allocation,
      ;; and (d) `_liftFuture`'s bridged-endpoint fallback scratch.
      ;; A degenerate `return 16` realloc collides all four at offset
      ;; 16 and the lifted body reads its own header bytes. Sibling
      ;; POD fixtures (46 / 47 -runtime) survive with a fixed realloc
      ;; because the payload is memcpy-safe (no ptr indirection);
      ;; fixup-9's String activation is the first fixture where the
      ;; deserialize path actually follows a pointer out of the header.
      ;; Bump pointer lives at memory[0..4], starts at 16 so the low
      ;; page stays available for the counter itself. Advance by
      ;; `size` bytes (no alignment fixup — every allocation in this
      ;; fixture is at least 4-aligned by construction).
      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
        (local $p i32)
        ;; p = memory[0..4] as u32
        i32.const 0
        i32.load
        local.tee $p
        ;; if p == 0, initialize bump pointer to 16 so the counter slot
        ;; stays untouched.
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
      ;; pump (_bridgeEndpoint) copies the string payload across memories
      ;; via elemDesc.copyCross = (srcMem, srcOff, dstMem, dstOff,
      ;; srcRealloc, dstRealloc) => _copyString(srcMem, srcOff, dstMem,
      ;; dstOff, dstRealloc). The (ptr, len) header is patched in the
      ;; destination scratch; the body bytes are copied into a fresh
      ;; dstRealloc allocation. See runtime helper `_copyString` at
      ;; JS_RUNTIME §Phase C C6j.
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
      (with "prod" (instance $prod_inst))))
  (alias export $cons_inst "do-work" (func $root_do_work))
  (export "do-work" (func $root_do_work))
)
