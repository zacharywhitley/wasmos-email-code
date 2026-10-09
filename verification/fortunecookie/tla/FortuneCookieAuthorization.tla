---------- MODULE FortuneCookieAuthorization ----------
(***************************************************************************)
(* FortuneCookie capability-authorization boundary.                        *)
(*                                                                         *)
(* Models the FC-0029 §30 hash-bound capability enforcement enforced by  *)
(* `fc_authz_cap::verify_binding`. A capability authorizes exactly the   *)
(* operation whose `operation_hash` matches the capability's binding.    *)
(* Invocations with a divergent hash MUST fail.                           *)
(*                                                                         *)
(* Invariants:                                                             *)
(*                                                                         *)
(*   AUTH-002 — CapabilityConfinement. For every successful invocation,  *)
(*   the invoked operation's hash equals the capability's bound hash.   *)
(*                                                                         *)
(*   AUTH-005 — NoPrivilegeAmplification. The set of operations ever     *)
(*   authorized is exactly the set whose hash matches an issued         *)
(*   capability. No "composed" authority emerges.                         *)
(*                                                                         *)
(* The §33 scope and §33 use-count fields are abstracted — this slice   *)
(* focuses on hash binding. Scope + use-count become their own model     *)
(* if a future slice (FC-FV-07) needs them.                                *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    Operations,      \* finite set of operation identifiers
    Caps,            \* finite set of capability identifiers
    Callers          \* finite set of actors

VARIABLES
    opHash,          \* opHash[o]      : the hash label of operation o
    capBound,        \* capBound[cap]  : the operation-hash the capability authorizes
    capIssued,       \* capIssued[cap] : BOOLEAN — the cap has been issued
    invocations,     \* set of records: {caller, op, cap, outcome}
    authorized       \* set of operations that have been successfully invoked

vars == <<opHash, capBound, capIssued, invocations, authorized>>

Outcomes == {"allowed", "denied"}

Invocations == [caller: Callers,
                op: Operations,
                cap: Caps,
                outcome: Outcomes]

TypeOK ==
    /\ opHash \in [Operations -> Operations]
    /\ capBound \in [Caps -> Operations]
    /\ capIssued \in [Caps -> BOOLEAN]
    /\ invocations \subseteq Invocations
    /\ authorized \subseteq Operations

Init ==
    /\ opHash \in [Operations -> Operations]  \* each op has a stable hash label
    /\ capBound = [cap \in Caps |-> CHOOSE o \in Operations : TRUE]
    /\ capIssued = [cap \in Caps |-> FALSE]
    /\ invocations = {}
    /\ authorized = {}

(* Issue a capability, binding it to operation `o`. *)
IssueCapability(cap, o) ==
    /\ cap \in Caps
    /\ o \in Operations
    /\ ~capIssued[cap]
    /\ capIssued' = [capIssued EXCEPT ![cap] = TRUE]
    /\ capBound' = [capBound EXCEPT ![cap] = o]
    /\ UNCHANGED <<opHash, invocations, authorized>>

(* Attempt an invocation. The gate: cap's bound op-hash equals the      *)
(* invoked op's hash. Matches fc_authz_cap::verify_binding exactly.    *)
Invoke(caller, op, cap) ==
    /\ caller \in Callers
    /\ op \in Operations
    /\ cap \in Caps
    /\ capIssued[cap]
    /\ LET decision ==
             IF opHash[op] = opHash[capBound[cap]]
             THEN "allowed"
             ELSE "denied"
       IN
       /\ invocations' = invocations \cup
            {[caller |-> caller, op |-> op, cap |-> cap, outcome |-> decision]}
       /\ authorized' = IF decision = "allowed"
                        THEN authorized \cup {op}
                        ELSE authorized
    /\ UNCHANGED <<opHash, capBound, capIssued>>

Next ==
    \/ \E cap \in Caps, o \in Operations : IssueCapability(cap, o)
    \/ \E caller \in Callers, op \in Operations, cap \in Caps :
         Invoke(caller, op, cap)

(* ─── Invariants ─────────────────────────────────────────────────── *)

(* AUTH-002 — every allowed invocation's op has the same hash as the  *)
(* cap's bound op.                                                     *)
CapabilityConfinement ==
    \A inv \in invocations :
        inv.outcome = "allowed" => opHash[inv.op] = opHash[capBound[inv.cap]]

(* AUTH-005 — the set of authorized ops is bounded by the set of ops   *)
(* whose hash matches an issued cap. No implicit amplification.        *)
NoPrivilegeAmplification ==
    \A o \in authorized :
        \E cap \in Caps :
            /\ capIssued[cap]
            /\ opHash[o] = opHash[capBound[cap]]

Spec == Init /\ [][Next]_vars

Symmetry ==
    Permutations(Operations) \cup Permutations(Caps) \cup Permutations(Callers)

=============================================================================
