# Proposal: `fc-runtime-wasmtime-async` — async executor layer

**Not an RFC** — WebMachine-side proposal for the async fortunecookie runtime layer that Zach's response note §2 explicitly slotted for WebMachine to lead.

**Companion to:** `spec/notes/webmachine-integration.md`, `spec/notes/webmachine-integration-response.md` §2, `spec/notes/fc-component-cache-proposal.md`.

**Date:** 2026-07-17.

**Status:** Design proposal. Requesting API shape review before WebMachine writes code.

## 1. Purpose

Propose the concrete public API of an async executor for fortunecookie verifier components. WebMachine's `execd` process runs many concurrent cells; every cell verifies a cookie at admission and potentially at capability-check points during execution. Concurrent verification demands async semantics that today's sync `WasmtimeExecutor` cannot express without wrapping every call in `spawn_blocking`.

Zach's response note §2 explicitly asked WebMachine to drive this via a design note; here it is.

## 2. Motivation

WebMachine's `execd` today (Phase 2 shipped, Phase 3+ retired with the WebAuthn broker rebuild) is `tokio`-based end-to-end. Each cell has its own future; the axum handler that admits a cell is async. Sync verification via `spawn_blocking` would work but:

- **Blocks a worker thread per verification.** Even at low request rates a `Verifier::verify()` (Phase 5 today, Phase 6 in the future) needs a tokio worker; concurrent bursts starve the pool.
- **Loses per-cell fair-share scheduling** across the graph's concurrent verify batches.
- **Complicates cancellation.** Dropping an admit request should cancel any in-flight verification cheaply; that's not natural for `spawn_blocking` futures.
- **Complicates broker injection.** Brokers are async (an `http-broker` calls out; a `passkey-broker` awaits a browser round-trip). Threading async brokers through a sync executor via `Handle::current().block_on(...)` reintroduces the workarounds that motivated async in the first place.

The right answer is a native-async layer. Zach's response note §2 named two possible locations — extend `fc-runtime-wasmtime` or a sibling `fc-runtime-wasmtime-async` crate.

## 3. Placement — extend vs sibling

**Extend `fc-runtime-wasmtime`.** Add `execute_async` as a second method next to `execute`. Cache + async internals live inside the same crate.
- Pros: single crate to depend on; sync and async callers share types (`Verification`, `RuntimeResult`, `WasmtimeExecutorError`).
- Cons: pulls tokio into a crate that today has zero async dependencies. Sync-only consumers pay the tokio compile cost even if they never touch async.

**Sibling `fc-runtime-wasmtime-async`.** New crate depending on `fc-runtime-wasmtime` for shared types + tokio for the async runtime.
- Pros: sync consumers stay tokio-free. Async layer can move faster (breaking-change tolerance) without dragging sync stability. Matches fortunecookie's per-concern-per-crate norm.
- Cons: two crates to publish; contributors need to know where each concern lives.

**Recommendation: sibling crate.** The sync crate serves a real audience (CLI verification, single-shot embedders, testing). Not pulling tokio into it keeps the sync path lean. `fc-runtime-wasmtime-async` will be a small crate — mostly a thin async re-driver around the sync primitives, with a broker-registry glue layer.

WebMachine defers to Zach on the final call. If "extend" is preferred, everything below still applies structurally.

## 4. Proposed public API

```rust
// runtime/crates/fc-runtime-wasmtime-async/src/lib.rs

use std::sync::Arc;
use tokio::task::JoinSet;
use fc_runtime::RuntimeResult;
use fc_runtime_wasmtime::{WasmtimeExecutor, WasmtimeExecutorError};
use fc_component_cache::ComponentCache;
use fc_verify::Verification;

pub struct AsyncWasmtimeExecutor {
    sync: WasmtimeExecutor,
    cache: Option<Arc<ComponentCache>>,
    brokers: Arc<dyn BrokerRegistry>,
}

impl AsyncWasmtimeExecutor {
    pub fn new(sync: WasmtimeExecutor, brokers: Arc<dyn BrokerRegistry>) -> Self;
    pub fn with_component_cache(self, cache: Arc<ComponentCache>) -> Self;

    /// The load-bearing operation. Runs the verification graph asynchronously:
    /// each concurrent batch in `verification.graph.verify_order` executes via
    /// a `tokio::JoinSet`; per-node component compilation goes through the
    /// injected `ComponentCache` (if any) to amortize cranelift work across
    /// executions.
    ///
    /// Cancellation: dropping the returned future aborts in-flight verifier
    /// components at their next await point (natural tokio cancellation).
    ///
    /// Panic containment: each verifier component's execution is wrapped in
    /// `AssertUnwindSafe(fut).catch_unwind()`. A panicking verifier component
    /// surfaces as `AsyncExecutorError::VerifierPanicked { component: [u8; 32],
    /// message: String }` rather than aborting the whole executor.
    pub async fn execute_async(
        &self,
        verification: &Verification,
    ) -> Result<RuntimeResult, AsyncExecutorError>;
}

