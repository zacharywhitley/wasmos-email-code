# WASI #946 Gap Analysis — State Continuity Profiles

## 1. Executive summary

WASI #946 is a **Phase 0 pre-proposal** — a plain GitHub issue opened
2026-07-27 by chenty2333, with 0 comments as of 2026-07-30 and no
assigned champion. The vISA reference implementation
(`github.com/chenty2333/vISA`, last pushed 2026-07-30) supplies a
discussion draft that is explicitly non-normative. Our substrate is
**substantially larger in scope and roughly semantically aligned**
on the core primitives the spec names; but the spec deliberately
leaves ~60% of what we've implemented "out of scope" or unspecified,
so alignment must be measured against what the spec chose to say,
not against a full contract. **Overall verdict: mostly aligned where
the spec has language; significantly ahead-of-spec where it doesn't.**
Not stable enough to commit to spec alignment yet — the spec's own
author explicitly says the concrete encoding is "deliberately left
open."

## 2. Current #946 state

- **URL**: https://github.com/WebAssembly/WASI/issues/946
- **Type**: Issue only (no proposals-org repo yet); `[Pre-proposal]`
  prefix; WASI Phase 0.
- **Opened**: 2026-07-27T16:12:29Z. **Last updated**:
  2026-07-27T16:27:26Z. **Comments**: 0.
- **Author**: chenty2333 (also the vISA maintainer). Not a Community
  Group member.
- **Body substance**: Problem statement (Component Model gives typed
  handles but no cross-runtime stop-and-resume contract), proposed
  direction (continuity profiles specifying portable state,
  disposition, effect recovery, authority compatibility), non-goals
  list, reference to vISA evidence, and four open questions about
  standardization home.
- **Author's asks (verbatim)**: "Does this problem belong in WASI as
  a cross-cutting contract over host-resource interfaces? … Which
  existing proposal owners and implementers should be involved? …
  Which minimal part should instead be raised with the Component
  Model group?"
- **Working discussion draft**:
  `github.com/chenty2333/vISA/blob/907450fa.../docs/proposals/continuity-profile/README.md`
  — this is where the fuller contract lives; the WASI issue itself
  is a short pointer.

The proposal is **maximally embryonic**. There is no champion, no
encoding proposal, no draft `wasi:continuity` WIT interface for
review, no PR against `WASI/Proposals.md`, no discussion thread, and
no CG meeting record referring to it.

## 3. The vISA reference

vISA is a Rust monorepo (`crates/core|runtime|host|testing`, `wit/`,
`claims/`, `specs/`, `docs/`). It expresses continuity as
**per-profile WIT worlds** — there is no unified `wasi:continuity`
interface. Four worlds exist:

| Package                             | World                          | Shape                                                                                                     |
|-------------------------------------|--------------------------------|-----------------------------------------------------------------------------------------------------------|
| `visa:continuity@0.1.0`             | `cooperative-handoff`          | KV + Timers, `workload` interface with `activate/freeze/thaw/restore/timer-fired/cancel-pending/status`   |
| `visa:file-continuity@0.1.0`        | `regular-file-continuity`      | Regular-file with content-digest, durability tiers, lock-holding state                                     |
| `visa:request-continuity@0.1.0`     | `logical-request`              | Reconnectable request with phase machine (11 states) and disposition enum                                  |
| `visa:composite-continuity@0.1.0`   | `composite-continuity`         | Combines all three under one component-state record                                                        |

Key vISA shapes worth naming precisely:

- Every profile has its own **`component-state` record** — no
  cross-profile envelope, no versioning field, no integrity digest.
- `restore(state, own<binding>, ...)` — **fresh capabilities are
  passed in as `own<>` handles**. The caller (host) has already
  acquired them; the component never sees a stale handle.
- **`thaw` is distinct from `restore`**: `thaw` rebinds fresh handles
  to a still-active component; `restore` reconstructs state after
  transport. Our substrate collapses these into one `Restore::restore`.
- **`kv-error` and friends embed `indeterminate(string)`** —
  indeterminate is a first-class error variant *per operation*, with
  a diagnostic. Our `EffectStatus::Indeterminate` is first-class *per
  effect state*; our `ReconciliationOutcome::Indeterminate` is
  first-class *per reconciliation*. Semantic alignment is strong;
  shape differs (variant-on-error vs enum-of-status).
- **Idempotency keys are part of every mutating operation's
  signature** in WIT. We keep them out of the call site and instead
  store `EffectState::idempotency_key`.
