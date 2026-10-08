---------------------------- MODULE Common ----------------------------
(***************************************************************************)
(* Shared operators for WasmOS component-model TLA+ specifications.        *)
(*                                                                         *)
(* Intentionally minimal.  Everything here is referenced by at least one   *)
(* downstream module (ResourceLifecycle, ComponentInstantiation, ...) and  *)
(* each operator is documented at its definition.                          *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, Sequences, TLC

(***************************************************************************)
(* NONE is the sentinel we use whenever a function-shaped variable needs    *)
(* a "no value" range element.  Modules import it to avoid redeclaring the  *)
(* same string literal.                                                     *)
(***************************************************************************)
NONE == "none"

(***************************************************************************)
(* Range of a function f (as a set).  TLA+ has no built-in Range; this is   *)
(* the standard definition.                                                 *)
(***************************************************************************)
Range(f) == { f[x] : x \in DOMAIN f }

(***************************************************************************)
(* Preimage of a value v under a function f: all keys mapped to v.          *)
(***************************************************************************)
Preimage(f, v) == { x \in DOMAIN f : f[x] = v }

(***************************************************************************)
(* Count of keys in f whose image satisfies P.  Shortcut for the common     *)
(* "how many handles are valid-and-point-to-r" counting pattern.            *)
(***************************************************************************)
CountWhere(f, P(_)) == Cardinality({ x \in DOMAIN f : P(f[x]) })

=============================================================================
