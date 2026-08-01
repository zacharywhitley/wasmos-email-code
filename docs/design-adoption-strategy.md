# Adoption strategy — standards and product foundation

Two long-arc directions the project should pursue in parallel:

1. **Standards participation** — WASI issue #946 (State Continuity
   Profiles). Reference implementation gives us the credibility to
   feed real experience back into the emerging spec.
2. **Product foundation** — grow beyond substrate primitives into
   the ergonomics + real workloads a downstream consumer needs.

They inform each other. Standards work reveals what shapes are
worth stabilizing publicly; product work reveals what shapes real
workloads actually want. Neither should wait for the other.

## Track A: WASI #946 participation

### What the CG values from an implementer

Not "here's another proposal" but "here's what we tried, here's
what worked, here's where the spec (as drafted) is ambiguous or
wrong." Random opinions carry no weight; running code carries a
lot. We have running code:

- 25 crates, 240 tests, cross-runtime demos across five substrate
  paths
- 7 upstream wasm-cm bug fixes contributed during this project's
  development
- A WIT contract we designed (`wasmos:continuity/*`,
  `wasm-continuity:actor/*`) that shipped through real workloads
- Independent-of-vISA implementation evidence that the abstraction
  is portable across implementations — exactly what the working
  group wants to demonstrate

### The concrete arc

1. **Survey the current #946 draft.** The proposal has evolved
   since the design brief captured its shape. Read what's there
   now, catalog the specific semantic claims, decision points,
   and open questions.

2. **Diff our implementation against the spec.**
   - Where do our shapes agree with the spec? (`SafePoint`,
     `Freeze`, `Restore` — likely aligned.)
   - Where do we diverge? (Our `Disposition` enum has 5 variants;
     what does the spec have? Our `EffectStatus::Indeterminate` is
     first-class; is that in the spec?)
   - Where does the spec have gaps our implementation had to
     invent an answer for? (Concrete example: our `Rejected`
     `ProfileError` variant surfaced from a real profile — the
     Timer profile with a `Reject` missed-fire policy. Is
     `Rejected` in the spec? If not, ours is prior art.)

3. **Package findings as CG-consumable feedback.**
   - One comment on the #946 issue naming specific spec-clarification
     asks.
   - A public writeup (this repo's `docs/` + a blog post if
     appropriate) documenting our implementation experience.
   - Optionally: proposed PRs to the spec text, backed by the
     concrete lived experience.

4. **Continue the loop as the spec evolves.** Contribute one
   feedback pass per meaningful spec revision. Rerun our test
   suite against the evolving shape; catch drift early.

### First concrete agent-shaped task

A spec-comparison agent. Fetches the current #946 draft (WebFetch
against the WebAssembly/WASI issue tracker), reads our
implementation, produces a structured gap analysis. Analogous to
the Girder integration survey — read-only research, output is a
document you can act on and a prioritized backlog of feedback
items.

### What we get from this

- Positional advantage in the standards conversation. When the
  spec stabilizes, our implementation is aligned or clearly maps
  to it. Zero re-porting cost.
- Reputational: known contributor to a WebAssembly standard.
- Signaling: makes the case that this project is a serious
  substrate, not a research toy.

### What this does NOT get

- Faster spec convergence. The CG moves on its own timeline. Our
  contribution accelerates OUR readiness; it does not accelerate
  their process.
- Adoption. A stabilized #946 does not by itself produce users.
  That's what Track B is for.

## Track B: product foundation

Substrate is done. What remains is what a product-shaped consumer
needs on top. Several directions, ranked by rough impact.

### B1: workload-author ergonomics (highest impact)