- **Phase enums per profile** (`armed/frozen/completed/cancelled`
  for KV+timers; `active/frozen` for file; 11-state phase enum for
  requests). Our substrate has no equivalent phase concept — the
  profile authors would map it into their opaque `profile_state`
  bytes.
- **`continuity-disposition` enum in the request profile only**:
  `{revalidate, reconnect, replay, reject}`. This is the only place
  vISA WIT surfaces disposition as a typed value. Timer/KV profiles
  express disposition implicitly through which of `activate/restore`
  the host calls with which bindings.

Our substrate's semantic behavior is compatible: a vISA
`restore(state, own<binding>)` call maps to our
`Restore::restore(envelope, ctx)` followed by profile-driven
`restore_resource`. Because both satisfy the same observable
contract (source fenced, destination activated with equal-or-narrower
authority, indeterminate outcomes surface explicitly), the design
brief's "two implementations, same contract" evidence holds.

## 4. Diff table

| #946 / vISA concept              | Our implementation                                                                                                                                        | Category            | Notes                                                                                                                                                                                                                       |
|----------------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------|---------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Cooperative safe point           | `SafePoint` trait (`at_safe_point`, `request_safe_point`); `at-safe-point` in Girder WIT                                                                  | **Novel-to-us**     | Spec text names "cooperative safe points"; vISA has *no WIT primitive* for it — it's implicit in the workload's `phase` enum. Our explicit predicate + advisory hint is a more testable contract.                            |
| Freeze operation                 | `Freeze::freeze -> ContinuityEnvelope`; `freeze: func() -> list<u8>` in Girder WIT                                                                        | **Aligned**         | Same shape as vISA `freeze() -> result<component-state, workload-error>` semantically; ours produces a unified envelope, theirs a per-profile record.                                                                        |
| Restore operation                | `Restore::restore(envelope, ctx) -> Self`                                                                                                                 | **Divergent**       | vISA distinguishes `thaw` (fresh bindings, running component) from `restore` (state+bindings, spawn-time). We collapse into one. Their distinction is worth studying.                                                        |
| Portable envelope                | `ContinuityEnvelope` = `EnvelopeBody` + `Integrity` (Blake3 canonical-JSON)                                                                                | **Novel-to-us**     | Spec text mentions "a versioned state envelope" as one *possible* shape; vISA has no envelope, only per-profile records. Ours is the concrete shape they gestured at.                                                        |
| Resource disposition             | `Disposition` enum: `Revalidate/Recreate/Reconnect/Reject/Reauthorize`                                                                                    | **Divergent**       | Spec text says "revalidate, recreate, reconnect, or reject." vISA WIT `continuity-disposition` enum = `revalidate/reconnect/replay/reject` (missing `recreate`, adds `replay`). We add `Reauthorize` (novel).                |
| Effect state / status            | `EffectState { status, replay_policy, idempotency_key, payload }` with `EffectStatus::{NotStarted, InFlight, Completed, Failed, Indeterminate}`             | **Aligned + novel** | Spec text: "an operation may be complete, failed, or indeterminate." vISA folds indeterminate into per-op error variants. Our per-effect status enum is more structured; **`Indeterminate` is first-class in both**.         |
| Reconciliation                   | `ResourceProfile::reconcile_effect(&EffectState) -> Result<ReconciliationOutcome, ProfileError>` where outcome ∈ `{Succeeded, Failed, Indeterminate, Compensated, Ignored}` | **Novel-to-us**     | Spec text says "reconciliation requirements" as prose; vISA has no reconcile primitive (it happens inside `restore`'s phase machine). Our explicit callback + typed outcome enum is a shape the spec should adopt.        |
| Source fencing                   | `FenceGuard` state machine `Active → Quiescing → Fenced`; `verify_active()` before every mutation; `commit_fence`, `resume`, thread-safe `Arc<Mutex>`     | **Novel-to-us**     | Spec: "The contract would require source fencing before destination activation." vISA: no WIT primitive, no host-side state machine documented. Ours is the concrete mechanism.                                              |
| Rolling upgrades                 | `MigrationRegistry` with `SchemaVersion`, `TaggedBytes`, adjacent `v_N -> v_{N+1}` chain composition                                                       | **Novel-to-us**     | Spec silent. vISA does not implement. Our design is a pure `&[u8] -> Vec<u8>` transform chain, opt-in via `TaggedBytes` wrapping.                                                                                            |
| Multi-workload graphs            | `GraphContinuity`, `GraphMember`, `GraphSubstrate::freeze/commit_fence/restore`, `graph_id` in `EnvelopeBody`                                              | **Novel-to-us**     | Spec silent. vISA's `composite-continuity` composes profiles for ONE component; our graph composes N components. Different axes; both worth spec attention.                                                                  |
| Placement policy                 | `PlacementPolicy` trait, `PlacementRequest`, `Destination`, `PlacementDecision::{RouteTo, StayLocal, NoSuitableDestination}`                                | **Novel-to-us / out-of-scope** | Spec: "outside the profile itself." Correct — this is orchestrator concern. Ours is a substrate-side consultation surface; spec would not adopt this, but we should document it as a non-blocking companion.       |
| Capability requirements          | `CapabilityRequirement { name, scope, claims }` — declarative description                                                                                  | **Divergent**       | Spec: "authority compatibility and attenuation rules" (declarative). vISA: `own<binding>` handles passed at call time (imperative). Ours matches spec-text more literally than vISA does.                                    |
| Cross-version state              | `TaggedBytes { version: SchemaVersion, bytes }` + `MigrationRegistry`                                                                                     | **Novel-to-us**     | Spec: "portable logical state" mentions versioning obliquely (via `expected-version` in vISA kv). No systematic scheme in spec or vISA.                                                                                     |
| Audit events                     | `ContinuityEvent` enum: 10 variants (FreezeRequested, SafePointReached, SnapshotGenerated, HandoffInitiated, DestinationAccepted, SourceFenced, DestinationActivated, ResourceRebound, EffectReconciled, MigrationRejected) | **Novel-to-us**     | Spec silent. vISA has claims/receipts for research validation but no per-lifecycle audit stream. Ours is the shape a production substrate needs.                                                                             |
| Cross-workload reconciliation    | `GraphAwareReconciler` opt-in trait; profiles can inspect siblings' just-rebound state during their own reconcile                                            | **Novel-to-us**     | Spec silent. vISA silent. Ours emerges from real multi-workload demos.                                                                                                                                                       |

## 5. Feedback backlog for the CG (priority-ordered)

### P0 — spec must decide urgently (blocks downstream implementers)

1. **Ratify `Indeterminate` as a first-class outcome type, not just
   error-variant text.** Every operation, effect, and reconciliation
   must be able to end in `Indeterminate` with a diagnostic. vISA
   correctly puts it in `kv-error`, `file-error`, `request-error` as
   `indeterminate(string)`. We push it further: `EffectStatus::Indeterminate`,
   `ReconciliationOutcome::Indeterminate`, and
   `ContinuityEvent::EffectReconciled { outcome: Indeterminate }` all
   exist in our substrate. **Concrete ask**: the spec should require
   Indeterminate at all three layers (op, state, reconciliation) and
   forbid implementations from silently promoting Indeterminate to
   Completed. We have running evidence (240 tests) that this is *the*
   semantic decision most likely to be missed.
2. **Decide whether `disposition` is a per-op typed value or an
   implicit protocol.** vISA's WIT only exposes disposition in the
   request profile. The spec text lists four dispositions as if they're
   a shared vocabulary. Pick one: either dispositions are a shared enum
   every profile exports (our `Disposition`), or they're a protocol
   convention with typed errors (vISA's approach). We recommend the
   shared enum; our `Reauthorize` addition surfaces capability rebind
   as a discrete case worth naming.
3. **Standardize the `thaw` vs `restore` distinction — or explicitly
   collapse it.** vISA has both; we have only `restore`. Downstream
   substrates will disagree unless the spec picks. We recommend
   adopting the vISA distinction (it maps cleanly to browser-tab-suspends
   where the component is still resident vs. cross-host handoff).

### P1 — clarifications the spec should add based on our experience

4. **Source fencing needs a state machine, not just a requirement.**
   Our `FenceGuard`'s three-state `Active/Quiescing/Fenced` with an
   abort path (`Quiescing → Active` on rejected handoff) is *load-bearing*:
   without the Quiescing intermediate, transport failures can either
   lose authority or double it. Spec should require the three-state
   (minimum) shape and specify the abort transition.
5. **Reconciliation must be a callback, not folded into restore.** We
   split `reconcile_effect` out from `restore_resource` because effects
   and resources have different lifetimes: an effect can be pending
   from before the current freeze on a resource that no longer exists.
   vISA's restore-time reconciliation loses this decoupling. Spec
   should have `reconcile_effect(effect) -> outcome` as a separate
   primitive.
6. **`ReplayPolicy` deserves first-class enumeration.** Ours:
   `Idempotent / Query / Compensate / Never`. Spec text says "replay
   eligibility" as prose. Enumerate. This blocks any interoperable
   retry logic.
7. **Envelope integrity is a spec-level concern.** vISA has no digest.
   Ours uses canonical-JSON + Blake3. Two implementations comparing
   envelopes across trust boundaries need agreement on canonicalization.
   Spec should either define a canonical form or require implementations
   to declare theirs.

### P2 — shape proposals for spec to consider

8.  **Adopt `CapabilityRequirement` (declarative) alongside `own<>`
    handles (imperative).** vISA's `own<binding>` requires the
    orchestrator to know how to obtain the binding out-of-band. Our
    declarative `{ name, scope, claims }` lets the substrate consult
    a destination policy. Both should coexist; spec should describe
    both idioms.
9.  **`ContinuityEvent` audit stream should be part of the profile
    contract.** Ten events (per our enum) is the natural granularity.
    Without a standard audit vocabulary, cross-runtime observability
    tooling is impossible.
10. **Introduce a lifecycle-event vocabulary for `MigrationRejected`
    reasons.** Our `ProfileError::Rejected` (distinct from
    `Incompatible`) surfaces the timer-missed-fire case where the
    workload's own intent makes restoration semantically wrong even on
    a capable host. Spec should distinguish these two rejection kinds.
11. **Multi-workload graphs and rolling upgrades are separate axes
    worth flagging as out-of-scope-for-now.** Neither #946 nor vISA
    addresses them. We invented shapes (`GraphContinuity`,
    `MigrationRegistry`) — we're not asking the spec to standardize
    them, but we are asking it to say "these are known adjacent problems
    the profile contract must not preclude."

## 6. What we should adopt from the spec

- **`thaw` vs `restore` distinction.** A useful vocabulary
  refinement. Our `Restore::restore` should probably split.
- **Per-profile `phase` enums.** Our workloads currently encode phase
  inside opaque `profile_state`. Following vISA's convention would
  make cross-implementation state introspection easier.
- **`indeterminate(string)` diagnostic on operation errors.** Our
  `EffectStatus::Indeterminate` has no diagnostic message. Add one.
- **`durability` tier enum on file operations.** vISA's `visible /
  data / data-and-metadata` is a nice explicit taxonomy our KV/file
  profiles could adopt for cross-substrate compatibility.
- **Per-profile idempotency-key argument on every mutating call.** We
  keep idempotency in the effect record; vISA makes it a parameter.
  The vISA shape is harder to misuse.

## 7. Recommended contribution artifacts

1. **One structured comment on #946** naming (a) that we exist, (b)
   the P0 asks (Indeterminate ratification, disposition typing,
   thaw/restore distinction), (c) a link back to our repo. Length:
   ~500 words. This is the *first* contact; it should not front-load
   our full list.
2. **A follow-up comment or issue** after the first thread stabilizes,
   proposing the P1 clarifications with pointers to specific files in
   our repo (fence state machine, reconcile callback, replay policy
   enum).
3. **A public writeup** — blog post plus a `docs/wasi-946-feedback.md`
   in our repo — laying out the diff in table form and the reasoning
   behind each divergence. This is the artifact the CG will point to
   when evaluating our contribution.
4. **A proposed PR against the vISA discussion draft** (not against
   WASI/proposals yet — too early). Add sections on: reconciliation
   callback, fence state machine, replay policy enumeration, envelope
   integrity. This is the most productive contribution because vISA
   is the de-facto working document.
5. **Do NOT** file a formal proposals-org PR yet. The proposal has
   zero comments and no champion; a PR would be premature.

## 8. Open questions

- Whether the champion will be chenty2333 alone or a joint champion
  arrangement — the answer affects how much shape we can influence.
- Whether the CG will consolidate #946 with the Component Model group
  (chenty2333 raises this in the issue) — if so, our WIT contract
  becomes more directly comparable.
- Whether vISA's per-profile world approach or our unified-envelope
  approach will win. Both have shipped; both work. The spec has not
  yet chosen.
- Whether "compensate" is expected to be a first-class primitive or
  workload-defined — our `ReplayPolicy::Compensate` variant assumes
  primitive-level.
- Whether the spec will require canonical-JSON, canonical-CBOR, or
  leave encoding unspecified. This affects envelope portability
  across trust boundaries.
- Whether upstream Wacogo will accept the vISA patches, or whether
  "cross-runtime evidence" will remain source-locked to a fork. This
  shapes what "two independent implementations" means for spec
  advancement.

## Sources

- [WASI Issue #946](https://github.com/WebAssembly/WASI/issues/946)
- [vISA reference implementation](https://github.com/chenty2333/vISA)
- [vISA continuity-profile discussion draft](https://github.com/chenty2333/vISA/blob/907450fafd6e1ad0300f59c80a45e2f17282ab51/docs/proposals/continuity-profile/README.md)
