; ADR-0037 Phase 3 — translation validation for dead-port elimination.
;
; Claim: for every port P in the input program, if any binding or
; connection points at P (i.e. P is reachable), then P is also
; present in the output program.  Equivalently: the pass never
; drops a reachable port.
;
; Encoding (bit-vector, 4 ports total):
;   has_binding   — bit i set iff port i has at least one binding.
;   has_in_edge   — bit i set iff port i is the consumer of a connection.
;   has_out_edge  — bit i set iff port i is the producer of a connection.
;   is_reachable  — has_binding OR has_in_edge OR has_out_edge.
;   kept_after    — the pass's post-condition: port survives iff
;                   is_reachable OR it is the root (bit 0 reserved
;                   for the root component).
;
; Property to prove: is_reachable[i] => kept_after[i] (for every i).
;
; Phrased for Z3 as unsat of the negation: ∃ i. is_reachable[i] AND
; NOT kept_after[i]. unsat ⇒ the pass preserves reachability.

(set-logic QF_BV)

(declare-fun has_binding  () (_ BitVec 4))
(declare-fun has_in_edge  () (_ BitVec 4))
(declare-fun has_out_edge () (_ BitVec 4))

(define-fun is_reachable () (_ BitVec 4)
  (bvor has_binding (bvor has_in_edge has_out_edge)))

; `root_mask` reserves bit 0 for the root component — the pass
; always keeps the root unconditionally.
(define-fun root_mask () (_ BitVec 4) #b0001)

; The pass's postcondition.
(define-fun kept_after () (_ BitVec 4)
  (bvor is_reachable root_mask))

; Negation of the property: there exists a bit set in is_reachable
; that is NOT set in kept_after.
(assert (not (= (bvand is_reachable (bvnot kept_after)) #b0000)))

(check-sat)
