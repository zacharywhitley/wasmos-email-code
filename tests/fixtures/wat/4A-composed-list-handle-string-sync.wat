;; Fixture 4A — composed SYNC list<tuple<own<T>, string>> hand-off
;; between two nested components. Producer exports
;; `produce: func() -> list<tuple<own<T>, string>>`; consumer
;; imports it as a DIRECT func import (not through an instance),
;; canon-lowers it, and re-exports it as `do-work`. The direct
;; (non-future-wrapped) list-of-handle-string-tuple return routes
;; through the sig-typed cross-scope trampoline's
;; `WitPrimType::ListOfHandleStringTuple` return arm at
;; src/emit/transpile.rs:9186 — the C6m fix site. Distinct from
;; fixture 49 (which returns future<list<tuple<own<T>, string>>>
;; and routes through the Endpoint arm + _bridgeEndpoint pump path).
;;
;; # Routing discipline (direct Func import at the consumer)
;;
;; The outer root exports ONLY `do-work`. `produce` is NOT world-
;; visible, so `lookup_wit_func_by_boundary_name` at
;; src/emit/transpile.rs:4821 misses. The consumer's import is a
;; DIRECT `(import "produce" (func ...))` — not wrapped in an
;; instance — so `extract_boundary_sigs_all_scopes` keys the
;; boundary_sigs entry as plain `"produce"` (transpile.rs:3172),
;; NOT `"<ns>#produce"` (transpile.rs:3157 for instance-wrapped
;; imports). This makes the fallthrough at transpile.rs:4846
;; (`boundary_sigs.get(&dst_ref_name)` where `dst_ref_name ==
;; "produce"`) HIT, and routing continues to
;; `emit_cross_scope_trampoline_from_sig` →
;; `emit_cross_scope_trampoline_body` → the C6m-fixed arm.
;;
;; # Canonical ABI sync-lift/lower asymmetry
;;
;; A `list<...>` return has flat count > 1 → indirect return.
;; Sync-lift core sig is `(result i32)` — callee allocates the
;; return area on its own memory via realloc. Sync-lower core sig
;; is `(param i32)` — caller (core module) allocates on its own
;; memory. So `$produce` lift core sig is `(result i32)`; the
;; consumer's core module imports the lowered wire as
;; `(param i32)`; `$do_work` lift core sig is `(result i32)`.
;; Bodies are stubs (`i32.const 0` / `nop`) — this fixture is
;; snapshot-only, not round-trip executable (matches fixture 49's
;; stub-body pattern per docs/design-async-phase-c8-wat-fixup.md
;; §Q4).
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/4A-composed-list-handle-string-sync.wat \
;;     -o tests/fixtures/wasm/4A-composed-list-handle-string-sync.wasm
(component
  (import "root:iface/host" (instance $host_iface
    (export "T" (type (sub resource)))))
  (alias export $host_iface "T" (type $t))
  (type $tuple_hs_r (tuple (own $t) string))
  (type $list_hs_r  (list $tuple_hs_r))
  (type $produce_ty_r (func (result $list_hs_r)))

  (component $producer
    (import "T" (type $t (sub resource)))
    (type $tuple_hs (tuple (own $t) string))
    (type $list_hs  (list $tuple_hs))
    (type $produce_ty (func (result $list_hs)))
    (core module $prod_mod
      (func $produce (export "produce") (result i32)       ;; sync-lift callee-allocates ret-area
        i32.const 0)
      (func $realloc (export "cabi_realloc")
        (param i32 i32 i32 i32) (result i32)
        i32.const 0)
      (memory (export "memory") 1)
    )
    (core instance $prod_ci (instantiate $prod_mod))
    (alias core export $prod_ci "produce"      (core func $produce))
    (alias core export $prod_ci "cabi_realloc" (core func $prod_realloc))
    (alias core export $prod_ci "memory"       (core memory $prod_mem))
    (func $produce_l (type $produce_ty)
      (canon lift (core func $produce)
        (memory $prod_mem)
        (realloc (core func $prod_realloc))))
    (export "produce" (func $produce_l))
  )
  (instance $prod_inst (instantiate $producer (with "T" (type $t))))
  (alias export $prod_inst "produce" (func $imp_produce_r))

  (component $consumer
    (import "T" (type $t (sub resource)))
    (type $tuple_hs (tuple (own $t) string))
    (type $list_hs  (list $tuple_hs))
    (type $produce_ty (func (result $list_hs)))
    ;; DIRECT func import (bypasses instance-import path so
    ;; boundary_sigs keys as bare "produce").
    (import "produce" (func $import_produce (type $produce_ty)))
    (core module $cons_mod
      ;; canon-lowered import: caller allocates ret-area, passes ptr as param.
      (func (import "cons_wire" "produce") (param i32))
      ;; canon-lifted export: callee allocates ret-area, returns ptr.
      (func $do_work (export "do-work") (result i32)
        i32.const 0)
      (func $realloc (export "cabi_realloc")
        (param i32 i32 i32 i32) (result i32)
        i32.const 0)
      (memory (export "memory") 1)
    )
    ;; Consumer scope needs memory/realloc aliases for the canon.lower
    ;; options BEFORE the core module instance is instantiated. An
    ;; inline libc core module satisfies those requirements (mirrors
    ;; fixture 49's $cons_libc pattern; realloc added because sync
    ;; lower — unlike async — needs realloc to allocate the return-
    ;; area body for lists/strings crossing back into caller memory).
    (core module $cons_libc
      (func $r (export "realloc") (param i32 i32 i32 i32) (result i32)
        i32.const 0)
      (memory (export "memory") 1))
    (core instance $cons_libc_i (instantiate $cons_libc))
    (alias core export $cons_libc_i "memory"  (core memory $cons_libc_mem))
    (alias core export $cons_libc_i "realloc" (core func   $cons_libc_realloc))
    (core func $lowered_produce
      (canon lower (func $import_produce)
        (memory  $cons_libc_mem)
        (realloc $cons_libc_realloc)))
    (core instance $cons_ci
      (instantiate $cons_mod
        (with "cons_wire" (instance
          (export "produce" (func $lowered_produce))))))
    (alias core export $cons_ci "do-work"      (core func $do_work))
    (alias core export $cons_ci "cabi_realloc" (core func $cons_realloc))
    (alias core export $cons_ci "memory"       (core memory $cons_mem))
    (func $do_work_l (type $produce_ty)
      (canon lift (core func $do_work)
        (memory $cons_mem)
        (realloc (core func $cons_realloc))))
    (export "do-work" (func $do_work_l))
  )
  (instance $cons_inst
    (instantiate $consumer
      (with "T" (type $t))
      (with "produce" (func $imp_produce_r))))
  (alias export $cons_inst "do-work" (func $root_do_work))
  (export "do-work" (func $root_do_work) (func (type $produce_ty_r)))
)
