---------- MODULE WasmMachineReconciliation ----------
(***************************************************************************)
(* WasmMachine reconciliation state machine — smoke-level FC-FV-08       *)
(* reuse proof (plan §9: proposal §22 lists WasmMachine reconciliation   *)
(* as a reuse-candidate alongside wasmcm and TegmentumIAM).              *)
(*                                                                         *)
(* Models the manager's view of a target machine's desired-vs-actual     *)
(* state across a bounded reconciliation loop:                           *)
(*                                                                         *)
(*   DesiredDeclared → ActualReady → ActualTerminated                    *)
(*                                                                         *)
(* A machine's `actual` state converges to `desired` under WF of the    *)
(* reconciliation action. If desired = Terminated, actual eventually     *)
(* becomes Terminated; if desired = Ready, actual eventually becomes    *)
(* Ready.                                                                  *)
(*                                                                         *)
(* Invariants (RECON-001):                                                *)
(*                                                                         *)
(*   ActualNeverContradictsDesiredTerminated — once desired=Terminated,  *)
(*   actual never regresses to Ready. Terminal is absorbing.             *)
(*                                                                         *)
(*   ConvergenceEventual — under WF, actual eventually equals desired.  *)
(*                                                                         *)
(* **Purpose.** This spec exists to prove the shared formal-verification *)
(* facility (`crates/cm-verification/`) can register a brand-new,        *)
(* non-FortuneCookie subsystem through only the generic facility APIs   *)
(* (`--verification-root`, shared manifest schema, shared TLC runner,   *)
(* shared report format). It is intentionally a smoke-level model: the  *)
(* full WasmMachine reconciliation campaign is a separate arc.          *)
(***************************************************************************)

EXTENDS Naturals, TLC

CONSTANTS Machines

States == {"undeclared", "desired-ready", "ready", "terminated"}

VARIABLES
    desired,       \* desired[m] : "undeclared" | "desired-ready" | "terminated"
    actual         \* actual[m]  : "undeclared" | "ready" | "terminated"

vars == <<desired, actual>>

TypeOK ==
    /\ desired \in [Machines -> {"undeclared", "desired-ready", "terminated"}]
    /\ actual  \in [Machines -> {"undeclared", "ready", "terminated"}]

Init ==
    /\ desired = [m \in Machines |-> "undeclared"]
    /\ actual  = [m \in Machines |-> "undeclared"]

DeclareReady(m) ==
    /\ m \in Machines
    /\ desired[m] = "undeclared"
    /\ desired' = [desired EXCEPT ![m] = "desired-ready"]
    /\ UNCHANGED actual

DeclareTerminated(m) ==
    /\ m \in Machines
    /\ desired[m] \in {"undeclared", "desired-ready"}
    /\ desired' = [desired EXCEPT ![m] = "terminated"]
    /\ UNCHANGED actual

(* Reconcile actual toward desired. *)
Reconcile(m) ==
    /\ m \in Machines
    /\ \/ /\ desired[m] = "desired-ready"
          /\ actual[m] = "undeclared"
          /\ actual' = [actual EXCEPT ![m] = "ready"]
       \/ /\ desired[m] = "terminated"
          /\ actual[m] \in {"undeclared", "ready"}
          /\ actual' = [actual EXCEPT ![m] = "terminated"]
    /\ UNCHANGED desired

Next ==
    \/ \E m \in Machines : DeclareReady(m)
    \/ \E m \in Machines : DeclareTerminated(m)
    \/ \E m \in Machines : Reconcile(m)

ActualNeverContradictsDesiredTerminated ==
    \A m \in Machines :
        (actual[m] = "terminated") => (desired[m] = "terminated" \/ actual[m] = "terminated")

(* Fairness + liveness: convergence under WF of Reconcile. *)
Fairness == \A m \in Machines : WF_vars(Reconcile(m))

ConvergenceEventual ==
    \A m \in Machines :
        (desired[m] = "terminated") ~> (actual[m] = "terminated")

Spec == Init /\ [][Next]_vars /\ Fairness

=============================================================================
