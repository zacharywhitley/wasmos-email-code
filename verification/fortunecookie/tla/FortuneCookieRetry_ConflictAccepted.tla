----- MODULE FortuneCookieRetry_ConflictAccepted -----
(***************************************************************************)
(* Mutant: a buggy Submit that accepts a reused response_id even when   *)
(* the (requirement, value) pair diverges. Records the new pair under    *)
(* the existing response_id and overwrites satisfied[q].                 *)
(*                                                                         *)
(* Expected TLC behavior: IdempotentReplay violation.                   *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Requirements, ResponseIds, Values, MaxSubmits

Submissions == [response_id: ResponseIds,
                requirement: Requirements,
                value: Values]
Satisfactions == [requirement: Requirements, value: Values]

VARIABLES satisfied, recorded, attempts

vars == <<satisfied, recorded, attempts>>

Base == INSTANCE FortuneCookieRetry

TypeOK                            == Base!TypeOK
AtMostOneValuePerRequirement      == Base!AtMostOneValuePerRequirement
IdempotentReplay                  == Base!IdempotentReplay
CommittedValueBackedByResponseId  == Base!CommittedValueBackedByResponseId
Init                              == Base!Init
HasResponseId(rid)                == Base!HasResponseId(rid)
RecordedPair(rid)                 == Base!RecordedPair(rid)

\* === MUTATION ============================================================
\* Buggy Submit: always applies, no response_id dedup, no divergence check.
Submit_Buggy(rid, q, v) ==
    /\ rid \in ResponseIds
    /\ q \in Requirements
    /\ v \in Values
    /\ attempts < MaxSubmits
    /\ attempts' = attempts + 1
    /\ satisfied' = satisfied \cup {[requirement |-> q, value |-> v]}
    /\ recorded'  = recorded \cup
                     {[response_id |-> rid, requirement |-> q, value |-> v]}
\* === END MUTATION =========================================================

Next ==
    \E rid \in ResponseIds, q \in Requirements, v \in Values :
        Submit_Buggy(rid, q, v)

Spec == Init /\ [][Next]_vars

Symmetry ==
    Permutations(Requirements) \cup Permutations(ResponseIds) \cup Permutations(Values)

=============================================================================
