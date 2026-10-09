---------- MODULE ExampleCounter ----------
(***************************************************************************)
(* Minimal non-FC, non-CM subsystem specification used by FC-FV-08's      *)
(* reuse-proof. The content is a trivial bounded counter — the point is  *)
(* not what it models but THAT the shared cm-verification facility       *)
(* can load, validate, and model-check it without any FC-specific or     *)
(* CM-specific code paths.                                                 *)
(*                                                                         *)
(* Reuse-proof contract (plan §9 exit gate):                              *)
(*                                                                         *)
(*   The facility registers a second subsystem (`example.counter`)      *)
(*   through only generic APIs — `--verification-root`, the shared       *)
(*   manifest schema, the shared TLC runner, the shared report format.  *)
(*   No fortunecookie-named code path is involved.                        *)
(***************************************************************************)

EXTENDS Naturals, TLC

CONSTANTS Max

VARIABLE counter

Init == counter = 0

Increment ==
    /\ counter < Max
    /\ counter' = counter + 1

Next == Increment

TypeOK == counter \in 0..Max

Bounded == counter <= Max

Spec == Init /\ [][Next]_counter

=============================================================================
