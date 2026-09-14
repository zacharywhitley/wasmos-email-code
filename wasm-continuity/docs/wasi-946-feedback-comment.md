# WASI #946 feedback comment — draft for review

This file contains three things:

1. A draft comment that could be posted verbatim on
   `WebAssembly/WASI#946`.
2. A prioritized backlog of feedback items derived from
   `docs/wasi-946-gap-analysis.md`, marked against whether they are
   covered by the comment above.
3. Internal-only positioning notes — what to hold back, what to
   anticipate, what not to claim.

Only section (1) is CG-visible material.

---

## 1. Comment (to paste on WASI #946)

> Thanks for opening this. We are the maintainers of the
> **wasm-continuity project** — an independent substrate that implements
> a semantic-continuity contract with roughly the shape #946 sketches.
> We built it in parallel with vISA, from first principles, so we could
> tell the CG whether "two implementations, same observable contract"
> was going to hold. It does, mostly. This comment is a first pass at
> what our lived experience says about the direction #946 proposes; we
> are happy to open follow-up threads on any of the individual points.
>
> The comment is deliberately structured as (a) where we agree with the
> pre-proposal text, (b) where our shape diverges and why, and (c) what
> we had to answer to ship that the spec (as drafted) does not yet
> answer.
>
> ### (a) Alignment
>
> Our substrate independently arrived at most of the primitives the
> pre-proposal names.
>
> - **Cooperative safe points.** We express these as a `SafePoint`
>   trait with `at_safe_point() -> bool` and an advisory
>   `request_safe_point()` in `crates/wasm-continuity/src/lifecycle.rs`.
>   The workload participates in its own quiescence; the substrate
>   polls. This matches the pre-proposal's "source fencing before
>   destination activation" requirement in the cooperative direction.
>
> - **Portable logical state that excludes native handles.** Our
>   `LogicalState`, `ResourceState`, `EffectState`, and
>   `CapabilityRequirement` types in
>   `crates/wasm-continuity/src/state.rs` are all `Serialize +
>   Deserialize` with no field that could hold a file descriptor,
>   socket, or runtime-private pointer. This is enforced by
>   construction — the semantic model has no place to put them. This
>   matches the pre-proposal's phrasing verbatim.
>
> - **Four dispositions.** Four of our five `Disposition` variants —
>   `Revalidate`, `Recreate`, `Reconnect`, `Reject` — are the same
>   names in the same shape as the pre-proposal lists them.
>
> - **Indeterminate as a first-class outcome.** Our
>   `EffectStatus::Indeterminate` (per-effect state) and
>   `ReconciliationOutcome::Indeterminate` (per-reconciliation result)
>   both exist as typed variants, not error strings. This matches the
>   pre-proposal's framing that "completed, failed, or have an
>   indeterminate outcome" are the three legitimate outcomes.
>
> - **Declarative authority requirements.** Our
>   `CapabilityRequirement { name, scope, claims }` is a
>   declaration the destination must satisfy rather than a handle the
>   source hands over. This matches the pre-proposal's
>   "authority compatibility and attenuation rules" more literally than
>   an `own<>`-handle-passing shape would.
>
> ### (b) Divergence with rationale
>
> Where we diverge, the divergence traces to a specific workload
> experience.
>
> - **We added a fifth disposition, `Reauthorize`.** This surfaced from
>   capability-bearing resources whose portable identity survives a
>   migration but whose authority must be re-issued by destination
>   policy. `Recreate` is wrong because the identity is stable;
>   `Reconnect` is wrong because there is no session to re-establish.
>   The workload wants to say "same resource, fresh grant." Whether
>   this belongs as a distinct disposition or as an attribute of the
>   other four is worth CG discussion; the shape we found useful is in
>   `crates/wasm-continuity/src/state.rs`.
>
> - **We separate reconciliation from restore.** Our `ResourceProfile`
>   trait in `crates/wasm-continuity/src/profile.rs` exposes
>   `restore_resource(state, ctx) -> Result<(), _>` and
>   `reconcile_effect(effect) -> Result<ReconciliationOutcome, _>` as
>   distinct callbacks. This came from real workloads: an effect can
>   be pending against a resource that no longer exists on the
>   destination, and a resource can restore cleanly while its effect
>   history is still being resolved. Folding reconciliation into
>   restore forces the two lifetimes to coincide when they should not.
>
> - **We ship an envelope with an integrity digest.** Our
>   `ContinuityEnvelope` in `crates/wasm-continuity/src/envelope.rs`
>   serializes to canonical JSON (map-key-sorted, no insignificant
>   whitespace) and carries a Blake3 digest of that canonical form. We
>   are not asking the spec to adopt Blake3 or canonical JSON
>   specifically; we are noting that two implementations comparing
>   envelopes across a trust boundary need agreement on the
>   canonicalization, and the pre-proposal is currently silent on it.
>
> - **We collapse `thaw` and `restore` into one primitive.** vISA
>   distinguishes rebinding fresh capabilities into a still-resident
>   component (`thaw`) from reconstructing a component after transport
>   (`restore`). We have only `Restore::restore(envelope, ctx)`. The
>   vISA distinction maps cleanly to browser-tab-suspend semantics and
>   is likely worth adopting; we mention it as an open question rather
>   than a firm recommendation because we have not yet had the
>   experience that forces the distinction.
>
> ### (c) Gaps we had to answer to ship
>
> Where we found the pre-proposal (and the vISA discussion draft)
> under-specified, here is what shape the answer took in our
> implementation. We surface these as shapes the spec may want to
> adopt or explicitly declare out of scope.
>
> - **Source fencing needs a state machine, not just a requirement.**
>   Our `FenceGuard` in `crates/wasm-continuity-fencing/src/lib.rs`
>   has three states — `Active`, `Quiescing`, `Fenced` — and an
>   explicit abort transition (`Quiescing → Active`) for handoffs that
>   fail before commit. Without the intermediate `Quiescing` state,
>   transport failures can either lose authority (source fenced too
>   early) or double it (destination activated before source
>   quiesced). The current pre-proposal text names the requirement but
>   not the state model that satisfies it.
>
> - **Replay eligibility deserves a typed enumeration.** Our
>   `ReplayPolicy` in `crates/wasm-continuity/src/state.rs` has four
>   variants: `Idempotent`, `Query`, `Compensate`, `Never`. The
>   pre-proposal names replay eligibility as prose; we found we could
>   not write interoperable retry logic without turning it into a
>   typed enum.
>
> - **A shared audit vocabulary.** Our `ContinuityEvent` in
>   `crates/wasm-continuity/src/audit.rs` has ten variants covering
>   the full lifecycle: `FreezeRequested`, `SafePointReached`,
>   `SnapshotGenerated`, `HandoffInitiated`, `DestinationAccepted`,
>   `SourceFenced`, `DestinationActivated`, `ResourceRebound`,
>   `EffectReconciled`, `MigrationRejected`. Without a shared audit
>   vocabulary, cross-runtime observability tooling has to be
>   rewritten per substrate. We don't argue the spec must adopt this
>   set; we argue the profile contract should include *some* audit
>   surface.
>
> - **Two rejection kinds are semantically distinct.** Our
>   `ProfileError::Incompatible` (destination cannot host this
>   resource — retry against a different destination might succeed)
>   and `ProfileError::Rejected` (the workload's own intent makes
>   restoration wrong here — no destination will succeed) surfaced
>   from a timer profile with a `Reject` missed-fire policy. Folding
>   both into one rejection kind lost information the orchestrator
>   needed.
>
> - **Rolling upgrades and multi-workload graphs are adjacent
>   problems the profile contract should not preclude.** We shipped
>   `MigrationRegistry` (in `crates/wasm-continuity-versioning`) for
>   cross-version state and `GraphSubstrate` (in
>   `crates/wasm-continuity-graph`) for atomic multi-workload
>   migration. We are not asking the spec to standardize either. We
>   are asking that the profile contract be shaped so these can layer
>   on top without renegotiation.
>
> ### On the standardization-home question
>
> The pre-proposal asks whether this belongs in WASI, in the Component
> Model group, or split. Our experience is that the fence/restore
> lifecycle and the effect-reconciliation surface feel like WASI-shaped
> cross-cutting contracts. The capability requirement and disposition
> enum feel Component-Model-shaped. We do not have a strong preference
> on split-vs-unified home; we do think the reconciliation callback
> and the disposition enum have to share vocabulary regardless of where
> they live, and the spec should be explicit about that binding.
>
> Happy to open dedicated threads on any specific point, contribute a
> PR against the vISA discussion draft where useful, and rerun our
> conformance suite against future spec revisions. Repo is
> [github.com/... — replace before posting].
>
> — the wasm-continuity project

