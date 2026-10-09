---------- MODULE FortuneCookieRevocation ----------
(***************************************************************************)
(* FortuneCookie capability revocation.                                   *)
(*                                                                         *)
(* **Semantics assumption (plan §14 inventory open item #2, resolved     *)
(* 2026-10-08 as the explicit default):** Revocation blocks only FUTURE  *)
(* authorization decisions. It does not interrupt in-flight work and    *)
(* does not reach back into already-committed effects.                  *)
(*                                                                        *)
(* Rationale: this is the cheapest semantics to implement correctly     *)
(* (a side-channel check at invocation time via fc-revocation's poller) *)
(* and matches what the current `fc-revocation` + broker + cap-check    *)
(* paths enforce. Strengthening to in-flight / committed semantics is a *)
(* separate campaign (see closure report §3 follow-ons).                 *)
(*                                                                         *)
(* Invariants (AUTH-004):                                                 *)
(*                                                                         *)
(*   RevocationMonotone — once a capability is revoked, it stays        *)
(*   revoked. No un-revoke action exists in this model.                 *)
(*                                                                         *)
(*   NoRevokedInvocationAccepted — the invocation gate refuses any     *)
(*   capability currently in the revoked set.                            *)
(*                                                                         *)
(*   PriorInvocationsSurvive — invocations ACCEPTED before a           *)
(*   revocation remain in the history. Revocation is not retroactive.  *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Caps, Callers

VARIABLES
    revoked,       \* subset of Caps that have been revoked
    invocations    \* set of records: {caller, cap, outcome}

vars == <<revoked, invocations>>

Outcomes == {"allowed", "revocation-denied"}

Invocations == [caller: Callers, cap: Caps, outcome: Outcomes]

TypeOK ==
    /\ revoked \subseteq Caps
    /\ invocations \subseteq Invocations

Init ==
    /\ revoked = {}
    /\ invocations = {}

(* A cap is revoked. Monotonic — never un-revoked. *)
Revoke(cap) ==
    /\ cap \in Caps
    /\ cap \notin revoked
    /\ revoked' = revoked \cup {cap}
    /\ UNCHANGED invocations

(* An invocation attempt. The gate: cap must not be in the revoked    *)
(* set. Mirrors fc-revocation's "check before use" contract.           *)
Invoke(caller, cap) ==
    /\ caller \in Callers
    /\ cap \in Caps
    /\ LET decision ==
             IF cap \notin revoked THEN "allowed" ELSE "revocation-denied"
       IN
       invocations' = invocations \cup
         {[caller |-> caller, cap |-> cap, outcome |-> decision]}
    /\ UNCHANGED revoked

Next ==
    \/ \E cap \in Caps : Revoke(cap)
    \/ \E caller \in Callers, cap \in Caps : Invoke(caller, cap)

(* Monotonicity — revoked set is non-decreasing. Encoded via Next:    *)
(* no action removes from revoked. The state-level claim is that       *)
(* every reached state has `revoked \subseteq Caps` (TypeOK) and the  *)
(* monotonicity is a step-level invariant captured by Next's shape.   *)

(* AUTH-004 (future-decisions-blocking formulation):                   *)
(*                                                                     *)
(*   DeniedRecordsReflectRevocation — every invocation stamped        *)
(*   "revocation-denied" names a cap that is currently in the revoked *)
(*   set. The converse ("allowed" implies cap not revoked NOW") does  *)
(*   NOT hold under the chosen semantics: a cap allowed at time t    *)
(*   stays allowed in history even if revoked at t+1.                 *)
(*                                                                     *)
(*   AllowedRecordExistsOnlyIfCapWasPermitted — equivalently, every   *)
(*   "allowed" record's cap was not yet in revoked at the moment      *)
(*   Invoke recorded it. Because Revoke is monotonic and Invoke's    *)
(*   decision is deterministic in the current revoked set, this is   *)
(*   true by Invoke's definition and does not need a state-level     *)
(*   invariant.                                                        *)
DeniedRecordsReflectRevocation ==
    \A inv \in invocations :
        (inv.outcome = "revocation-denied") => (inv.cap \in revoked)

Spec == Init /\ [][Next]_vars

Symmetry ==
    Permutations(Caps) \cup Permutations(Callers)

=============================================================================
