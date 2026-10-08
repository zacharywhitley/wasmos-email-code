----------- MODULE ResourceLifecycle_BorrowOutlivesScope -----------
(***************************************************************************)
(* Mutant: EndScope closes a scope without requiring that every           *)
(* borrowed handle inside it has already been released.                   *)
(*                                                                         *)
(* Expected TLC behavior: BorrowLifetime violation.                        *)
(*                                                                         *)
(* Rationale: BorrowLifetime says                                          *)
(*     \A h : (valid[h] /\ handleKind[h] = "borrowed")                    *)
(*             => activeScope[scopeOf[h]]                                  *)
(* The parent EndScope requires the scope to be empty before closing;     *)
(* the mutant drops that guard, so a borrow remains valid with a scope   *)
(* that was just deactivated.                                              *)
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
\* Parent EndScope guards against closing a scope that still has valid
\* borrows inside it.  Buggy version drops the guard — any active scope
\* can be closed, orphaning its borrows.
EndScope_Buggy(s) ==
    /\ s \in Scopes
    /\ activeScope[s]
    /\ activeScope' = [activeScope EXCEPT ![s] = FALSE]
    /\ UNCHANGED <<live, owner, valid, handleKind, handleOf, holder,
                   scopeOf, lendCount>>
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
    \/ \E s \in Scopes : EndScope_Buggy(s)
    \/ \E r \in Resources, h \in Handles, caller \in Instances :
         Base!DropOwnedHandle(r, h, caller)
    \/ \E h \in Handles, caller \in Instances :
         Base!UseResource(h, caller)

Spec == Init /\ [][Next]_vars

Symmetry ==
    Permutations(Resources)
    \cup Permutations(Handles)
    \cup Permutations(Instances)
    \cup Permutations(Scopes)

=============================================================================
