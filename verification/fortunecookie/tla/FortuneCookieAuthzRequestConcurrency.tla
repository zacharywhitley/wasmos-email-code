---------- MODULE FortuneCookieAuthzRequestConcurrency ----------
(***************************************************************************)
(* FortuneCookie authz-request lifecycle under concurrent CAS proposals.  *)
(* Extends FortuneCookieAuthzRequest.tla with FC-0029 §47 optimistic      *)
(* concurrency semantics:                                                 *)
(*                                                                         *)
(*   Propose(c, r, target)                                                *)
(*     Caller c stages an intended terminal transition for request r at  *)
(*     the current version. Store state unchanged.                        *)
(*                                                                         *)
(*   CommitPending(p)                                                     *)
(*     A pending proposal is applied iff the store's current version    *)
(*     still matches the proposal's expected_version. On success,       *)
(*     state/outcome advance and version bumps.                           *)
(*                                                                         *)
(*   RejectPending(p)                                                     *)
(*     The proposal is dropped because the store has moved on under it  *)
(*     (another caller committed first, or the request is terminal).    *)
(*     Store state unchanged.                                             *)
(*                                                                         *)
(* The §47 invariants proved here:                                         *)
(*                                                                         *)
(*   AtMostOneCommitPerRequest — if two callers race, exactly one       *)
(*   proposal commits per request.                                        *)
(*                                                                         *)
(*   OutcomeCorrespondence — preserved under concurrent proposals.      *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Requests, Callers, MaxVersion

TargetTerminals == {"allowed", "denied", "cancelled"}

(* A pending proposal: who, what, when. *)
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

(* §47 invariant — at most one proposal commits per request. *)
AtMostOneCommitPerRequest ==
    \A r \in Requests : committed[r] <= 1

Init ==
    /\ state     = [r \in Requests |-> "waiting"]
    /\ outcome   = [r \in Requests |-> "none"]
    /\ version   = [r \in Requests |-> 0]
    /\ pending   = {}
    /\ committed = [r \in Requests |-> 0]

(* Does caller c already have a pending proposal for request r?  Each *)
(* actor may hold at most one proposal per (c, r) pair at a time.    *)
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

CommitPending(p) ==
    /\ p \in pending
    /\ state[p.request] = "waiting"
    /\ version[p.request] = p.expected_version
    /\ version[p.request] < MaxVersion
    /\ state'     = [state   EXCEPT ![p.request] = p.target]
    /\ outcome'   = [outcome EXCEPT ![p.request] = OutcomeFor(p.target)]
    /\ version'   = [version EXCEPT ![p.request] = version[p.request] + 1]
    /\ pending'   = pending \ {p}
    /\ committed' = [committed EXCEPT ![p.request] = committed[p.request] + 1]

RejectPending(p) ==
    /\ p \in pending
    /\ \/ state[p.request] # "waiting"
       \/ version[p.request] # p.expected_version
    /\ pending' = pending \ {p}
    /\ UNCHANGED <<state, outcome, version, committed>>

Next ==
    \/ \E c \in Callers, r \in Requests, t \in TargetTerminals : Propose(c, r, t)
    \/ \E p \in pending : CommitPending(p)
    \/ \E p \in pending : RejectPending(p)

Spec == Init /\ [][Next]_vars

Symmetry ==
    Permutations(Requests) \cup Permutations(Callers)

=============================================================================