---

## 2. Prioritized feedback backlog

Ordered by priority. Each item lists slug, priority, one-line summary,
vehicle, effort estimate, and dependencies. Items already handled in
the comment above are marked `COVERED IN COMMENT`.

### P0

- **`indeterminate-first-class`** — P0
  - Summary: Require `Indeterminate` as a typed outcome at all three
    layers (per-op, per-effect, per-reconciliation); forbid silent
    promotion.
  - Vehicle: COVERED IN COMMENT (section c, effect-status paragraph);
    dedicated follow-up issue once #946 grows a champion.
  - Effort: 4h to prepare a follow-up thread with worked examples.
  - Dependencies: A CG member willing to champion the issue.

- **`disposition-typing`** — P0
  - Summary: Decide whether `disposition` is a shared typed enum
    every profile exports or an implicit per-profile protocol; we
    recommend shared enum.
  - Vehicle: COVERED IN COMMENT (section b, `Reauthorize` paragraph);
    follow-up conversation at next CG meeting where profile shape is
    discussed.
  - Effort: 2h.
  - Dependencies: Whether CG folds Component Model into the profile
    discussion (see `home` item below).

- **`thaw-vs-restore`** — P0
  - Summary: The spec should either adopt the vISA `thaw`/`restore`
    distinction or explicitly collapse it; downstream substrates will
    disagree otherwise.
  - Vehicle: COVERED IN COMMENT (section b, `thaw/restore` paragraph);
    open a dedicated issue after we have shipped a browser-tab
    workload that exercises the `thaw` axis.
  - Effort: 6h to prepare the dedicated issue with worked examples
    from both branches.
  - Dependencies: Blocked on our own browser-tab lifecycle work
    (Track B in `docs/design-adoption-strategy.md`).

