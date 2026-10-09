---------- MODULE FortuneCookieDependencies ----------
(***************************************************************************)
(* FortuneCookie requirement-dependency readiness.                        *)
(*                                                                         *)
(* Models the FC-0029 requirement-satisfaction gate between a request's *)
(* requirements and its terminal transition to Allowed. A request may   *)
(* commit to Allowed only when all its requirements are satisfied.      *)
(*                                                                         *)
(* Dependencies here are flat (per-request set of requirements), not     *)
(* multi-level DAGs. Nested dependencies between requests (one request  *)
(* needs another's outcome) are abstracted — those become their own     *)
(* model if a future slice (FC-FV-07) needs them.                        *)
(*                                                                         *)
(* Invariants:                                                             *)
(*                                                                         *)
(*   DEP-001 — AllowOnlyWhenReady. A request in state Allowed has every *)
(*   requirement satisfied. (The outcome layer gates the terminal        *)
(*   transition on readiness.)                                             *)
(*                                                                         *)
(*   DEP-002 — RequirementSatisfactionMonotone. Once a requirement is    *)
(*   satisfied, it stays satisfied until its parent request terminates. *)
(*                                                                         *)
(* Not modeled here: resolver fairness, dependency cycles between        *)
(* requests, cancellation of in-flight resolver work. FC-FV-07 extends.  *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    Requests,       \* finite set of request identifiers
    Requirements,   \* finite set of requirement identifiers
    MaxVersion

VARIABLES
    state,          \* state[r]        : request state
    outcome,        \* outcome[r]      : request outcome
    version,        \* version[r]      : §47 version
    satisfied,      \* satisfied[r][q] : BOOLEAN — req q of request r
    reqOf           \* reqOf[q]        : Requests — which request owns q

vars == <<state, outcome, version, satisfied, reqOf>>

States == {"waiting", "allowed", "denied", "expired", "cancelled"}
Outcomes == {"none", "allowed-outcome", "denied-outcome"}

TypeOK ==
    /\ state   \in [Requests -> States]
    /\ outcome \in [Requests -> Outcomes]
    /\ version \in [Requests -> 0..MaxVersion]
    /\ satisfied \in [Requests -> [Requirements -> BOOLEAN]]
    /\ reqOf \in [Requirements -> Requests]

OutcomeCorrespondence ==
    \A r \in Requests :
        /\ (state[r] = "waiting")   => (outcome[r] = "none")
        /\ (state[r] = "allowed")   => (outcome[r] = "allowed-outcome")
        /\ (state[r] = "denied")    => (outcome[r] = "denied-outcome")
        /\ (state[r] = "expired")   => (outcome[r] = "none")
        /\ (state[r] = "cancelled") => (outcome[r] = "none")

(* DEP-001 — Allow requires every requirement of the request to be     *)
(* satisfied.                                                            *)
AllowOnlyWhenReady ==
    \A r \in Requests :
        state[r] = "allowed" =>
            \A q \in Requirements :
                reqOf[q] = r => satisfied[r][q]

(* Helper: all requirements of request r are satisfied. *)
AllReady(r) ==
    \A q \in Requirements : (reqOf[q] = r) => satisfied[r][q]

Init ==
    /\ state     = [r \in Requests |-> "waiting"]
    /\ outcome   = [r \in Requests |-> "none"]
    /\ version   = [r \in Requests |-> 0]
    /\ satisfied = [r \in Requests |-> [q \in Requirements |-> FALSE]]
    /\ reqOf \in [Requirements -> Requests]

(* A resolver reports a satisfied value for one requirement. *)
Satisfy(q) ==
    /\ q \in Requirements
    /\ state[reqOf[q]] = "waiting"
    /\ ~satisfied[reqOf[q]][q]
    /\ satisfied' = [satisfied EXCEPT ![reqOf[q]][q] = TRUE]
    /\ UNCHANGED <<state, outcome, version, reqOf>>

(* Transition the request to Allowed. Guarded by DEP-001 readiness. *)
Allow(r) ==
    /\ r \in Requests
    /\ state[r] = "waiting"
    /\ AllReady(r)
    /\ version[r] < MaxVersion
    /\ state'   = [state   EXCEPT ![r] = "allowed"]
    /\ outcome' = [outcome EXCEPT ![r] = "allowed-outcome"]
    /\ version' = [version EXCEPT ![r] = version[r] + 1]
    /\ UNCHANGED <<satisfied, reqOf>>

(* Any terminal transition OTHER than Allow is permitted at any time   *)
(* a request is Waiting, regardless of requirement readiness.          *)
Deny(r) ==
    /\ r \in Requests
    /\ state[r] = "waiting"
    /\ version[r] < MaxVersion
    /\ state'   = [state   EXCEPT ![r] = "denied"]
    /\ outcome' = [outcome EXCEPT ![r] = "denied-outcome"]
    /\ version' = [version EXCEPT ![r] = version[r] + 1]
    /\ UNCHANGED <<satisfied, reqOf>>

Expire(r) ==
    /\ r \in Requests
    /\ state[r] = "waiting"
    /\ version[r] < MaxVersion
    /\ state'   = [state   EXCEPT ![r] = "expired"]
    /\ version' = [version EXCEPT ![r] = version[r] + 1]
    /\ UNCHANGED <<outcome, satisfied, reqOf>>

Cancel(r) ==
    /\ r \in Requests
    /\ state[r] = "waiting"
    /\ version[r] < MaxVersion
    /\ state'   = [state   EXCEPT ![r] = "cancelled"]
    /\ version' = [version EXCEPT ![r] = version[r] + 1]
    /\ UNCHANGED <<outcome, satisfied, reqOf>>

Next ==
    \/ \E q \in Requirements : Satisfy(q)
    \/ \E r \in Requests : Allow(r)
    \/ \E r \in Requests : Deny(r)
    \/ \E r \in Requests : Expire(r)
    \/ \E r \in Requests : Cancel(r)

(* DEP-005 — eventual progress.  Every request that enters Waiting   *)
(* eventually reaches a terminal state, under weak fairness of the  *)
(* terminating actions. The fairness is explicit — a scheduler that  *)
(* starves Allow/Deny/Expire/Cancel can keep a request Waiting      *)
(* forever; the real fc-authz-manager relies on the §63 wake        *)
(* registry + the clock-driven expire path to produce the fairness. *)
EventuallyTerminal ==
    \A r \in Requests : <>(state[r] # "waiting")

(* Fairness assumption: at least one of the terminating actions is  *)
(* weakly-fair-scheduled for every Request. This models the manager *)
(* always eventually offering progress — the clock will fire        *)
(* Expire(r) under its deadline, or an operator will Cancel. The   *)
(* `Allow(r)` branch is strongly conditioned on AllReady so it is   *)
(* only live under additional resolver fairness, which this         *)
(* fairness clause abstracts away.                                   *)
Fairness ==
    \A r \in Requests :
        WF_vars(Deny(r) \/ Expire(r) \/ Cancel(r))

Spec == Init /\ [][Next]_vars /\ Fairness

Symmetry ==
    Permutations(Requests) \cup Permutations(Requirements)

=============================================================================
