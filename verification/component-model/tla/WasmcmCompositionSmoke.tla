---------- MODULE WasmcmCompositionSmoke ----------
(***************************************************************************)
(* wasmcm composition smoke — FC-FV-08 reuse proof per plan §9's exit    *)
(* gate wording.                                                          *)
(*                                                                         *)
(* Plan §9:                                                                *)
(*                                                                         *)
(*   "A worked example proving §22 reusability: register one              *)
(*    additional WasmOS subsystem's manifest (candidate: wasmcm or       *)
(*    WasmMachine reconciliation) end-to-end using only generic         *)
(*    facility APIs, with no FortuneCookie-specific code paths           *)
(*    touched."                                                            *)
(*                                                                         *)
(* This spec is NEW, added post-FC inside `verification/component-model/` *)
(* — the existing wasmcm verification root — to demonstrate that the    *)
(* shared facility accepts a new manifest under an existing subsystem   *)
(* without any orchestrator modification. The manifest ID is             *)
(* `cm.wasmcm-composition-smoke`.                                         *)
(*                                                                         *)
(* Model: a bounded wasmcm composition where N components link via      *)
(* O interfaces. Composition is deterministic and monotonic — once a    *)
(* component is linked, it stays linked. The invariant is that every   *)
(* linked component had its import satisfied by a provider that was   *)
(* also linked. (This is intentionally a smoke-level property, not a   *)
(* full compose correctness spec.)                                         *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Components, Interfaces

VARIABLES
    linked,          \* linked[c]        : BOOLEAN
    provides,        \* provides[c]      : subset of Interfaces
    imports          \* imports[c]       : subset of Interfaces

vars == <<linked, provides, imports>>

TypeOK ==
    /\ linked \in [Components -> BOOLEAN]
    /\ provides \in [Components -> SUBSET Interfaces]
    /\ imports \in [Components -> SUBSET Interfaces]

Init ==
    /\ linked = [c \in Components |-> FALSE]
    /\ provides \in [Components -> SUBSET Interfaces]
    /\ imports \in [Components -> SUBSET Interfaces]

Link(c) ==
    /\ c \in Components
    /\ ~linked[c]
    /\ \A i \in imports[c] :
         \E c2 \in Components :
           linked[c2] /\ i \in provides[c2]
    /\ linked' = [linked EXCEPT ![c] = TRUE]
    /\ UNCHANGED <<provides, imports>>

Next == \E c \in Components : Link(c)

ImportsSatisfiedWhenLinked ==
    \A c \in Components :
        linked[c] =>
            \A i \in imports[c] :
                \E c2 \in Components :
                    linked[c2] /\ i \in provides[c2]

Spec == Init /\ [][Next]_vars

Symmetry == Permutations(Components) \cup Permutations(Interfaces)

=============================================================================