### P1

- **`fence-state-machine`** — P1
  - Summary: Standardize the three-state fence machine
    (`Active/Quiescing/Fenced`) with an explicit abort transition;
    without the intermediate state, transport failure loses or
    doubles authority.
  - Vehicle: COVERED IN COMMENT (section c, first bullet); PR against
    the vISA discussion draft with a section proposing the state
    model.
  - Effort: 8h to draft PR text + citations to our
    `crates/wasm-continuity-fencing/src/lib.rs`.
  - Dependencies: vISA maintainer receptiveness to a PR.

- **`reconcile-as-callback`** — P1
  - Summary: Reconciliation must be a separate primitive from
    restore; effects and resources have decoupled lifetimes.
  - Vehicle: COVERED IN COMMENT (section b, second paragraph);
    PR against vISA discussion draft alongside `fence-state-machine`.
  - Effort: 4h.
  - Dependencies: Same as `fence-state-machine`.

- **`replay-policy-enum`** — P1
  - Summary: Enumerate replay eligibility as
    `Idempotent`/`Query`/`Compensate`/`Never`; without an enum,
    interoperable retry logic is impossible.
  - Vehicle: COVERED IN COMMENT (section c, second bullet);
    dedicated issue if the CG picks it up.
  - Effort: 3h.
  - Dependencies: None.

