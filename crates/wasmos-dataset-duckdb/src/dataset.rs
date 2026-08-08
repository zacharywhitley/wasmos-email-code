//! [`Dataset`] trait + [`Subscription`] handle — Rust-side counterpart
//! to `wasmos:dataset/dataset`.
//!
//! # Contract
//!
//! Every provider — DuckDB reference here, DBSP-native (Phase-3), a
//! remote WasmOS instance federated over the wire, a Zenoh
//! subscription — implements this contract:
//!
//! - **[`Dataset::query`]** — one-shot; return the full result set
//!   as a viz-shaped [`DatasetPayload`]. Errors surface as
//!   [`DatasetError`] variants.
//! - **[`Dataset::subscribe`]** — live; return a [`Subscription`]
//!   whose `next().await` yields the initial dataset then
//!   subsequent DBSP-shaped deltas. Dropping the handle (or calling
//!   `close()`) unsubscribes.
//!
//! # Async
//!
//! Every method is `async` because production providers drive I/O
//! (DuckDB blocking calls dispatched to a `spawn_blocking` pool, a
//! DBSP subscription channel, a Zenoh receiver). A trivially
//! in-memory provider satisfies the async signature.

use async_trait::async_trait;

use crate::types::{
    ApplyResult, ApplySpec, DatasetError, DatasetPayload, Query, SubscriptionUpdate,
};

/// Rust-side counterpart to `wasmos:dataset/dataset`. See the module
/// doc for the contract.
#[async_trait]
pub trait Dataset: Send + Sync {
    /// One-shot query. Returns the full result set.
    async fn query(&self, q: Query) -> Result<DatasetPayload, DatasetError>;

    /// Subscribe to a live query. Returns a [`Subscription`] handle
    /// whose `next().await` resolves to the initial dataset, then
    /// subsequent DBSP-shaped deltas as the underlying data
    /// changes. The provider decides delta cadence + granularity
    /// (see the WIT interface's "Ambiguity resolution" note).
    async fn subscribe(&self, q: Query) -> Result<Box<dyn Subscription>, DatasetError>;

    /// Apply a mutation. Returns [`ApplyResult`] carrying the
    /// affected-row count and the DBSP-shaped delta a subscriber
    /// against the target table would observe from this mutation.
    ///
    /// Providers MUST fan the delta through their subscribe machinery
    /// so subscribers see the mutation as an ordinary delta arrival
    /// — indistinguishable from a poll-observed change. Errors surface
    /// as [`DatasetError`] variants:
    ///
    /// - `WriteConflict` for a unique-constraint refusal (insert /
    ///   upsert against a mismatched key-column set).
    /// - `UnknownTable` when the target does not exist.
    /// - `WriteForbidden` for a wrapping policy layer's denial (the
    ///   DuckDB reference does not itself emit this).
    /// - `ParseError` / `ExecutionError` for everything else.
    ///
    /// Landed 2026-08-08 per D-018 §Follows-from write-side candidate.
    async fn apply(&self, spec: ApplySpec) -> Result<ApplyResult, DatasetError>;
}

/// A live-query subscription handle. Analogous to a WIT `resource`
/// — the owner drives it via `next` and drops it (or calls `close`)
/// to unsubscribe.
///
/// `next` returns `None` when the subscription is drained (either
/// caller-initiated `close`, or the provider dropped the underlying
/// source). Providers that yield forever until closed return
/// `Some(Delta)` continuously; providers backed by a bounded
/// dataset yield `None` when the source is exhausted.
#[async_trait]
pub trait Subscription: Send + Sync {
    /// The next pending update, or `None` when the subscription is
    /// drained.
    async fn next(&mut self) -> Option<SubscriptionUpdate>;

    /// Close the subscription. Idempotent — calling `close` on an
    /// already-closed subscription is a no-op. Dropping the handle
    /// without calling `close` MUST have the same effect on the
    /// underlying provider.
    fn close(&mut self);
}