/// Broker registry — maps WIT interface IDs to a factory that binds the
/// broker's host-side implementation into a `Linker<T>`. Cell-scoped
/// brokers (e.g., a per-cell filesystem-broker with restricted paths)
/// are constructed by the caller via this trait.
#[async_trait::async_trait]
pub trait BrokerRegistry: Send + Sync {
    /// Returns a boxed closure that binds the broker's imports into the
    /// caller's Linker. The closure MAY be called per-cell and MAY perform
    /// async work (e.g., fetching secrets, mounting a filesystem).
    async fn resolve(
        &self,
        interface_id: &str,
        context: &BrokerContext,
    ) -> Result<Box<dyn FnOnce(&mut Linker<HostCtx>) -> anyhow::Result<()> + Send>,
                RegistryError>;
}

/// Per-invocation context handed to brokers so they can attenuate their
/// materialization per-cell (e.g., filesystem paths, HTTP allowed hosts).
pub struct BrokerContext<'a> {
    pub cookie_id: [u8; 32],
    pub effective_grants: &'a [Grant],
    pub attributes: &'a AttributeBag,
}

#[derive(Debug, thiserror::Error)]
pub enum AsyncExecutorError {
    #[error("verifier component panicked at node {component_hex}: {message}")]
    VerifierPanicked { component: [u8; 32], component_hex: String, message: String },
    #[error("component cache error: {0}")]
    ComponentCache(#[from] anyhow::Error),
    #[error("broker registry error: {0}")]
    Registry(#[from] RegistryError),
    #[error("underlying wasmtime executor error: {0}")]
    Sync(#[from] WasmtimeExecutorError),
}
```

## 5. Broker registry integration model

The `BrokerRegistry` trait is where per-cell attenuation happens. WebMachine's execd will implement it — a single `WebmachineBrokerRegistry` that knows about `fs`, `http`, `passkey`, and `machine-control` brokers, resolves each per-cell against the effective-grants from verification, and returns a closure that binds the right host-side impl for that cell.

Fortunecookie's `fc-broker-fs-wasmtime::FilesystemBrokerHost::attach_to_linker<T>` fits this model: the registry's closure calls it with the per-cell context (allowed paths derived from the cell's grants).

The trait accepts `&BrokerContext` explicitly so implementations can decide what to materialize based on the effective grants, not just the interface ID. A cell with a filesystem grant of `{path: "/foo/*", ops: [read]}` receives a differently-configured `FilesystemBrokerHost` than one with `{path: "/bar/*", ops: [read, write]}`.

## 6. ComponentCache integration

The async executor holds an optional `Arc<ComponentCache>` (see the sibling `spec/notes/fc-component-cache-proposal.md`). During graph execution, each Verify node's `Component::new` becomes `cache.get_or_compile(digest, wasm).await` — singleflight ensures 10 concurrent cells verifying the same manifest hit cranelift once.

If no cache is configured, the async executor falls back to `spawn_blocking(|| Component::new(&engine, bytes))` per node. Slower but still correct.

## 7. Panic containment

Verifier components are untrusted policy code (they can be authored by any grant issuer). A panicking verifier MUST NOT tear down the async executor's task, let alone the whole tokio runtime.

Each per-node future is wrapped:

```rust
let node_fut = AssertUnwindSafe(run_one_verifier(node, ...))
    .catch_unwind();
```

Panic → `Err(AsyncExecutorError::VerifierPanicked { … })` surfaced to the caller. Other nodes in the same batch continue executing; the caller aggregates via the graph's normal decision-aggregation rules (any node's `deny` or `panic` fails admission).

## 8. Concurrent decision aggregation

Fortunecookie's `verification.graph.verify_order` is already a Vec of concurrent batches (topologically sorted). The async executor drives each batch via `tokio::JoinSet`:

```rust
for batch in verification.graph.verify_order() {
    let mut js = JoinSet::new();
    for node in batch {
        js.spawn(run_one_verifier(node, &self.cache, &self.brokers, ...));
    }
    let decisions = join_all_decisions(&mut js).await?;
    if any_deny_or_panic(&decisions) {
        return Ok(RuntimeResult::denied_with(decisions));
    }
}
```

Fair scheduling: `JoinSet` inherits tokio's cooperative scheduler; no priority manipulation needed for a fair-share start. If cell workload mix ever shows starvation (large-manifest cell blocking small-manifest cells), a per-cell `tokio::runtime::Builder` with a bounded worker pool becomes the escalation — but recommend deferring until pressure is measured.

## 9. Retry semantics for `challenge` decisions

FC-0005's `challenge(...)` decision variant means "the verifier can't decide without additional evidence." Async executor surfaces this to the caller:

```rust
pub enum ExecutionOutcome {
    Allow { effective_grants: Vec<Grant>, evidence: EvidenceBag },
    Deny { reason: String, component: [u8; 32] },
    Challenge {
        challenges: Vec<ChallengeRequest>,
        retry: RetryToken,
    },
}

// caller satisfies the challenges (e.g., asks the browser for a passkey
// assertion via WebMachine's challenge_router) then:
executor.retry_with_evidence(retry_token, extra_evidence).await
```

`RetryToken` carries the partial `Verification` state + which components blocked on which challenges. Caller-supplied evidence gets merged into the evidence bag; execution resumes from the blocked nodes rather than restarting.

This is deliberately deferred behind a `retry_with_evidence()` method — needs its own design pass (open Q §11.3). For the initial ship, `Challenge` may surface as an error requiring the caller to re-invoke `execute_async` from scratch with the new evidence in the `Verification`.

## 10. Cancellation

Dropping the returned future is the cancellation path. Tokio propagates drops through `JoinSet` (aborts pending nodes) and the underlying wasmtime execution (epoch interruption if configured; otherwise the current call completes then drop takes effect).

For explicit cancellation from another task, callers wrap with `tokio::select!` on a `CancellationToken` or use `tokio_util::sync::CancellationToken`. No first-class cancellation surface in the API — standard tokio patterns suffice.

## 11. Open questions

1. **BrokerRegistry ownership model.** Should the registry be owned by the executor (single `Arc<dyn BrokerRegistry>` for all cells) or passed per-execute call? Per-execute is more flexible but adds overhead. Recommend per-executor since brokers are typically configured once per-host; per-cell attenuation happens inside the registry's `resolve` via `BrokerContext`.

2. **Broker resolution: eager vs lazy.** Does the executor pre-resolve all brokers a manifest declares before running Phase 6, or resolve on first use? Recommend eager — a broker resolution failure should fail admission cleanly, not surface mid-verification. Cost: N async calls to `resolve` before the first component runs; usually cheap (host-side fs / http setup).

3. **`Challenge` retry semantics.** The `retry_with_evidence` path described in §9 is nontrivial. Recommend deferring: first ship treats `Challenge` as terminal (caller re-invokes with extra evidence stamped into the Verification's evidence bag). Add proper retry in a v0.2.

4. **Async cancellation of in-flight cranelift compile.** `Component::from_binary` is CPU-bound and lives inside `spawn_blocking` (or `ComponentCache::get_or_compile`). Tokio can't cancel a `spawn_blocking` future once started. If a cell is cancelled mid-compile, the compile finishes (wasted work) but its `Arc<CachedComponent>` gets dropped — cache entry stays valid for the next request. Acceptable tradeoff.

5. **Where does `HostCtx` come from?** The `Linker<HostCtx>` type bound in the API sketch assumes a canonical HostCtx. Recommend defining it in the async crate (e.g., `AsyncWasmtimeHostCtx`) with fortunecookie's minimum required WASI + FC imports pre-wired; broker closures extend it. Callers who need a different host state derive their own executor.

6. **Broker-error → decision mapping.** If a broker's `resolve` fails, does the verification `deny` (safe default) or surface as `AsyncExecutorError::Registry`? Recommend surface — broker registry failures are operational (bad config, network flake), not policy decisions. Callers can retry or fail admission with an operational error distinct from policy denial.

7. **Coordination with `fc-runtime-wasmtime`.** Should the sync executor also grow an `Arc<ComponentCache>` + `BrokerRegistry` pair (via block_on wrappers) so both executors share code? Or keep sync as the "narrow, no-tokio" path? Recommend the latter — divergence is a feature here, since the two crates serve different audiences.

## 12. What ships if this is accepted

- New `runtime/crates/fc-runtime-wasmtime-async/` sibling crate.
- Public API roughly as §4.
- Dependency on `fc-runtime` (for `RuntimeResult`), `fc-runtime-wasmtime` (for `WasmtimeExecutor` + shared types), `fc-verify` (for `Verification`), `fc-component-cache` (for `ComponentCache` — assumes the sibling proposal lands), `tokio`, `async-trait`.
- Reference `WebmachineBrokerRegistry` impl stays in WebMachine's tree (not upstream — WebMachine-specific).
- Test coverage: happy-path async execution, concurrent cell verification (JoinSet semantics), broker registry failure surfaces cleanly, panicking verifier is contained, cancellation drops in-flight work.

## 13. Ask

- Sibling crate `fc-runtime-wasmtime-async` OK, or extend `fc-runtime-wasmtime`?
- `BrokerRegistry` shape reasonable, or should it live upstream in a `fc-broker-registry` crate that other consumers might use?
- `ExecutionOutcome` / `Challenge` / retry — defer as §11.3 recommends, or is there a first-class shape you want from the start?
- Any of the §11 open questions have a strong preference?

WebMachine will open a PR against this proposal (or a companion note) with your feedback before writing code.
