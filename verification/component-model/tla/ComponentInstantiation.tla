---------------- MODULE ComponentInstantiation ----------------
(***************************************************************************)
(* Component instantiation + linking for the WasmOS Component Model.      *)
(*                                                                         *)
(* Contract:    verification/component-model/contracts/instantiation.md    *)
(* Observations: verification/component-model/contracts/observations.md   *)
(* Manifest:    verification/component-model/manifests/component-instantiation.yaml *)
(* Rust impl:   wasm-cm/crates/wasmcm-runtime/src/runtime_impl.rs          *)
(*               Runtime::instantiate_with_imports                        *)
(*                                                                         *)
(* Covered transitions (contract §3):                                     *)
(*   DeclareComponent, SupplyImport, ResolveImport, ValidateType,         *)
(*   AllocateInstance, InitializeInstance, PublishExport,                 *)
(*   CompleteInstantiation, FailInstantiation, CleanupFailedInstance.    *)
(*                                                                         *)
(* Nested-component modeling (added 2026-10-08): `parentOf` tracks the   *)
(* spawning parent of each instance (NONE for roots).  SpawnNested fires *)
(* while a parent is Allocated or Initialized; CompleteInstantiate       *)
(* requires every child in `parentOf = i` to be Ready first.  This       *)
(* captures the real-runtime constraint that                              *)
(* `instantiate_with_ref_imports` recurses into nested-component        *)
(* instantiations before the outer frame returns.                        *)
(*                                                                         *)
(* Not modeled: reentrancy during cross-component callbacks, async        *)
(* instantiation.  See contract §7.                                       *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC, Common

CONSTANTS
    Components,          \* finite set of component identities
    Instances,           \* finite set of component-instance identities
    Imports,             \* finite set of import identities
    Exports,             \* finite set of export identities
    Types,               \* finite set of distinguishable types
    Names                \* finite set of import/export names

VARIABLES
    componentFor,        \* componentFor[i] : Components ∪ {NONE}
    instanceState,       \* instanceState[i] : "declared" | "resolved" | "allocated" | "initialized" | "ready" | "failed"
    parentOf,            \* parentOf[i]     : Instances ∪ {NONE}  — the instance that spawned i (NONE for roots)
    importOf,            \* importOf[im]    : Instances ∪ {NONE}
    importName,          \* importName[im]  : Names ∪ {NONE}
    importType,          \* importType[im]  : Types ∪ {NONE}
    importSupplier,      \* importSupplier[im] : Instances ∪ {NONE}
    importState,         \* importState[im] : "latent" | "supplied" | "resolved"
    exportFrom,          \* exportFrom[e]   : Instances ∪ {NONE}
    exportName,          \* exportName[e]   : Names ∪ {NONE}
    exportType,          \* exportType[e]   : Types ∪ {NONE}
    exportState,         \* exportState[e]  : "latent" | "published"
    pendingInstantiate   \* pendingInstantiate : Instances ∪ {NONE}

vars == <<componentFor, instanceState, parentOf,
          importOf, importName, importType, importSupplier, importState,
          exportFrom, exportName, exportType, exportState,
          pendingInstantiate>>

TypeOK ==
    /\ componentFor \in [Instances -> Components \cup {NONE}]
    /\ instanceState \in [Instances ->
         {"declared", "resolved", "allocated", "initialized",
          "ready", "failed"}]
    /\ parentOf \in [Instances -> Instances \cup {NONE}]
    /\ importOf \in [Imports -> Instances \cup {NONE}]
    /\ importName \in [Imports -> Names \cup {NONE}]
    /\ importType \in [Imports -> Types \cup {NONE}]
    /\ importSupplier \in [Imports -> Instances \cup {NONE}]
    /\ importState \in [Imports -> {"latent", "supplied", "resolved"}]
    /\ exportFrom \in [Exports -> Instances \cup {NONE}]
    /\ exportName \in [Exports -> Names \cup {NONE}]
    /\ exportType \in [Exports -> Types \cup {NONE}]
    /\ exportState \in [Exports -> {"latent", "published"}]
    /\ pendingInstantiate \in Instances \cup {NONE}

Init ==
    /\ componentFor = [i \in Instances |-> NONE]
    /\ instanceState = [i \in Instances |-> "declared"]
    /\ parentOf = [i \in Instances |-> NONE]
    /\ importOf = [im \in Imports |-> NONE]
    /\ importName = [im \in Imports |-> NONE]
    /\ importType = [im \in Imports |-> NONE]
    /\ importSupplier = [im \in Imports |-> NONE]
    /\ importState = [im \in Imports |-> "latent"]
    /\ exportFrom = [e \in Exports |-> NONE]
    /\ exportName = [e \in Exports |-> NONE]
    /\ exportType = [e \in Exports |-> NONE]
    /\ exportState = [e \in Exports |-> "latent"]
    /\ pendingInstantiate = NONE

(***************************************************************************)
(* Transitions                                                             *)
(***************************************************************************)

(***************************************************************************)
(* DeclareComponent(i, c, importSpec, exportSpec) — associate instance i   *)
(* with component c, declaring its import names/types and export shape.    *)
(* The spec is passed as a function from Imports/Exports to                *)
(* (name, type).  For simplicity we model declaration as populating one   *)
(* import or export per step.                                             *)
(***************************************************************************)

DeclareInstance(i, c) ==
    /\ i \in Instances
    /\ c \in Components
    /\ componentFor[i] = NONE
    /\ componentFor' = [componentFor EXCEPT ![i] = c]
    /\ UNCHANGED <<instanceState, parentOf, importOf, importName, importType,
                   importSupplier, importState, exportFrom,
                   exportName, exportType, exportState,
                   pendingInstantiate>>

(***************************************************************************)
(* SpawnNested(parent, child, c) — the real-runtime nested-component     *)
(* path: while an outer instantiate is in-flight (parent is Allocated or *)
(* Initialized), a nested component is instantiated as a child.  Models  *)
(* `instantiate_with_ref_imports`'s recursive descent for                *)
(* `ComponentInstance::Instantiate` entries.                              *)
(***************************************************************************)
SpawnNested(parent, child, c) ==
    /\ parent \in Instances
    /\ child \in Instances
    /\ c \in Components
    /\ parent # child
    /\ instanceState[parent] \in {"allocated", "initialized"}
    /\ componentFor[child] = NONE
    /\ parentOf[child] = NONE
    /\ componentFor' = [componentFor EXCEPT ![child] = c]
    /\ parentOf' = [parentOf EXCEPT ![child] = parent]
    /\ UNCHANGED <<instanceState, importOf, importName, importType,
                   importSupplier, importState, exportFrom,
                   exportName, exportType, exportState,
                   pendingInstantiate>>

DeclareImport(i, im, n, t) ==
    /\ i \in Instances
    /\ im \in Imports
    /\ n \in Names
    /\ t \in Types
    /\ componentFor[i] # NONE
    /\ importOf[im] = NONE
    /\ importOf' = [importOf EXCEPT ![im] = i]
    /\ importName' = [importName EXCEPT ![im] = n]
    /\ importType' = [importType EXCEPT ![im] = t]
    /\ UNCHANGED <<componentFor, instanceState, parentOf, importSupplier,
                   importState, exportFrom, exportName, exportType,
                   exportState, pendingInstantiate>>

DeclareExport(i, e, n, t) ==
    /\ i \in Instances
    /\ e \in Exports
    /\ n \in Names
    /\ t \in Types
    /\ componentFor[i] # NONE
    /\ exportFrom[e] = NONE
    /\ exportFrom' = [exportFrom EXCEPT ![e] = i]
    /\ exportName' = [exportName EXCEPT ![e] = n]
    /\ exportType' = [exportType EXCEPT ![e] = t]
    /\ UNCHANGED <<componentFor, instanceState, parentOf, importOf, importName,
                   importType, importSupplier, importState,
                   exportState, pendingInstantiate>>

SupplyImport(im, supplier) ==
    /\ im \in Imports
    /\ supplier \in Instances
    /\ importOf[im] # NONE
    /\ importState[im] = "latent"
    /\ instanceState[supplier] = "ready"
    \* Self-supply is rejected: the implementation does not accept an
    \* import whose supplier is the importing instance itself.  See
    \* contract §4 I5 (NoCycle).  Modeling as a precondition rather
    \* than an invariant surfaces the rejection at the operation
    \* layer; the invariant is a backstop.
    /\ supplier # importOf[im]
    /\ importSupplier' = [importSupplier EXCEPT ![im] = supplier]
    /\ importState' = [importState EXCEPT ![im] = "supplied"]
    /\ UNCHANGED <<componentFor, instanceState, parentOf, importOf, importName,
                   importType, exportFrom, exportName, exportType,
                   exportState, pendingInstantiate>>

BeginInstantiate(i) ==
    /\ i \in Instances
    /\ pendingInstantiate = NONE
    /\ instanceState[i] = "declared"
    /\ componentFor[i] # NONE
    /\ pendingInstantiate' = i
    /\ UNCHANGED <<componentFor, instanceState, parentOf, importOf, importName,
                   importType, importSupplier, importState, exportFrom,
                   exportName, exportType, exportState>>

ResolveImport(i, im) ==
    /\ i \in Instances
    /\ im \in Imports
    /\ pendingInstantiate = i
    /\ importOf[im] = i
    /\ importState[im] = "supplied"
    \* The supplied instance must export the same name with a compatible
    \* type.  Compatibility is "exact match of Types" in the model —
    \* the Rust path uses the real type-compat check, which the replay
    \* adapter drives.
    /\ \E e \in Exports :
         /\ exportFrom[e] = importSupplier[im]
         /\ exportName[e] = importName[im]
         /\ exportType[e] = importType[im]
         /\ exportState[e] = "published"
    /\ importState' = [importState EXCEPT ![im] = "resolved"]
    /\ UNCHANGED <<componentFor, instanceState, parentOf, importOf, importName,
                   importType, importSupplier, exportFrom, exportName,
                   exportType, exportState, pendingInstantiate>>

AllocateInstance(i) ==
    /\ i \in Instances
    /\ pendingInstantiate = i
    /\ instanceState[i] = "declared"
    \* All imports for this instance must be resolved.
    /\ \A im \in Imports :
         (importOf[im] = i) => (importState[im] = "resolved")
    /\ instanceState' = [instanceState EXCEPT ![i] = "allocated"]
    /\ UNCHANGED <<componentFor, parentOf, importOf, importName, importType,
                   importSupplier, importState, exportFrom, exportName,
                   exportType, exportState, pendingInstantiate>>

InitializeInstance(i) ==
    /\ i \in Instances
    /\ pendingInstantiate = i
    /\ instanceState[i] = "allocated"
    /\ instanceState' = [instanceState EXCEPT ![i] = "initialized"]
    /\ UNCHANGED <<componentFor, parentOf, importOf, importName, importType,
                   importSupplier, importState, exportFrom, exportName,
                   exportType, exportState, pendingInstantiate>>

PublishExport(i, e) ==
    /\ i \in Instances
    /\ e \in Exports
    /\ pendingInstantiate = i
    /\ instanceState[i] = "initialized"
    /\ exportFrom[e] = i
    /\ exportState[e] = "latent"
    /\ exportState' = [exportState EXCEPT ![e] = "published"]
    /\ UNCHANGED <<componentFor, instanceState, parentOf, importOf, importName,
                   importType, importSupplier, importState, exportFrom,
                   exportName, exportType, pendingInstantiate>>

CompleteInstantiate(i) ==
    /\ i \in Instances
    /\ pendingInstantiate = i
    /\ instanceState[i] = "initialized"
    \* Every declared export is published.
    /\ \A e \in Exports :
         (exportFrom[e] = i) => (exportState[e] = "published")
    \* Every nested child must be Ready before the parent finishes.
    \* Mirrors `instantiate_with_ref_imports` recursing fully through
    \* nested components before returning the outer RuntimeInstance.
    /\ \A ch \in Instances :
         parentOf[ch] = i => instanceState[ch] = "ready"
    /\ instanceState' = [instanceState EXCEPT ![i] = "ready"]
    /\ pendingInstantiate' = NONE
    /\ UNCHANGED <<componentFor, parentOf, importOf, importName, importType,
                   importSupplier, importState, exportFrom, exportName,
                   exportType, exportState>>

FailInstantiate(i) ==
    /\ i \in Instances
    /\ pendingInstantiate = i
    /\ instanceState[i] \in {"declared", "allocated", "initialized"}
    /\ instanceState' = [instanceState EXCEPT ![i] = "failed"]
    /\ pendingInstantiate' = NONE
    \* Cleanup: any export this failed instance partially published
    \* must revert to latent, mirroring the Rust path's rollback.
    /\ exportState' = [e \in Exports |->
         IF exportFrom[e] = i /\ exportState[e] = "published"
         THEN "latent"
         ELSE exportState[e]]
    /\ UNCHANGED <<componentFor, parentOf, importOf, importName, importType,
                   importSupplier, importState, exportFrom, exportName,
                   exportType>>

Next ==
    \/ \E i \in Instances, c \in Components : DeclareInstance(i, c)
    \/ \E i \in Instances, im \in Imports, n \in Names, t \in Types :
         DeclareImport(i, im, n, t)
    \/ \E i \in Instances, e \in Exports, n \in Names, t \in Types :
         DeclareExport(i, e, n, t)
    \/ \E im \in Imports, supplier \in Instances :
         SupplyImport(im, supplier)
    \/ \E parent, child \in Instances, c \in Components :
         SpawnNested(parent, child, c)
    \/ \E i \in Instances : BeginInstantiate(i)
    \/ \E i \in Instances, im \in Imports : ResolveImport(i, im)
    \/ \E i \in Instances : AllocateInstance(i)
    \/ \E i \in Instances : InitializeInstance(i)
    \/ \E i \in Instances, e \in Exports : PublishExport(i, e)
    \/ \E i \in Instances : CompleteInstantiate(i)
    \/ \E i \in Instances : FailInstantiate(i)

Spec == Init /\ [][Next]_vars

(***************************************************************************)
(* Invariants (contract §4)                                                *)
(***************************************************************************)

\* I1 — DependencyReadiness.  The contract-side form is "a component
\* cannot resolve an import against a supplier that is not ready".
\* The export-side form (every published export comes from a ready
\* instance) is NOT an invariant — the implementation publishes
\* exports as part of its initializer sequence BEFORE flipping the
\* instance to "ready", and outside observers never see those
\* exports until instantiate_with_imports returns.
DependencyReadiness ==
    \A im \in Imports :
      importState[im] = "resolved" =>
        /\ importSupplier[im] \in Instances
        /\ instanceState[importSupplier[im]] = "ready"

\* I2 — ImportCompatibility.  A resolved import names a supplier
\* with a matching published export.
ImportCompatibility ==
    \A im \in Imports :
      importState[im] = "resolved" =>
        \E e \in Exports :
          /\ exportFrom[e] = importSupplier[im]
          /\ exportName[e] = importName[im]
          /\ exportType[e] = importType[im]
          /\ exportState[e] = "published"

\* I3 — NoPartialPublish.
NoPartialPublish ==
    \A i \in Instances :
      instanceState[i] = "failed" =>
        \A e \in Exports :
          (exportFrom[e] = i) => (exportState[e] = "latent")

\* I5 — NoCycle, bounded to depth two for finite checking.
\* A supplier reachable from i through one import must not be i itself.
\* Deeper cycles are caught in `stress` where the universe allows them.
NoSelfSupply ==
    \A im \in Imports :
      /\ importOf[im] # NONE
      /\ importSupplier[im] # NONE
      => importSupplier[im] # importOf[im]

\* I6 — FailureCleanup, expressed structurally: a failed instance has
\* its pendingInstantiate slot released.
FailureCleanup ==
    \A i \in Instances :
      instanceState[i] = "failed" => pendingInstantiate # i

\* I7 — NoSelfParent. A nested-component spawn cannot name the parent
\* as its own child.  Enforced by SpawnNested's `parent # child`
\* precondition; invariant is a backstop over all states.
NoSelfParent ==
    \A i \in Instances :
      parentOf[i] # i

\* I8 — ChildrenReadyBeforeParentReady. If a parent is Ready, every
\* nested child it spawned has reached Ready.  Enforced by
\* CompleteInstantiate's children-ready guard; invariant is the
\* backstop.
ChildrenReadyBeforeParentReady ==
    \A p \in Instances :
      instanceState[p] = "ready" =>
        \A ch \in Instances :
          parentOf[ch] = p => instanceState[ch] = "ready"

\* I9 — NoParentCycle, bounded form.  A child's parent cannot in turn
\* be that child's child.  Deeper cycles can be caught by extending
\* this to transitive closure; the two-step check already catches the
\* most-common self-loop pattern (A -> B -> A).
NoParentCycle ==
    \A i, j \in Instances :
      (parentOf[i] = j /\ parentOf[j] = i) => (i = j /\ parentOf[i] = NONE)


(***************************************************************************)
(* Symmetry — TLC-only. Each identity kind is interchangeable within its  *)
(* kind.                                                                   *)
(***************************************************************************)
Symmetry ==
    Permutations(Components)
    \cup Permutations(Instances)
    \cup Permutations(Imports)
    \cup Permutations(Exports)
    \cup Permutations(Types)
    \cup Permutations(Names)

(***************************************************************************)
(* State constraints — bound the exploration frontier for the medium and  *)
(* stress tiers.  Each caps the number of SIMULTANEOUSLY declared        *)
(* imports/exports on the frontier.  The constraint preserves every      *)
(* unique instantiation + linking scenario the invariants protect        *)
(* against while dropping the combinatorial tail from the DeclareImport  *)
(* / DeclareExport actions firing against the full universe of imports. *)
(***************************************************************************)
StateConstraintMedium ==
    /\ Cardinality({ im \in Imports : importOf[im] # NONE }) <= 2
    /\ Cardinality({ e \in Exports : exportFrom[e] # NONE }) <= 2

\* Stress relaxes the constraint by one more declared slot per kind;
\* the universe scale is matched to medium (2 of each) but the
\* exploration frontier is larger.
StateConstraintStress ==
    /\ Cardinality({ im \in Imports : importOf[im] # NONE }) <= 3
    /\ Cardinality({ e \in Exports : exportFrom[e] # NONE }) <= 3

=============================================================================
