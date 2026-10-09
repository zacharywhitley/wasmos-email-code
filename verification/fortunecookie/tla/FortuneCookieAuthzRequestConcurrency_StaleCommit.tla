----- MODULE FortuneCookieAuthzRequestConcurrency_StaleCommit -----
(***************************************************************************)
(* Mutant: a buggy CommitPending that applies a proposal even when the  *)
(* store has moved on under it. Skips the §47 expected_version check.    *)
(*                                                                         *)
(* Expected TLC behavior: AtMostOneCommitPerRequest violation OR         *)
(* OutcomeCorrespondence violation — two commits against the same      *)
(* request produce a double-terminal state. The intended property we   *)
(* want to see broken is AtMostOneCommitPerRequest, since the second    *)
(* commit from a stale proposer can overwrite the first proposer's     *)
(* terminal state.                                                       *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Requests, Callers, MaxVersion

TargetTerminals == {"allowed", "denied", "cancelled"}

Proposals == [caller: Callers,
              request: Requests,
              target: TargetTerminals,
              expected_version: 0..MaxVersion]

VARIABLES
    state,
    outcome,
    version,
    pending,
    committed

vars == <<state, outcome, version, pending, committed>>

TypeOK ==
    /\ state   \in [Requests -> {"waiting", "allowed", "denied", "expired", "cancelled"}]
    /\ outcome \in [Requests -> {"none", "allowed-outcome", "denied-outcome"}]
    /\ version \in [Requests -> 0..MaxVersion]
    /\ pending \subseteq Proposals
    /\ committed \in [Requests -> 0..MaxVersion]

OutcomeCorrespondence ==
    \A r \in Requests :
        /\ (state[r] = "waiting")   => (outcome[r] = "none")
        /\ (state[r] = "allowed")   => (outcome[r] = "allowed-outcome")
        /\ (state[r] = "denied")    => (outcome[r] = "denied-outcome")
        /\ (state[r] = "expired")   => (outcome[r] = "none")
        /\ (state[r] = "cancelled") => (outcome[r] = "none")

AtMostOneCommitPerRequest ==
    \A r \in Requests : committed[r] <= 1

Init ==
    /\ state     = [r \in Requests |-> "waiting"]
    /\ outcome   = [r \in Requests |-> "none"]
    /\ version   = [r \in Requests |-> 0]
    /\ pending   = {}
    /\ committed = [r \in Requests |-> 0]

HasPending(c, r) ==
    \E p \in pending : p.caller = c /\ p.request = r

OutcomeFor(target) ==
    IF target = "allowed" THEN "allowed-outcome"
    ELSE IF target = "denied" THEN "denied-outcome"
    ELSE "none"

Propose(c, r, target) ==
    /\ c \in Callers
    /\ r \in Requests
    /\ target \in TargetTerminals
    /\ ~HasPending(c, r)
    /\ pending' = pending \cup {[caller |-> c,
                                 request |-> r,
                                 target |-> target,
                                 expected_version |-> version[r]]}
    /\ UNCHANGED <<state, outcome, version, committed>>

\* === MUTATION ============================================================
\* Buggy commit: no version check and no state check. Any pending
\* proposal can commit at any time.
CommitPending_Buggy(p) ==
    /\ p \in pending
    /\ version[p.request] < MaxVersion
    /\ state'     = [state   EXCEPT ![p.request] = p.target]
    /\ outcome'   = [outcome EXCEPT ![p.request] = OutcomeFor(p.target)]
    /\ version'   = [version EXCEPT ![p.request] = version[p.request] + 1]
    /\ pending'   = pending \ {p}
    /\ committed' = [committed EXCEPT ![p.request] = committed[p.request] + 1]
\* === END MUTATION =========================================================

RejectPending(p) ==
    /\ p \in pending
    /\ \/ state[p.request] # "waiting"
       \/ version[p.request] # p.expected_version
    /\ pending' = pending \ {p}
    /\ UNCHANGED <<state, outcome, version, committed>>

Next ==
    \/ \E c \in Callers, r \in Requests, t \in TargetTerminals : Propose(c, r, t)
    \/ \E p \in pending : CommitPending_Buggy(p)
    \/ \E p \in pending : RejectPending(p)

Spec == Init /\ [][Next]_vars

Symmetry ==
    Permutations(Requests) \cup Permutations(Callers)

=============================================================================
