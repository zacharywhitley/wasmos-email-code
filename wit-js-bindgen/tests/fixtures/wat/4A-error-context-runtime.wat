;; Fixture 4A-error-context-runtime — batch 20 dual-table-migration
;; end-to-end message-fidelity assertion. Single-component companion
;; to `44-error-context.wit` (which is WIT-only, snapshot-only). The
;; guest actually invokes the P3 canonical `[error-context.new]`
;; intrinsic so the emitted `.mjs`'s `try-error()` resolves with an
;; `ErrorContext` instance whose `.message` equals the guest-supplied
;; string — refuting the pre-migration soft fallback that returned a
;; synthetic hash-of-handle message on wrapper-side lift MISS.
;;
;; WHY THIS FIXTURE EXISTS. Batch 20 folded `_errCtxRefcountTable`
;; (JS_P3_WAITABLES, refcounted) into the unified `_errCtxTable`
;; (JS_RUNTIME, `{ instance, refcount }` slot shape) so wrapper-side
;; `_liftErrorContext(H)` resolves guest-produced handles to the
;; producer's `ErrorContext` instance rather than throwing on MISS and
;; falling back to a synthetic message. Pre-migration, fixture 44's
;; `try-parse` err arm demonstrably lifted every guest-produced
;; handle to `new ErrorContext("errctx#" + H)` — the guest's real
;; message was lost. There was NO round-trip fixture proving the
;; defect at execution time because no `-runtime` companion existed;
;; this fixture is the permanent guard against a future re-split
;; silently regressing message fidelity. See design §7 Option A + Q8.
;;
;; SHAPE. Single component, imported-memory pattern (per C8-wat-fixup
;; §Q2). One core module for the memory host, one for the guest, plus
;; canon aliases for `[task-return]` and `[error-context.new]`. WIT:
;;     export try-error: async func() -> error-context;
;; Emitted wrapper (see `.expected/4A-error-context-runtime/w.mjs`):
;;     _exports["try-error"] = async () => _scheduler.callAsyncExport(
;;         _instance.exports["try-error"],
;;         [],
;;         (values) => _liftErrorContext(values[0])
;;     );
;; Task-return signature is `(param i32)` where the i32 is the raw
;; handle number produced by `[error-context.new]`.
;;
;; PAYLOAD VALUE. Producer writes the UTF-8 body "batch 20 message"
;; (16 bytes) at offset 32, calls `[error-context.new](32, 16)` to
;; mint handle H, then calls `[task-return](H)`. The JS driver awaits
;; the resolved `ErrorContext` and asserts `.message === "batch 20
;; message"`.
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/4A-error-context-runtime.wat \
;;     -o tests/fixtures/wasm/4A-error-context-runtime.wasm
(component
  (type $try_error_ty (func async (result error-context)))

  ;; Memory-host module — instantiated FIRST so its memory is visible
  ;; to canon-alias (memory ...) options BEFORE the guest module
  ;; instantiate. Imported-memory pattern per C8-wat-fixup §Q2.
  (core module $mem_host (memory (export "memory") 1))
  (core instance $mem_i (instantiate $mem_host))
  (alias core export $mem_i "memory" (core memory $mem))

  ;; Canon aliases. Both bind to the shared $mem so the guest and the
  ;; intrinsic reads share one page. task.return's (memory ...) is
  ;; benign here (single-handle-arg shape — the i32 IS the handle;
  ;; no memory deref) but retained for consistency with 45..48-runtime.
  (core func $canon_task_return
    (canon task.return (result error-context) (memory $mem)))
  (core func $canon_ec_new
    (canon error-context.new (memory $mem)))

  (core module $guest_mod
    ;; Import memory from the outer memory-host — the guest AND the
    ;; canonical `[error-context.new]` intrinsic share one page.
    (import "mem" "memory" (memory 1))
    (import "" "[task-return]"       (func $task_return (param i32)))
    (import "" "[error-context.new]" (func $ec_new      (param i32 i32) (result i32)))

    ;; Trivial realloc — the fixture only ever calls it once (for the
    ;; message body allocation), so a fixed-offset return suffices.
    ;; Slot at offset 32 (leaves the low page for the message body
    ;; and any future scratch a follow-up test might add).
    (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
      i32.const 32)

    ;; try-error — allocate + write the guest message, mint an
    ;; error-context via the canonical intrinsic, and task-return the
    ;; resulting handle. Returns CALLBACK_EXIT=0 (synchronous
    ;; task.return above; no further scheduler callback needed).
    (func $try_error (export "try-error") (result i32)
      (local $body i32) (local $handle i32)

      ;; body = cabi_realloc(0, 0, 1, 16) — 16 UTF-8 bytes for
      ;; "batch 20 message". Fixed-offset stub returns 32.
      i32.const 0 i32.const 0 i32.const 1 i32.const 16
      call $realloc
      local.set $body

      ;; memory[body + 0..16] = "batch 20 message"
      ;; 'b' 'a' 't' 'c' 'h' ' ' '2' '0' ' ' 'm' 'e' 's' 's' 'a' 'g' 'e'
      local.get $body i32.const 0x62 i32.store8
      local.get $body i32.const  1 i32.add i32.const 0x61 i32.store8
      local.get $body i32.const  2 i32.add i32.const 0x74 i32.store8
      local.get $body i32.const  3 i32.add i32.const 0x63 i32.store8
      local.get $body i32.const  4 i32.add i32.const 0x68 i32.store8
      local.get $body i32.const  5 i32.add i32.const 0x20 i32.store8
      local.get $body i32.const  6 i32.add i32.const 0x32 i32.store8
      local.get $body i32.const  7 i32.add i32.const 0x30 i32.store8
      local.get $body i32.const  8 i32.add i32.const 0x20 i32.store8
      local.get $body i32.const  9 i32.add i32.const 0x6D i32.store8
      local.get $body i32.const 10 i32.add i32.const 0x65 i32.store8
      local.get $body i32.const 11 i32.add i32.const 0x73 i32.store8
      local.get $body i32.const 12 i32.add i32.const 0x73 i32.store8
      local.get $body i32.const 13 i32.add i32.const 0x61 i32.store8
      local.get $body i32.const 14 i32.add i32.const 0x67 i32.store8
      local.get $body i32.const 15 i32.add i32.const 0x65 i32.store8

      ;; handle = [error-context.new](body, 16)
      local.get $body
      i32.const 16
      call $ec_new
      local.set $handle

      ;; [task-return](handle)
      local.get $handle
      call $task_return

      ;; CALLBACK_EXIT — synchronous task.return above.
      i32.const 0)

    (func $cb (export "cb") (param i32 i32 i32) (result i32)
      i32.const 0)
  )

  (core instance $guest_ci (instantiate $guest_mod
    (with "mem" (instance
      (export "memory" (memory $mem))))
    (with "" (instance
      (export "[task-return]"       (func $canon_task_return))
      (export "[error-context.new]" (func $canon_ec_new))))))

  (alias core export $guest_ci "try-error"    (core func $try_error))
  (alias core export $guest_ci "cb"           (core func $cb))
  (alias core export $guest_ci "cabi_realloc" (core func $realloc))

  (func $try_error_l (type $try_error_ty)
    (canon lift (core func $try_error)
      (memory $mem)
      (realloc (core func $realloc))
      async
      (callback (core func $cb))))
  (export "try-error" (func $try_error_l))
)
