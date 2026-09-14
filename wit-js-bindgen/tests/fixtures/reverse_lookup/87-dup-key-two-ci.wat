;; Task #11 Gap F — same (imp_mod, imp_field) at two core instances.
;;
;; Purpose: the walker keys core_import_provenance on
;;   (component_path, local_core_inst_idx, imp_mod, imp_field)
;; so the same (imp_mod, imp_field) pair at two different core
;; instances (or two different scopes) must resolve independently —
;; each Instantiate uniquely names one owning source-instance. This
;; fixture is the shape-canary: two Instantiate calls of the SAME
;; module in the SAME scope, each with its env arg wired to a
;; DIFFERENT canon-lowered source-instance. A keying bug that
;; dropped local_ci_idx from the key would collapse both answers.
;;
;; Structure:
;;   * two top-level freestanding imports "op-a", "op-b".
;;   * canon lower each into core funcs 0 and 1.
;;   * two FromExports bags $env_a (ci 0) and $env_b (ci 1), each
;;     exporting "foo" pointing at its own core func.
;;   * one core module $mod importing (env, foo).
;;   * two Instantiates of $mod: ci 2 = $m_a (env=$env_a),
;;     ci 3 = $m_b (env=$env_b).
;;   * distinct lifted exports run-a and run-b.
;;
;; Both Instantiates import (env, foo) — same wire pair — but their
;; args["env"] point at distinct source CIs. Resolving at ci 2 must
;; return op-a's WIT name; at ci 3, op-b's.
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/reverse_lookup/87-dup-key-two-ci.wat \
;;     -o tests/fixtures/reverse_lookup/87-dup-key-two-ci.wasm
(component
  (type $ty (func (param "n" u32)))
  (import "op-a" (func $a_h (type $ty)))
  (import "op-b" (func $b_h (type $ty)))
  (core func $a_c (canon lower (func $a_h)))
  (core func $b_c (canon lower (func $b_h)))
  (core instance $env_a (export "foo" (func $a_c)))
  (core instance $env_b (export "foo" (func $b_c)))
  (core module $mod
    (import "env" "foo" (func $foo (param i32)))
    (func $run (export "run") (result i32)
      i32.const 1
      call $foo
      i32.const 0)
    (memory (export "memory") 1))
  (core instance $m_a (instantiate $mod (with "env" (instance $env_a))))
  (core instance $m_b (instantiate $mod (with "env" (instance $env_b))))
  (alias core export $m_a "run" (core func $run_a))
  (alias core export $m_b "run" (core func $run_b))
  (alias core export $m_a "memory" (core memory $mem_a))
  (alias core export $m_b "memory" (core memory $mem_b))
  (type $r_ty (func (result u32)))
  (func $ra_l (type $r_ty) (canon lift (core func $run_a) (memory $mem_a)))
  (func $rb_l (type $r_ty) (canon lift (core func $run_b) (memory $mem_b)))
  (export "run-a" (func $ra_l))
  (export "run-b" (func $rb_l)))
