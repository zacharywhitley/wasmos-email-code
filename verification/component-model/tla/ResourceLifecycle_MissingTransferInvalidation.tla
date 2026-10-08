--------- MODULE ResourceLifecycle_MissingTransferInvalidation ---------
(***************************************************************************)
(* Mutant: TransferOwnership mints the new owning handle without          *)
(* invalidating the old one.                                               *)
(*                                                                         *)
(* Expected TLC behavior: TransferInvalidation violation (or               *)
(* UniqueOwnership, whichever fires first — both are structurally          *)
(* broken by this mutation).                                               *)
(*                                                                         *)
(* Rationale: after a transfer, two valid owned handles for the same      *)
(* resource exist — one in the source table, one in the destination.      *)
(* UniqueOwnership (|{owning handles for r}| = 1) fails immediately;      *)
(* TransferInvalidation (holder[h_old] = owner[r] after the move) also   *)
(* fails because holder[h_old] = from but owner[r] = to.                 *)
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
\* Parent sets `valid' = [valid EXCEPT ![h_old] = FALSE, ![h_new] = TRUE]`
\* and clears `handleKind[h_old]`, `handleOf[h_old]`, `holder[h_old]`.
\* Buggy version keeps h_old intact.
TransferOwnership_Buggy(r, h_old, h_new, from, to) ==
    /\ r \in Resources
    /\ h_old \in Handles
    /\ h_new \in Handles
    /\ from \in Instances
    /\ to \in Instances
    /\ h_old # h_new
    /\ live[r]
    /\ owner[r] = from
    /\ valid[h_old]
    /\ handleKind[h_old] = "owned"
    /\ handleOf[h_old] = r
    /\ holder[h_old] = from
    /\ lendCount[h_old] = 0
    /\ handleKind[h_new] = "unused"
    /\ owner' = [owner EXCEPT ![r] = to]
    /\ valid' = [valid EXCEPT ![h_new] = TRUE]   \* <-- bug: forgot h_old
    /\ handleKind' = [handleKind EXCEPT ![h_new] = "owned"]
    /\ handleOf' = [handleOf EXCEPT ![h_new] = r]
    /\ holder' = [holder EXCEPT ![h_new] = to]
    /\ UNCHANGED <<live, scopeOf, activeScope, lendCount>>
\* === END MUTATION =========================================================

Next ==
    \/ \E r \in Resources, c \in Instances, h \in Handles :
         Base!CreateResource(r, c, h)
    \/ \E r \in Resources, h_old, h_new \in Handles,
         from, to \in Instances :
         TransferOwnership_Buggy(r, h_old, h_new, from, to)
    \/ \E s \in Scopes : Base!BeginScope(s)
    \/ \E r \in Resources, h_own, h_bor \in Handles,
         caller \in Instances, s \in Scopes :
         Base!BorrowResource(r, h_own, h_bor, caller, s)
    \/ \E h_bor, h_own \in Handles : Base!ReleaseBorrow(h_bor, h_own)
    \/ \E s \in Scopes : Base!EndScope(s)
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
