//! `wasmos-dataset-duckdb` — DuckDB reference implementation of Vela's
//! [D-018](../../../docs/decisions.md#d-018) Phase-2 `dataset` ABI.
//!
//! Peer to `wasmos-auth` at the runtime tier — where `wasmos-auth`
//! owns the Rust-side counterpart to `wasmos:auth/*`, this crate owns
//! the Rust-side counterpart to `wasmos:dataset/dataset` (module
//! [`types`]) plus a working provider (module [`duckdb`]).
//!
//! # Central position
//!
//! Per [D-018 §"Follows-from"] the Phase-2 landing pairs a WIT
//! `dataset` interface with a DuckDB reference implementation:
//! query execution moves out of JavaScript, and a live SQL query
//! can drive a visualization directly.
//!
//! This crate is the reference implementation — a small, honest
//! DuckDB adapter that satisfies the [`Dataset`] trait. Real
//! consumers of the ABI plug in their own provider (a DBSP-native
//! delta subscription, a Zenoh listener, a remote WasmOS instance
//! federated over the wire).
//!
//! # What ships in Phase-2
//!
//! - **[`types`]** — Rust mirrors of the WIT records in
//!   `wit/deps/wasmos-dataset/dataset.wit`. Every type here is a
//!   proper 1:1 mirror of the wire shape; when the eventual
//!   wasm-hosted provider lands, the host shim between this crate
//!   and the WIT boundary is a mechanical field mapping.
//! - **[`dataset::Dataset`]** — the async trait every provider
//!   satisfies. Two methods, mirroring the WIT: `query` (one-shot)
//!   and `subscribe` (live, returns a [`dataset::Subscription`]).
//! - **[`duckdb::DuckDbDataset`]** — the provider. Constructor
//!   takes a path (or `":memory:"` for an in-memory instance).
//!   `query` runs the SQL and lifts each row into the viz-shaped
//!   `Dataset`; `subscribe` polls the query on a fixed cadence,
//!   diffs against the previous snapshot, and emits DBSP-shaped
//!   deltas.
//! - **[`duckdb::Subscription`]** — the live-query handle.
//!   `next().await` resolves to the next `SubscriptionUpdate`
//!   (initial, then deltas as the underlying rows change).
//!
//! # What does NOT ship in Phase-2
//!
//! - **DBSP-native change-data-capture.** The Phase-2 subscription
//!   is poll+diff; a real DBSP integration is Phase-3 per
//!   [D-018 §"Follows-from"].
//! - **Cross-source federation.** A single `DuckDbDataset` binds
//!   to a single DuckDB instance; federating queries across
//!   multiple sources is Phase-3+.
//! - **Production-hardened deployment shape.** No connection pool,
//!   no query-plan cache, no server harness — this is a reference
//!   implementation intended to demonstrate the Phase-2 wire
//!   works end-to-end. A production provider layers pooling,
//!   authorization gating (D-015 / D-016), and observability on
//!   top.
//! - **Named bind parameters.** WIT `parameter-value` is
//!   positional (matches the Phase-2 wire); the DuckDB adapter
//!   maps `?` placeholders positionally. Named parameters are a
//!   Phase-3 concern.
//!
//! [D-018 §"Follows-from"]: ../../../docs/decisions.md#d-018

#![deny(rust_2018_idioms)]

pub mod dataset;
pub mod duckdb;
pub mod types;

pub use dataset::{Dataset, Subscription};
pub use duckdb::{DuckDbDataset, DuckDbSubscription, DEFAULT_POLL_INTERVAL};
pub use types::{
    Cell, Column, ColumnType, DatasetError, DatasetPayload, Delta,
    ParameterValue, Query, Row, SubscriptionUpdate,
};
