----- MODULE FortuneCookieAuthorization_HashBypass -----
(***************************************************************************)
(* Mutant: a buggy variant of verify_binding that always allows an       *)
(* invocation as long as the capability is issued, skipping the §30     *)
(* operation-hash check.                                                   *)
(*                                                                         *)
(* Expected TLC behavior: CapabilityConfinement violation when a caller *)
(* invokes an operation whose hash differs from any issued cap's bound  *)
(* op.                                                                     *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Operations, Caps, Callers

VARIABLES opHash, capBound, capIssued, invocations, authorized

vars == <<opHash, capBound, capIssued, invocations, authorized>>

Base == INSTANCE FortuneCookieAuthorization

TypeOK                  == Base!TypeOK
CapabilityConfinement   == Base!CapabilityConfinement
NoPrivilegeAmplification == Base!NoPrivilegeAmplification
Init                    == Base!Init

\* === MUTATION ============================================================
\* Buggy Invoke: ignores hash equality — issuance alone is sufficient.
Invoke_Buggy(caller, op, cap) ==
    /\ caller \in Callers
    /\ op \in Operations
    /\ cap \in Caps
    /\ capIssued[cap]
    /\ invocations' = invocations \cup
         {[caller |-> caller, op |-> op, cap |-> cap, outcome |-> "allowed"]}
    /\ authorized' = authorized \cup {op}
    /\ UNCHANGED <<opHash, capBound, capIssued>>
\* === END MUTATION =========================================================

Next ==
    \/ \E cap \in Caps, o \in Operations : Base!IssueCapability(cap, o)
    \/ \E caller \in Callers, op \in Operations, cap \in Caps :
         Invoke_Buggy(caller, op, cap)

Spec == Init /\ [][Next]_vars

Symmetry ==
    Permutations(Operations) \cup Permutations(Caps) \cup Permutations(Callers)

=============================================================================
