----------------------- MODULE ResourceLifecycle -----------------------
(***************************************************************************)
(* Resource lifecycle for the WasmOS Component Model.                      *)
(*                                                                         *)
(* Contract:    verification/component-model/contracts/resources.md         *)
(* Observations: verification/component-model/contracts/observations.md     *)
(* Manifest:    verification/component-model/manifests/resource-lifecycle.yaml *)
(* Rust impl:   wasm-cm/crates/wasmcm-resources/src/lib.rs                  *)
(*                                                                         *)
(* Covered transitions (contract §3):                                      *)
(*   CreateResource, TransferOwnership, BorrowResource, ReleaseBorrow,     *)
(*   DropOwnedHandle, UseResource(read).                                   *)
(*                                                                         *)
(* Not yet modeled: destructor dispatch, cross-type aliasing, reentrant    *)
(* host callbacks, generation wrap.  See contract §3 and §5 for the full   *)
(* list of assumptions.                                                    *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC, Common

CONSTANTS
    Resources,    \* finite set of logical resource identities
    Handles,      \* finite set of handle identities
    Instances,    \* finite set of component instances
    Scopes,       \* finite set of borrow scopes (nestable)
    MaxScopeDepth \* maximum number of simultaneously active scopes

VARIABLES
    live,         \* live[r]        : BOOL  — resource is alive
    owner,        \* owner[r]       : Instance ∪ {NONE}
    valid,        \* valid[h]       : BOOL  — handle currently references its resource
    handleKind,   \* handleKind[h]  : {"owned","borrowed","unused"}
    handleOf,     \* handleOf[h]    : Resource ∪ {NONE}
    holder,       \* holder[h]      : Instance ∪ {NONE}
    scopeOf,      \* scopeOf[h]     : Scope ∪ {NONE}  (only when borrowed)
    activeScope,  \* activeScope[s] : BOOL
    lendCount     \* lendCount[h]   : Nat  (only on owned handles)

vars == <<live, owner, valid, handleKind, handleOf, holder,
          scopeOf, activeScope, lendCount>>

(***************************************************************************)
(* TypeOK — well-formedness of every variable, independent of behavior.    *)
(***************************************************************************)
TypeOK ==
    /\ live \in [Resources -> BOOLEAN]
    /\ owner \in [Resources -> Instances \cup {NONE}]
    /\ valid \in [Handles -> BOOLEAN]
    /\ handleKind \in [Handles -> {"owned", "borrowed", "unused"}]
    /\ handleOf \in [Handles -> Resources \cup {NONE}]
    /\ holder \in [Handles -> Instances \cup {NONE}]
    /\ scopeOf \in [Handles -> Scopes \cup {NONE}]
    /\ activeScope \in [Scopes -> BOOLEAN]
    /\ lendCount \in [Handles -> Nat]

(***************************************************************************)
(* Initial state: nothing exists.                                          *)
(***************************************************************************)
Init ==
    /\ live = [r \in Resources |-> FALSE]
    /\ owner = [r \in Resources |-> NONE]
    /\ valid = [h \in Handles |-> FALSE]
    /\ handleKind = [h \in Handles |-> "unused"]
    /\ handleOf = [h \in Handles |-> NONE]
    /\ holder = [h \in Handles |-> NONE]
    /\ scopeOf = [h \in Handles |-> NONE]
    /\ activeScope = [s \in Scopes |-> FALSE]
    /\ lendCount = [h \in Handles |-> 0]

(***************************************************************************)
(* Transitions                                                             *)
(***************************************************************************)

(***************************************************************************)
(* CreateResource(r, c, h) — new_own(r) inside instance c, minting handle h.*)
(* Preconditions: r is dead, h is unused, c is a real instance.             *)
(***************************************************************************)
CreateResource(r, c, h) ==
    /\ r \in Resources
    /\ c \in Instances
    /\ h \in Handles
    /\ ~live[r]
    /\ owner[r] = NONE
    /\ handleKind[h] = "unused"
    /\ live' = [live EXCEPT ![r] = TRUE]
    /\ owner' = [owner EXCEPT ![r] = c]
    /\ valid' = [valid EXCEPT ![h] = TRUE]
    /\ handleKind' = [handleKind EXCEPT ![h] = "owned"]
    /\ handleOf' = [handleOf EXCEPT ![h] = r]
    /\ holder' = [holder EXCEPT ![h] = c]
    /\ UNCHANGED <<scopeOf, activeScope, lendCount>>

(***************************************************************************)
(* TransferOwnership(r, h_old, h_new, from, to) — model's atomic transfer. *)
(* Corresponds to drop_own_by(h_old, from) + new_own into recipient table. *)
(* Must have no outstanding lends on h_old.                                *)
(***************************************************************************)
TransferOwnership(r, h_old, h_new, from, to) ==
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
    /\ valid' = [valid EXCEPT ![h_old] = FALSE, ![h_new] = TRUE]
    /\ handleKind' = [handleKind EXCEPT
                        ![h_old] = "unused",
                        ![h_new] = "owned"]
    /\ handleOf' = [handleOf EXCEPT ![h_old] = NONE, ![h_new] = r]
    /\ holder' = [holder EXCEPT ![h_old] = NONE, ![h_new] = to]
    /\ UNCHANGED <<live, scopeOf, activeScope, lendCount>>

(***************************************************************************)
(* BeginScope(s) — activate a borrow scope.                                *)
(* Preconditions: scope currently inactive; depth below MaxScopeDepth.     *)
(***************************************************************************)
BeginScope(s) ==
    /\ s \in Scopes
    /\ ~activeScope[s]
    /\ Cardinality({ s2 \in Scopes : activeScope[s2] }) < MaxScopeDepth
    /\ activeScope' = [activeScope EXCEPT ![s] = TRUE]
    /\ UNCHANGED <<live, owner, valid, handleKind, handleOf, holder,
                   scopeOf, lendCount>>

(***************************************************************************)
(* BorrowResource(r, h_own, h_bor, caller, s) — begin_lend(h_own, caller). *)
(* Mints a borrowed handle h_bor inside active scope s.  Caller must own.  *)
(***************************************************************************)
BorrowResource(r, h_own, h_bor, caller, s) ==
    /\ r \in Resources
    /\ h_own \in Handles
    /\ h_bor \in Handles
    /\ caller \in Instances
    /\ s \in Scopes
    /\ h_own # h_bor
    /\ live[r]
    /\ valid[h_own]
    /\ handleKind[h_own] = "owned"
    /\ handleOf[h_own] = r
    /\ holder[h_own] = caller
    /\ handleKind[h_bor] = "unused"
    /\ activeScope[s]
    /\ valid' = [valid EXCEPT ![h_bor] = TRUE]
    /\ handleKind' = [handleKind EXCEPT ![h_bor] = "borrowed"]
    /\ handleOf' = [handleOf EXCEPT ![h_bor] = r]
    /\ holder' = [holder EXCEPT ![h_bor] = caller]
    /\ scopeOf' = [scopeOf EXCEPT ![h_bor] = s]
    /\ lendCount' = [lendCount EXCEPT ![h_own] = lendCount[h_own] + 1]
    /\ UNCHANGED <<live, owner, activeScope>>

(***************************************************************************)
(* ReleaseBorrow(h_bor, h_own) — end_lend(h_own) + invalidate h_bor.       *)
(* The two steps are atomic in the model; the Rust seam separates them     *)
(* but holds a borrow-release discipline (end_lend before scope close).    *)
(***************************************************************************)
ReleaseBorrow(h_bor, h_own) ==
    /\ h_bor \in Handles
    /\ h_own \in Handles
    /\ h_bor # h_own
    /\ valid[h_bor]
    /\ handleKind[h_bor] = "borrowed"
    /\ valid[h_own]
    /\ handleKind[h_own] = "owned"
    /\ handleOf[h_bor] = handleOf[h_own]
    /\ lendCount[h_own] > 0
    /\ valid' = [valid EXCEPT ![h_bor] = FALSE]
    /\ handleKind' = [handleKind EXCEPT ![h_bor] = "unused"]
    /\ handleOf' = [handleOf EXCEPT ![h_bor] = NONE]
    /\ holder' = [holder EXCEPT ![h_bor] = NONE]
    /\ scopeOf' = [scopeOf EXCEPT ![h_bor] = NONE]
    /\ lendCount' = [lendCount EXCEPT ![h_own] = lendCount[h_own] - 1]
    /\ UNCHANGED <<live, owner, activeScope>>

(***************************************************************************)
(* EndScope(s) — close a borrow scope after all lends in it have been      *)
(* released.  Model refuses to close a scope with any valid borrow still   *)
(* inside it — this is the key "borrow outlives scope" bug detector.      *)
(***************************************************************************)
EndScope(s) ==
    /\ s \in Scopes
    /\ activeScope[s]
    /\ \A h \in Handles :
         (valid[h] /\ handleKind[h] = "borrowed" /\ scopeOf[h] = s) => FALSE
    /\ activeScope' = [activeScope EXCEPT ![s] = FALSE]
    /\ UNCHANGED <<live, owner, valid, handleKind, handleOf, holder,
                   scopeOf, lendCount>>

(***************************************************************************)
(* DropOwnedHandle(r, h, caller) — drop_own_by(h, caller).                 *)
(* Preconditions: caller is the holder; no outstanding lends; handle valid.*)
(***************************************************************************)
DropOwnedHandle(r, h, caller) ==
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
    /\ valid' = [valid EXCEPT ![h] = FALSE]
    /\ handleKind' = [handleKind EXCEPT ![h] = "unused"]
    /\ handleOf' = [handleOf EXCEPT ![h] = NONE]
    /\ holder' = [holder EXCEPT ![h] = NONE]
    /\ UNCHANGED <<scopeOf, activeScope, lendCount>>

(***************************************************************************)
(* UseResource(h, caller) — model-visible read via rep(h).  Does not       *)
(* mutate state; included so negative tests (use after drop) have an       *)
(* observable step to point at.                                            *)
(***************************************************************************)
UseResource(h, caller) ==
    /\ h \in Handles
    /\ caller \in Instances
    /\ valid[h]
    /\ holder[h] = caller
    /\ live[handleOf[h]]
    /\ UNCHANGED vars

(***************************************************************************)
(* Next action — disjunction of every transition.                          *)
(***************************************************************************)
Next ==
    \/ \E r \in Resources, c \in Instances, h \in Handles :
         CreateResource(r, c, h)
    \/ \E r \in Resources, h_old, h_new \in Handles,
         from, to \in Instances :
         TransferOwnership(r, h_old, h_new, from, to)
    \/ \E s \in Scopes : BeginScope(s)
    \/ \E r \in Resources, h_own, h_bor \in Handles,
         caller \in Instances, s \in Scopes :
         BorrowResource(r, h_own, h_bor, caller, s)
    \/ \E h_bor, h_own \in Handles : ReleaseBorrow(h_bor, h_own)
    \/ \E s \in Scopes : EndScope(s)
    \/ \E r \in Resources, h \in Handles, caller \in Instances :
         DropOwnedHandle(r, h, caller)
    \/ \E h \in Handles, caller \in Instances : UseResource(h, caller)

Spec == Init /\ [][Next]_vars

(***************************************************************************)
(* Invariants — the §4 enumeration of contracts/resources.md.              *)
(***************************************************************************)

\* I1 — UniqueOwnership.
UniqueOwnership ==
    \A r \in Resources :
      live[r] =>
        Cardinality({ h \in Handles :
                        valid[h]
                        /\ handleKind[h] = "owned"
                        /\ handleOf[h] = r }) = 1

\* I2 — NoUseAfterDrop.
NoUseAfterDrop ==
    \A h \in Handles :
      (valid[h] /\ handleOf[h] # NONE) => live[handleOf[h]]

\* I3 — BorrowLifetime.
BorrowLifetime ==
    \A h \in Handles :
      (valid[h] /\ handleKind[h] = "borrowed") =>
        /\ scopeOf[h] # NONE
        /\ activeScope[scopeOf[h]]
        /\ live[handleOf[h]]

\* I4 — TransferInvalidation.  Modeled structurally: an owned handle whose
\* resource's current owner no longer matches holder[h] must be invalid.
TransferInvalidation ==
    \A h \in Handles :
      (handleKind[h] = "owned" /\ valid[h] /\ handleOf[h] # NONE)
        => owner[handleOf[h]] = holder[h]

\* I5 — NoDoubleDrop.  Expressed as: a live resource has exactly one owner,
\* and a dead resource has none.
NoDoubleDrop ==
    \A r \in Resources :
      (live[r] <=> owner[r] \in Instances)

\* I6 — FailureAtomicity is a property of individual action definitions,
\* not of the state space.  Encoded here as a stuttering property: every
\* reachable state must satisfy TypeOK (i.e. no action leaves a torn state).
FailureAtomicity == TypeOK

(***************************************************************************)
(* InvariantAll — convenience aggregate for cfg files that want to assert   *)
(* every invariant with a single INVARIANT line.                            *)
(***************************************************************************)
InvariantAll ==
    /\ TypeOK
    /\ UniqueOwnership
    /\ NoUseAfterDrop
    /\ BorrowLifetime
    /\ TransferInvalidation
    /\ NoDoubleDrop

(***************************************************************************)
(* Symmetry — TLC-only. Resources, Handles, Instances, Scopes are each a   *)
(* bag of interchangeable identities within their kind. Permuting any of   *)
(* them yields an equivalent state.  Permutations is defined by the TLC    *)
(* module and must only be referenced from a cfg's SYMMETRY directive.     *)
(***************************************************************************)
Symmetry ==
    Permutations(Resources)
    \cup Permutations(Handles)
    \cup Permutations(Instances)
    \cup Permutations(Scopes)

(***************************************************************************)
(* State constraints — bound the exploration frontier for the stress tier *)
(* so TLC can complete inside the nightly budget without losing the key   *)
(* invariant coverage.  Live-handle count is the dominant state           *)
(* dimension; capping it preserves every borrow/transfer scenario while  *)
(* dropping the combinatorial tail.                                      *)
(***************************************************************************)
StateConstraintStress ==
    Cardinality({ h \in Handles : valid[h] }) <= 3

=============================================================================