- **`envelope-canonicalization`** — P1
  - Summary: The spec should define a canonical form for the state
    envelope or require implementations to declare theirs.
  - Vehicle: COVERED IN COMMENT (section b, envelope paragraph);
    hold the specific canonical-JSON-vs-canonical-CBOR discussion
    for a follow-up thread once the CG has weighed in on whether
    envelope shape is in scope at all.
  - Effort: 5h.
  - Dependencies: CG must first decide whether envelope encoding is
    in the spec's scope (author says "concrete encoding deliberately
    left open").

### P2

- **`capability-requirement-declarative`** — P2
  - Summary: Adopt `CapabilityRequirement { name, scope, claims }`
    as the declarative sibling of vISA's `own<>` handle idiom; both
    should coexist.
  - Vehicle: COVERED IN COMMENT (section a, last bullet); dedicated
    follow-up.
  - Effort: 4h.
  - Dependencies: `disposition-typing` should land first so we know
    where CapabilityRequirement is enumerated.

- **`audit-event-vocabulary`** — P2
  - Summary: The profile contract should include an audit-event
    vocabulary; ours has ten variants.
  - Vehicle: COVERED IN COMMENT (section c, third bullet); dedicated
    issue if CG signals interest.
  - Effort: 6h.
  - Dependencies: None.

- **`rejection-kinds`** — P2
  - Summary: Distinguish `Incompatible` (retry-elsewhere) from
    `Rejected` (intrinsic) as separate rejection kinds.
  - Vehicle: COVERED IN COMMENT (section c, fourth bullet);
    dedicated issue.
  - Effort: 2h.
  - Dependencies: None.

- **`graph-and-rolling-upgrade-scope`** — P2
  - Summary: Ask the spec to note multi-workload graphs and rolling
    upgrades as known adjacent problems the profile contract must
    not preclude; not asking for standardization of either.
  - Vehicle: COVERED IN COMMENT (section c, fifth bullet); follow-up
    only if CG asks about non-goals.
  - Effort: 3h to draft the follow-up if asked.
  - Dependencies: Comment must land first without inviting a
    scope-creep response.

- **`home`** — P2
  - Summary: The reconciliation callback and disposition enum need
    to share vocabulary regardless of standardization home; the
    split is otherwise a matter of governance.
  - Vehicle: COVERED IN COMMENT (last paragraph); CG-meeting
    conversation.
  - Effort: 2h.
  - Dependencies: None.

- **`phase-enum-adoption`** — P2 (adopt from spec)
  - Summary: We should adopt vISA's per-profile `phase` enum
    convention rather than encoding phase in opaque `profile_state`.
    Not a spec ask — an internal follow-up.
  - Vehicle: Internal implementation task; no CG-visible artifact.
  - Effort: 12h (per-profile refactor).
  - Dependencies: Whether vISA's phase-per-profile approach wins
    over our unified-envelope approach in the CG.

- **`durability-tier`** — P2 (adopt from spec)
  - Summary: Adopt vISA's `visible / data / data-and-metadata`
    durability taxonomy on our file and KV profiles.
  - Vehicle: Internal implementation task.
  - Effort: 8h.
  - Dependencies: None.

- **`idempotency-at-call-site`** — P2 (adopt from spec)
  - Summary: Move `idempotency_key` from a stored field on
    `EffectState` to a parameter on every mutating operation.
  - Vehicle: Internal API change; no CG-visible artifact.
  - Effort: 16h (breaking change to workload code).
  - Dependencies: Should not land before `#[continuity_workload]`
    macro (Track B1) so workload authors see the change once, not
    twice.

---

## 3. Positioning notes (internal only — NOT for CG-visible material)

### What we should NOT claim

- **Not "production-deployed."** We have 240 tests, five substrate
  paths, and a Girder integration. We do not have a paying user, an
  externally observed uptime figure, or a load-tested production
  workload. Say "we shipped" — meaning "wrote and passed tests" — not
  "we operate."

