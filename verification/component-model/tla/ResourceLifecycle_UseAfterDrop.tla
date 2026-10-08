----------------- MODULE ResourceLifecycle_UseAfterDrop -----------------
(***************************************************************************)
(* Mutant: DropOwnedHandle fails to invalidate the handle.                 *)
(*                                                                         *)
(* Expected TLC behavior: NoUseAfterDrop violation.                        *)
(*                                                                         *)
(* Rationale: a defect that leaves `valid[h] = TRUE` after `live[r] =     *)
(* FALSE` lets subsequent `UseResource(h)` steps succeed.  The            *)
(* NoUseAfterDrop invariant                                               *)
(*     \A h : (valid[h] /\ handleOf[h] # NONE) => live[handleOf[h]]       *)
(* becomes false the moment the drop body commits.                        *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC, Common

CONSTANTS Resources, Handles, Instances, Scopes, MaxScopeDepth
VARIABLES live, owner, valid, handleKind, handleOf, holder,
          scopeOf, activeScope, lendCount

vars == <<live, owner, valid, handleKind, handleOf, holder,
          scopeOf, activeScope, lendCount>>

Base == INSTANCE ResourceLifecycle

TypeOK               == Base!TypeOK
UniqueOwnership      == Base!UniqueOwnership
NoUseAfterDrop       == Base!NoUseAfterDrop
BorrowLifetime       == Base!BorrowLifetime
TransferInvalidation == Base!TransferInvalidation
NoDoubleDrop         == Base!NoDoubleDrop
Init                 == Base!Init

\* === MUTATION ============================================================
\* The parent drops `live[r]`, clears `owner[r]`, AND invalidates `valid[h]`.
\* This buggy version leaves `valid` untouched.
DropOwnedHandle_Buggy(r, h, caller) ==
    /\ r \in Resources
    /\ h \in Handles
    /\ caller \in Instances
    /\ live[r]
    /\ owner[r] = caller
    /\ valid[h]
    /\ handleKind[h] = "owned"
    /\ handleOf[h] = r
    /\ holder[h] = caller
    /\ lendCount[h] = 0
    /\ live' = [live EXCEPT ![r] = FALSE]
    /\ owner' = [owner EXCEPT ![r] = NONE]
    /\ UNCHANGED <<valid, handleKind, handleOf, holder, scopeOf,
                   activeScope, lendCount>>
\* === END MUTATION =========================================================

Next ==
    \/ \E r \in Resources, c \in Instances, h \in Handles :
         Base!CreateResource(r, c, h)
    \/ \E r \in Resources, h_old, h_new \in Handles,
         from, to \in Instances :
         Base!TransferOwnership(r, h_old, h_new, from, to)
    \/ \E s \in Scopes : Base!BeginScope(s)
    \/ \E r \in Resources, h_own, h_bor \in Handles,
         caller \in Instances, s \in Scopes :
         Base!BorrowResource(r, h_own, h_bor, caller, s)
    \/ \E h_bor, h_own \in Handles : Base!ReleaseBorrow(h_bor, h_own)
    \/ \E s \in Scopes : Base!EndScope(s)
    \/ \E r \in Resources, h \in Handles, caller \in Instances :
         DropOwnedHandle_Buggy(r, h, caller)
    \/ \E h \in Handles, caller \in Instances :
         Base!UseResource(h, caller)

Spec == Init /\ [][Next]_vars

Symmetry ==
    Permutations(Resources)
    \cup Permutations(Handles)
    \cup Permutations(Instances)
    \cup Permutations(Scopes)

=============================================================================