**Status: shipped (Task #74).** The `#[continuity_workload]` and
`#[continuity_mutation]` proc-macros live in
[`wasm-continuity-macros`](../crates/wasm-continuity-macros/src/lib.rs)
and reduce workload authoring from ~200 lines of hand-rolled
plumbing to ~50 lines that declare shape. Every example crate in
this workspace now uses the macros.

Currently our counter is ~200 lines of substrate wiring per
workload:

```rust
pub struct Counter {
    state: CounterState,
    kv: Arc<KvResourceProfile>,
    fence: FenceGuard,
}

impl Counter {
    pub fn bootstrap(kv: Arc<KvResourceProfile>, fence: FenceGuard) -> Result<Self, IncrementError> { /* ... */ }
    pub fn hydrate(state: CounterState, kv: Arc<KvResourceProfile>, fence: FenceGuard) -> Self { /* ... */ }
    pub fn increment(&mut self) -> Result<IncrementOutcome, IncrementError> { /* fence check + kv apply + state update */ }
    pub fn snapshot_for_freeze(&self) -> (LogicalState, Vec<EffectState>) { /* serialize state + effects */ }
    // ...
}
```

Real adoption needs that to be ~20 lines. Something like:

```rust
#[continuity_workload(profile = "kv")]
struct MyCounter {
    value: u64,
}

impl MyCounter {
    #[mutation]
    async fn tick(&mut self) -> Result<()> {
        self.value += 1;
        Ok(())
    }
}
```

The `#[continuity_workload]` macro generates the fence/freeze/restore/
resource-handle plumbing. The `#[mutation]` attribute adds the
fence-verify + effect-tracking wrapper.

**Effort estimate.** Substantial — a proc-macro crate is not
trivial, especially one that generates async-and-fenceable code
paths. Weeks of design + implementation. But: this is the multiplier
that turns "someone might use this" into "many people can use this."

### B2: a compelling narrative workload

**Status: shipped (Task #73).** The browser-tab-form-recovery
narrative — user is filling out a form, tab crashes, tab reopens,
state intact — landed as
[`wasm-continuity-example-form-recovery`](../crates/wasm-continuity-example-form-recovery)
with a `form_survives_kill_9`
[integration test](../crates/wasm-continuity-example-form-recovery/tests/form_survives_kill_9.rs)
proving the round-trip. The workload is a real `cargo component`
build, not a hand-rolled WAT fixture — which fed directly into the
Task #77 workload-as-component work in Track #1(b).

The counter is a technical demo. Nobody adopts a substrate to run
counters. Real adoption needs a workload with a use case people can
see themselves needing.

Candidates:

- **Browser tab that survives close.** User is editing a form / a
  code snippet / a shopping cart. Tab closes (or crashes). When
  user reopens the tab (or clicks a "resume" link in an email
  sent by the substrate), state is intact. Uses browser fixture,
  HTTP transport, envelope-to-disk, everything we built.

- **Compute offload for expensive operations.** Small local task
  running in browser hits a "run this on the server" button.
  Workload freezes, gets sent to a server, runs there for 30s,
  freezes again, comes back, browser resumes. Demonstrates §12
  browser/server offload with a real workload shape.

- **Game save-anywhere.** A tiny Wasm-compiled game whose state
  survives arbitrary suspends. Ports the substrate to a domain
  people intuitively understand.

**Effort estimate.** Days to weeks depending on ambition. Small
demo (browser-tab-form-recovery) is a few days. Full compute-offload
narrative with UI is weeks.

**What this buys.** Communication. A working workload people can
see is worth more than 25 crates of substrate infrastructure for
adoption purposes.

### B3: testing / observability primitives

**Status: shipped (Task #80).** The workload-author test tier lives
alongside the substrate-contributor tier in
[`wasm-continuity-testkit`](../crates/wasm-continuity-testkit/src/lib.rs)
(see the `migration` module — `migrate_and_restore` +
`migrate_with_failure`). Kill-9 round-trip tests that used to spell
out ~90 lines of substrate wiring now fit in ~10 author-facing
lines.

How does a workload author prove their workload handles migration
correctly? Currently they have to hand-roll:

- A simulation harness that runs freeze/restore/failure-injection
  scenarios (some primitives in `wasm-continuity-testkit`, but
  aimed at substrate contributors not workload authors)
- Metrics dashboards showing what the substrate is doing
  (JsonlAuditSink writes events; nothing consumes them)
- Debug tools for stepping through a frozen workload's state

**Effort estimate.** Medium. A "workload migration test framework"
that lets an author write `#[migration_test] fn my_test() { ... }`
and get proper harnessing.

**What this buys.** Confidence for adopters — they can prove their
workload works before deploying.

### B4: deployment story

**Status: shipped (Task #91).** The deployment tutorial lives at
[`docs/deployment.md`](deployment.md), backed by
[`wasm-continuity-example-service-runner`](../crates/wasm-continuity-example-service-runner)
(env-driven binary composing the transport + envelope sink + audit
sink), a [`docker-compose`](../examples/deploy-compose) shape, and a
[`systemd`](../examples/deploy-systemd) unit reference.

"Here's how you spin up a continuity-capable service" as a short
tutorial. Real ops guidance:
- How the HTTP transport wants to be exposed (behind a reverse
  proxy? TLS termination where?)
- How JsonlAuditSink integrates with existing log aggregators
- How placement policy hooks up to real service discovery
- Cost model: what does checkpointing cost in latency / throughput

**Effort estimate.** Small. A markdown tutorial + a small deploy
example (docker compose, or a systemd unit).

**What this buys.** Removes the "how do I actually run this" tax
that stops most substrate projects at "impressive demo, unclear how
to deploy."

### B5: framework integrations

**Status: partially shipped.**

Landed:
- **Cloudflare Workers** (Tasks #92, #94, #96, #99). Deploy demo at
  [`examples/deploy-cloudflare-workers`](../examples/deploy-cloudflare-workers)
  runs the form-recovery workload under the wasm-cm runtime-guest
  inside a workerd isolate, with `ContinuityEnvelope`s persisted to
  Workers KV. Because workerd disallows dynamic
  `WebAssembly.Module(bytes)`, the Workers lane consumes a
  pre-decomposed component via `wasmcm-decompose` (Task #97 in the
  Track #1(b) arcs) — the README documents the impedance mismatch
  and the workaround.
- **Deno** (Tasks #98, #99). Deploy demo at
  [`examples/deploy-deno`](../examples/deploy-deno) uses a
  long-running `Deno.serve` with envelope-to-file persistence and
  consumes the wit-js-bindgen browser scaffold
  (`@tegmentum/wasmos-browser`) verbatim — no Deno-specific sibling
  package was needed. Envelope survives `pkill` + restart.

Not attempted (kept out of scope):
- Axum middleware — HTTP is stateless; the axis mismatch was
  confirmed by the deployment story (Track B4), which lands the
  continuity primitive as a service the framework talks to rather
  than middleware inside it.
- Bevy game-state continuity — real target but no demand signal yet.
- Elixir / other-runtime integrations — same.

Continuity as middleware for existing frameworks (original menu,
retained for context):
- Axum middleware that freezes/restores per request?
  (Confirmed no — HTTP is stateless; wrong axis.)
- Deno / Cloudflare Workers integration for the browser/edge story.
  (Landed; see above.)
- Bevy plugin for game state continuity.
  (Not attempted.)

## Recommended sequencing

**Parallel now:**
- Track A first agent: WASI #946 survey (small, delivers a document)
- Track B first agent: pick ONE of B1-B5

For Track B, my strongest recommendation is **B2 (compelling
narrative workload)** — because until we have one, we don't know
what ergonomics (B1) actually matter. Building B1 first risks
generating macros for a workload shape nobody actually writes.

Alternative: build B2 and B1 together — one agent designs the
narrative workload, the friction points that workload hits inform
the B1 macro design.

**Sequenced later:**
- B1 macro crate (after B2 reveals friction points)
- B3 testing framework (after B1 exists — the macro can generate
  the test harness hooks)
- B4 deployment tutorial (once B2 has a deployable shape)
- B5 framework integrations (last — targets the largest surface,
  benefits most from prior stabilization)

**What NOT to do:**
- Build B5 before B2. Framework integration into unclear ergonomics
  produces churn.
- Wait for A before starting B, or vice versa. They inform each
  other but neither blocks the other.

## The concrete first agents for this proposal

If you agree with the framing above, three agents to spawn:

1. **Track #2 preemption + thaw WIT** — from
   `docs/design-preemption-and-lifecycle.md`. Small, delivers code.
2. **Track #1 preemption investigation** — from
   `docs/design-preemption-and-lifecycle.md`. Read-only, delivers a
   design plan for path (a) vs (b) decision.
3. **WASI #946 survey** — from Track A above. Read-only, delivers
   a gap analysis + prioritized feedback backlog.

Track B (product foundation) work waits for the survey findings —
the answer to "what shapes are worth stabilizing" informs "what
macros to generate."