- **Not "independent-of-vISA reference evidence" in the strong
  form.** Both implementations are Rust, both landed in 2026, and
  they share the same design conversations (the pre-proposal text is
  a shared context, not two blind arrivals). What we can claim is
  "another implementation of the same observable contract," which is
  weaker than "independent verification." Do not oversell.

- **Not "we ran cross-runtime evidence the spec author has not."**
  Our cross-runtime demo is V8 (interpreted via wasm-cm's
  runtime-guest) to Wasmtime/Cranelift; vISA's is Wasmtime to a
  Wacogo derivative. Neither pairing is "closer to reality"; they
  are different pairings. Do not frame ours as evidence they
  couldn't have produced.

- **Not "the CG should adopt our shapes."** Frame every divergence
  as "here is a shape we found workable; here is what forced it."
  The CG decides. We are one implementer among the population it
  will hear from.

- **Not "vISA got X wrong."** vISA is a well-considered discussion
  draft. Divergence is different-choice, not error. Where our shape
  differs, we say "we found we needed X"; we do not say "vISA lacks X."

- **No personal names, no Anthropic reference, no Claude reference,
  no emojis.** The comment is signed as coming from the project.

### What we should proactively surface if asked

**Q: What runtime pairings have you demonstrated?**
A: V8 (interpreted via wasm-cm's runtime-guest) to Wasmtime/Cranelift
via wit-js-bindgen, at ~1.5s end-to-end. Same guest binary on both
sides; different engines, different Component Model implementations,
different host processes. Also browser tab to native server process
(~5s cold, dominated by bundle build) and multi-actor graphs across
Girder Runtime instances (434ms cold). None of these are
production-load-tested.

**Q: Have you tested against vISA's own workloads?**
A: No. We built independently from the pre-proposal text plus the
same design conversations, then compared shapes. A cross-suite test
would be genuinely useful and we would participate.

**Q: Who is behind this project?**
A: An open-source project maintained by [redacted for draft — decide
before posting whether to name the maintaining organization or leave
as "the wasm-continuity project maintainers"]. Not affiliated with
vISA or the pre-proposal author.

**Q: Why not just help vISA?**
A: We do intend to send PRs against the vISA discussion draft (the
P1 items above name specific ones). Two implementations that reach
the same contract independently are more informative for the CG's
"is this abstraction real?" question than one implementation with
patches. We do not intend the two implementations as competitors.

**Q: How stable is your implementation? Would you commit to spec
alignment today?**
A: No. The pre-proposal explicitly says the concrete encoding is
"deliberately left open." We are contributing lived experience, not
promising forward-compatibility, and we expect our own shapes to
move as the spec stabilizes.

### What we should hold back for later comments

- **Specific canonical-form ask (JSON vs CBOR).** Would invite a
  serialization-flavour argument. The right time to raise it is
  after the CG signals that envelope shape is in scope.

- **`MigrationRegistry` shape as a proposal.** Rolling upgrades are
  a real adjacent problem, but leading with a versioning proposal
  would signal we are trying to expand scope. Mention only as
  non-goals ("must not preclude").

- **`GraphContinuity` shape as a proposal.** Same reason. First
  comment should not front-load N-workload composition on a spec
  that has not yet decided about one-workload composition.

- **`PlacementPolicy` and `AuditSink` traits.** These are substrate
  concerns, not profile concerns. The pre-proposal correctly says
  "outside the profile itself" for placement. Do not muddy this.

- **The wasm-cm bug-fix history.** Useful signal about our seriousness
  but not comment-shaped; save for a project README or a CG-meeting
  introduction.

- **Any request for "champion" role or governance commitment.**
  Premature; the pre-proposal has no champion yet and lobbying for a
  role would look self-interested. Let the champion question resolve
  organically.

- **Test-count / crate-count trivia.** Ground claims in files and
  types, not "we have 25 crates" — the CG cares about the shapes,
  not the size of the codebase.
