; ADR-0037 Phase 3 — translation validation for dead-port elimination.
;
; Claim: the pass never *adds* a port to the output that wasn't
; present in the input.  Equivalently: the kept-after set is a
; subset of the input port set.
;
; Encoding mirrors preserves_reachable.smt2.  input_ports is the
; initial port set; kept_after is defined as before.  Property:
;   kept_after ⊆ input_ports.
; Negation for unsat check: ∃ a bit set in kept_after not in
; input_ports.

(set-logic QF_BV)

(declare-fun input_ports  () (_ BitVec 4))
(declare-fun has_binding  () (_ BitVec 4))
(declare-fun has_in_edge  () (_ BitVec 4))
(declare-fun has_out_edge () (_ BitVec 4))

; A port can only be reachable if it exists in the input.
(assert (= (bvand has_binding  (bvnot input_ports)) #b0000))
(assert (= (bvand has_in_edge  (bvnot input_ports)) #b0000))
(assert (= (bvand has_out_edge (bvnot input_ports)) #b0000))

(define-fun is_reachable () (_ BitVec 4)
  (bvor has_binding (bvor has_in_edge has_out_edge)))
(define-fun root_mask () (_ BitVec 4) #b0001)
; The root MUST be in the input program; the pass does not synthesize
; roots.  Encode as a precondition on input_ports.
(assert (= (bvand root_mask input_ports) root_mask))

(define-fun kept_after () (_ BitVec 4)
  (bvor is_reachable root_mask))

; Negation: kept_after has a bit set that input_ports doesn't.
(assert (not (= (bvand kept_after (bvnot input_ports)) #b0000)))

(check-sat)
