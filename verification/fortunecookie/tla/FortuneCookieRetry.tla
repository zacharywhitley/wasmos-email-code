---------- MODULE FortuneCookieRetry ----------
(***************************************************************************)
(* FortuneCookie idempotent-retry contract.                               *)
(*                                                                         *)
(* Models the FC-0029 §26 idempotent-response-id behaviour of             *)
(* `fc_authz_store::submit_value`:                                        *)
(*                                                                         *)
(* - A `submit_value(request, requirement, value, response_id)` call     *)
(*   with a response_id the store has already recorded for the SAME     *)
(*   `(requirement, value)` pair is an idempotent no-op.                 *)
(*                                                                         *)
(* - A call with the SAME response_id but a DIVERGENT `(requirement,    *)
(*   value)` pair fails with ResponseIdConflict. The stored state is   *)
(*   unchanged.                                                           *)
(*                                                                         *)
(* Invariants:                                                             *)
(*                                                                         *)
(*   IdempotentReplay — a response_id maps to at most one               *)
(*   (requirement, value) pair across all history.                       *)
(*                                                                         *)
(*   CommittedValueBackedByResponseId — every satisfied requirement's   *)
(*   value is backed by a recorded response_id for the same (q, v) pair.*)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    Requirements,
    ResponseIds,
    Values,
    MaxSubmits

Submissions == [response_id: ResponseIds,
                requirement: Requirements,
                value: Values]

Satisfactions == [requirement: Requirements, value: Values]

VARIABLES
    satisfied,     \* set of {requirement, value}
    recorded,      \* set of {response_id, requirement, value}
    attempts

vars == <<satisfied, recorded, attempts>>

TypeOK ==
    /\ satisfied \subseteq Satisfactions
    /\ recorded \subseteq Submissions
    /\ attempts \in 0..MaxSubmits

(* A requirement may hold at most one satisfied value at a time (the  *)
(* MVP's single-shot semantics; a Phase-2 upgrade would relax this).  *)
AtMostOneValuePerRequirement ==
    \A s1, s2 \in satisfied :
        s1.requirement = s2.requirement => s1.value = s2.value

(* IdempotentReplay — a response_id maps to at most one (q, v).      *)
IdempotentReplay ==
    \A r1, r2 \in recorded :
        r1.response_id = r2.response_id =>
            r1.requirement = r2.requirement /\ r1.value = r2.value

(* Every satisfied value is backed by a recorded submission with the  *)
(* same (requirement, value) pair.                                     *)
CommittedValueBackedByResponseId ==
    \A s \in satisfied :
        \E r \in recorded :
            r.requirement = s.requirement /\ r.value = s.value

Init ==
    /\ satisfied = {}
    /\ recorded  = {}
    /\ attempts  = 0

HasResponseId(rid) ==
    \E r \in recorded : r.response_id = rid

RecordedPair(rid) ==
    CHOOSE r \in recorded : r.response_id = rid

HasValueForRequirement(q) ==
    \E s \in satisfied : s.requirement = q

Submit(rid, q, v) ==
    /\ rid \in ResponseIds
    /\ q \in Requirements
    /\ v \in Values
    /\ attempts < MaxSubmits
    /\ attempts' = attempts + 1
    /\ IF ~HasResponseId(rid) /\ ~HasValueForRequirement(q)
       THEN
         /\ satisfied' = satisfied \cup {[requirement |-> q, value |-> v]}
         /\ recorded'  = recorded \cup
                          {[response_id |-> rid, requirement |-> q, value |-> v]}
       ELSE IF HasResponseId(rid)
            /\ RecordedPair(rid).requirement = q
            /\ RecordedPair(rid).value = v
       THEN
         \* Pure idempotent replay — no mutation.
         /\ UNCHANGED <<satisfied, recorded>>
       ELSE
         \* Either response_id reuse with divergent pair, OR the
         \* requirement is already satisfied with a different value.
         /\ UNCHANGED <<satisfied, recorded>>

Next == \E rid \in ResponseIds, q \in Requirements, v \in Values : Submit(rid, q, v)

Spec == Init /\ [][Next]_vars

Symmetry ==
    Permutations(Requirements) \cup Permutations(ResponseIds) \cup Permutations(Values)

=============================================================================
