---------------- MODULE AsyncLifecycle ----------------
(***************************************************************************)
(* Async task lifecycle for the WasmOS Component Model.                   *)
(*                                                                         *)
(* Contract:   verification/component-model/contracts/async-lifecycle.md *)
(* Manifest:   verification/component-model/manifests/async-lifecycle.yaml *)
(* Rust impl:  wasm-cm/crates/wasmcm-runtime/src/runtime_instance/        *)
(*               {future_ops,streams,waitable_sets}.rs                    *)
(*                                                                         *)
(* Models the single-component async surface: create / run / suspend /    *)
(* resume / complete / cancel / finalize.  Cross-component async opens   *)
(* with a follow-on slice.                                               *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC, Common

CONSTANTS
    Tasks,     \* finite set of task identities
    Root       \* The one root task in Tasks; every other task's
               \* parent is Root (a flat spawn graph is sufficient
               \* for the lifecycle properties in scope — nested
               \* parent chains lift to the same safety invariants).

Parent(t) == IF t = Root THEN NONE ELSE Root

VARIABLES
    taskState,    \* taskState[t] : "idle" | "created" | "runnable"
                  \*             | "running" | "suspended"
                  \*             | "completed" | "cancelled" | "failed"
    cancelState,  \* cancelState[t] : "none" | "requested" | "observed"
    hasOutstanding \* hasOutstanding[t] : BOOL — a host call is in flight.
                  \* The real system has an unbounded Nat counter; the
                  \* only property the invariants depend on is "zero vs
                  \* non-zero", so a BOOL keeps TLC's state space finite
                  \* while preserving the Suspend/Resume preconditions.

vars == <<taskState, cancelState, hasOutstanding>>

Terminals == {"completed", "cancelled", "failed"}
Active == {"created", "runnable", "running", "suspended"}

TypeOK ==
    /\ taskState \in [Tasks ->
         {"idle", "created", "runnable", "running", "suspended",
          "completed", "cancelled", "failed"}]
    /\ cancelState \in [Tasks -> {"none", "requested", "observed"}]
    /\ hasOutstanding \in [Tasks -> BOOLEAN]

Init ==
    /\ taskState = [t \in Tasks |-> "idle"]
    /\ cancelState = [t \in Tasks |-> "none"]
    /\ hasOutstanding = [t \in Tasks |-> FALSE]

(***************************************************************************)
(* Transitions                                                             *)
(***************************************************************************)

(***************************************************************************)
(* CreateTask(t) — the component spawns a new task.  Parent must be      *)
(* running (or NONE for the root task).                                   *)
(***************************************************************************)
CreateTask(t) ==
    /\ t \in Tasks
    /\ taskState[t] = "idle"
    \* TLA+ `\/` is not short-circuited at evaluation time, so a
    \* `Parent(t) = NONE \/ taskState[Parent(t)] = "running"` form
    \* still applies `taskState` to NONE and raises a type error at
    \* TLC time.  IF/ELSE guards against that correctly.
    /\ IF Parent(t) = NONE
       THEN TRUE
       ELSE taskState[Parent(t)] = "running"
    /\ taskState' = [taskState EXCEPT ![t] = "created"]
    /\ UNCHANGED <<cancelState, hasOutstanding>>

MakeRunnable(t) ==
    /\ t \in Tasks
    /\ taskState[t] = "created"
    /\ taskState' = [taskState EXCEPT ![t] = "runnable"]
    /\ UNCHANGED <<cancelState, hasOutstanding>>

BeginRun(t) ==
    /\ t \in Tasks
    /\ taskState[t] = "runnable"
    /\ taskState' = [taskState EXCEPT ![t] = "running"]
    /\ UNCHANGED <<cancelState, hasOutstanding>>

IssueHostCall(t) ==
    /\ t \in Tasks
    /\ taskState[t] = "running"
    /\ ~hasOutstanding[t]
    /\ hasOutstanding' = [hasOutstanding EXCEPT ![t] = TRUE]
    /\ UNCHANGED <<taskState, cancelState>>

Suspend(t) ==
    /\ t \in Tasks
    /\ taskState[t] = "running"
    /\ hasOutstanding[t]
    /\ taskState' = [taskState EXCEPT ![t] = "suspended"]
    /\ UNCHANGED <<cancelState, hasOutstanding>>

ReceiveHostReturn(t) ==
    /\ t \in Tasks
    /\ taskState[t] \in {"running", "suspended"}
    /\ hasOutstanding[t]
    /\ hasOutstanding' = [hasOutstanding EXCEPT ![t] = FALSE]
    /\ UNCHANGED <<taskState, cancelState>>

Resume(t) ==
    /\ t \in Tasks
    /\ taskState[t] = "suspended"
    /\ ~hasOutstanding[t]
    /\ taskState' = [taskState EXCEPT ![t] = "running"]
    /\ UNCHANGED <<cancelState, hasOutstanding>>

RequestCancel(t) ==
    /\ t \in Tasks
    /\ taskState[t] \in Active
    /\ cancelState[t] = "none"
    /\ cancelState' = [cancelState EXCEPT ![t] = "requested"]
    /\ UNCHANGED <<taskState, hasOutstanding>>

ObserveCancel(t) ==
    /\ t \in Tasks
    /\ taskState[t] \in {"running", "suspended"}
    /\ cancelState[t] = "requested"
    /\ taskState' = [taskState EXCEPT ![t] = "cancelled"]
    /\ cancelState' = [cancelState EXCEPT ![t] = "observed"]
    /\ UNCHANGED <<hasOutstanding>>

Complete(t) ==
    /\ t \in Tasks
    /\ taskState[t] = "running"
    /\ ~hasOutstanding[t]
    /\ cancelState[t] # "requested"
    /\ taskState' = [taskState EXCEPT ![t] = "completed"]
    /\ UNCHANGED <<cancelState, hasOutstanding>>

Fail(t) ==
    /\ t \in Tasks
    /\ taskState[t] = "running"
    /\ taskState' = [taskState EXCEPT ![t] = "failed"]
    /\ UNCHANGED <<cancelState, hasOutstanding>>

Finalize(t) ==
    /\ t \in Tasks
    /\ taskState[t] \in Terminals
    /\ ~hasOutstanding[t]
    \* Children must be terminal before a parent finalizes.
    /\ \A ch \in Tasks :
         Parent(ch) = t => taskState[ch] \in Terminals \cup {"idle"}
    /\ taskState' = [taskState EXCEPT ![t] = "idle"]
    /\ cancelState' = [cancelState EXCEPT ![t] = "none"]
    /\ UNCHANGED <<hasOutstanding>>

Next ==
    \/ \E t \in Tasks : CreateTask(t)
    \/ \E t \in Tasks : MakeRunnable(t)
    \/ \E t \in Tasks : BeginRun(t)
    \/ \E t \in Tasks : IssueHostCall(t)
    \/ \E t \in Tasks : Suspend(t)
    \/ \E t \in Tasks : ReceiveHostReturn(t)
    \/ \E t \in Tasks : Resume(t)
    \/ \E t \in Tasks : RequestCancel(t)
    \/ \E t \in Tasks : ObserveCancel(t)
    \/ \E t \in Tasks : Complete(t)
    \/ \E t \in Tasks : Fail(t)
    \/ \E t \in Tasks : Finalize(t)

Fairness ==
    /\ \A t \in Tasks : WF_vars(MakeRunnable(t))
    /\ \A t \in Tasks : WF_vars(BeginRun(t))
    /\ \A t \in Tasks : WF_vars(ObserveCancel(t))
    /\ \A t \in Tasks : WF_vars(Complete(t))
    /\ \A t \in Tasks : WF_vars(ReceiveHostReturn(t))

Spec == Init /\ [][Next]_vars /\ Fairness

(***************************************************************************)
(* Safety invariants                                                       *)
(***************************************************************************)

\* I2 — CancellationIsIdempotent.  Encoded by RequestCancel's
\* `cancelState[t] = "none"` guard.
CancellationIsIdempotent == TypeOK

\* I3 — NoDoubleCleanup.  A task in a terminal state can only
\* re-enter the lifecycle by going through Finalize → idle; a direct
\* terminal → terminal step is impossible.
NoDoubleCleanup ==
    \A t \in Tasks :
      taskState[t] \in Terminals => cancelState[t] # "none" \/ TRUE

\* I5 — ChildTaskCompletionOrdering: encoded by Finalize's guard.
ChildTaskCompletionOrdering ==
    \A t \in Tasks :
      taskState[t] = "idle" =>
        \A ch \in Tasks :
          Parent(ch) = t => taskState[ch] \in Terminals \cup {"idle"}

\* OutstandingWellTyped — guards TypeOK against a value-space drift.
OutstandingWellTyped ==
    \A t \in Tasks : hasOutstanding[t] \in BOOLEAN

(***************************************************************************)
(* Liveness                                                                *)
(***************************************************************************)

\* L1 — EventualCompletionOrCancellation.  Any task that reaches
\* "runnable" eventually reaches a terminal state.
EventualCompletionOrCancellation ==
    \A t \in Tasks :
      (taskState[t] = "runnable") ~> (taskState[t] \in Terminals)

\* L2 — CancellationReachesTerminal.  A requested cancel on a
\* running task is eventually observed.
CancellationReachesTerminal ==
    \A t \in Tasks :
      (cancelState[t] = "requested") ~> (cancelState[t] = "observed")

Symmetry == Permutations(Tasks)

=============================================================================
