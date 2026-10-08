------------------- MODULE ResourceLifecycle_DoubleDrop -------------------
(***************************************************************************)
(* Mutant: DropOwnedHandle leaves `live[r] = TRUE` after a successful     *)
(* drop (only clears owner[r]).                                            *)
(*                                                                         *)
(* Expected TLC behavior: UniqueOwnership violation. (NoDoubleDrop would   *)
(* also fire; TLC reports the first invariant it finds broken in           *)
(* evaluation order, which is UniqueOwnership — a live resource with      *)
(* zero valid owned handles trips `|owners[r]| = 1` immediately.)         *)
(*                                                                         *)
(* Rationale: a buggy drop that invalidates the handle but forgets to     *)
(* clear `live[r]` creates a state where `live[r] = TRUE` and              *)
(* `owner[r] = NONE` AND no handle is valid for r.  Both UniqueOwnership   *)
(* and NoDoubleDrop (the iff) are broken; UniqueOwnership trips first.    *)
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
\* Parent drops `live[r]` AND clears `owner[r]`. Buggy version keeps
\* `live[r] = TRUE`.  Handle still gets invalidated so NoUseAfterDrop
\* remains satisfied — the violation shows up as a dangling live
\* resource with no owner.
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
    /\ UNCHANGED live   \* <-- bug: should flip to FALSE
    /\ owner' = [owner EXCEPT ![r] = NONE]
    /\ valid' = [valid EXCEPT ![h] = FALSE]
    /\ handleKind' = [handleKind EXCEPT ![h] = "unused"]
    /\ handleOf' = [handleOf EXCEPT ![h] = NONE]
    /\ holder' = [holder EXCEPT ![h] = NONE]
    /\ UNCHANGED <<scopeOf, activeScope, lendCount>>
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
