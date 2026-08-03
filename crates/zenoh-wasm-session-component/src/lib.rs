// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 4 — Zenoh session component (wasm32-wasip2).
// See docs/milestone-5-p4-session-component.md for the design record
// and docs/milestone-5-p3-session-component-design.md for the P3
// design + P1 resolutions this crate implements.

//! WASI 0.2 component exporting `zenoh:runtime@0.1.0/session` — the
//! top-level Zenoh session surface, backed by patched upstream Zenoh
//! 1.9.0 running inside the component instance's own tokio runtime.
//!
//! # Flow (session::open)
//!
//! 1. Parse the caller's JSON5 config; extract the `connect.endpoints`
//!    array so we know which `ext/…` addresses to dial.
//! 2. Construct a per-session
//!    [`zenoh_link_external::ExternalLinkRegistry`] (patch 0019 — no
//!    more process-wide singleton, so two session components in the
//!    same wasm host see disjoint namespaces).
//! 3. For each `ext/…` endpoint:
//!    a. Invoke the imported `link-network::connect(address)` where
//!       `address` is the substring following `ext/`.
//!    b. Wrap the returned WIT link in [`WitLinkAdapter`] (lifts to
//!       our portable `zenoh_wasm_link::Link`).
//!    c. Wrap the portable link in `PortableLink` (M3 reverse adapter;
//!       lifts to upstream `LinkUnicastTrait`).
//!    d. Register the `Arc<dyn LinkUnicastTrait>` in the per-session
//!       registry under the full locator string (e.g. `ext/127.0.0.1:7447`).
//! 4. Feed the config to `zenoh::Config::insert_json5`, then call
//!    `zenoh::open(config).external_link_registry(reg).await` via
//!    `futures_executor::block_on` (NOT `tokio::Runtime::block_on` —
//!    see the m4b `wasip2_main.rs` module header for why the top-level
//!    executor must not establish a tokio runtime context).
//! 5. Store the resulting `zenoh::Session` in the exported `session`
//!    resource; hand the resource handle back to the caller.
//!
//! # Send/Sync story
//!
//! The imported WIT `link` resource type (`bindings::…::link::Link`)
//! is `!Send` by default in wit-bindgen. We need it `Send + Sync` to
//! wrap in `PortableLink` (upstream `LinkUnicastTrait` requires it).
//! The `unsafe impl Send/Sync for WitLinkNewtype {}` in the adapter
//! module is legitimate for this component because:
//!   - The session component runs on wasm32-wasip2 with no thread
//!     support; there is no cross-thread hand-off in practice.
//!   - The imported host's WIT call model is single-threaded from the
//!     guest's perspective (the host must not call back into the
//!     guest while a guest call is in flight on the same handle).
//!   - The wit-bindgen-generated code holds a resource handle number
//!     (integer), not a real reference — moving it across threads
//!     would be safe even under a hypothetical multi-thread runtime.
//!
//! # Nested `Handle::block_on` avoidance
//!
//! Every WIT export body's async work is driven by
//! `futures_executor::block_on`. Upstream Zenoh's internal
//! `ZRuntime::block_in_place` calls `Handle::block_on` on tokio
//! runtimes it owns; if OUR top-level `block_on` were tokio-backed,
//! that inner call would panic with "Cannot start a runtime from
//! within a runtime". `futures_executor::block_on` doesn't establish
//! a tokio context, so upstream's `Handle::block_on` calls are free
//! to enter their own runtimes. Same executor the wasi-tcp / memory /
//! ws-browser link components use for the same reason.
//!
//! # Milestone 14 — JS-driven pump + Runtime::block_on WIT bodies
//!
//! Cross-session pub/sub on wasm was M9/M11/M12/M13 friction. M13
//! confirmed H4 (router lease-expiry from missing KeepAlives) and
//! M14-verify-{unpark,jco} refuted the H6/H7 mechanism explanations
//! but validated the empirical fix: repeated short `Runtime::block_on`
//! parks re-compute a fresh min-deadline each cycle, bounding any
//! confused park to `park_ms`.
//!
//! **M14 landing shape** (see `docs/milestone-14-net-zruntime-pump.md`):
//!
//! 1. **`session.pump(park_ms)` WIT export** enters
//!    `ZRUNTIME_POOL.block_on(&ZRuntime::Application, sleep(park_ms))`.
//!    The JS wrapper (`crates/zenoh-wasm-npm-package/src/session.ts`)
//!    starts a `setInterval` on open that calls `pump(200)` every
//!    500ms, routed through the M10i mutex with skip-if-held so it
//!    never starves a consumer call.
//! 2. **WIT-export bodies for put/subscribe/declare-queryable/get/
//!    close/close-async** now run under
//!    `ZRUNTIME_POOL.block_on(&ZRuntime::Application, fut)`, giving
//!    upstream's per-link TX/RX tasks scheduler time on the same
//!    call. Patch 0023 §B's reentry-safe `block_in_place` covers
//!    any nested `.wait()` calls (M11 OpenBuilder hazard class).
//! 3. **`open` also runs under `Runtime::block_on`**, eliminating the
//!    10-second orphan-timer stall M12/M13 documented (§H9).
//!    OpenBuilder's internal `.wait()` chains reach
//!    `ResolveFuture::wait() → block_in_place`, whose patch-0023 §B
//!    reentry-safe path handles the nested case.
//!
//! The `next_sample` / `next_query` / `next_reply` polls stay pure
//! sync (no drive) — the persistent JS pump keeps Application's
//! scheduler drained continuously between wrapper polls, so these
//! WIT-exports don't need their own drive.
//!
//! # Milestone 73 — per-resource module split
//!
//! Historically this file grew to ~2100 LOC as milestones M44-M76
//! bolted new resources and WIT surface onto a monolithic `lib.rs`.
//! M73 splits by WIT resource: each `resource X` gets its own
//! `x.rs` with the Rust struct + the `GuestX` trait impl. `lib.rs`
//! keeps the module-level docs, the top-level `SessionGuest for
//! Component` impl (associated-type aliases + static functions), the
//! `drive` scheduler-entry helper, the Send+Sync assertion block,
//! and `bindings::export!`. See docs/milestone-73-lib-split.md.

// cargo-component generates bindings for the `session-component`
// world into this module. See ../../wit/session.wit and the
// [package.metadata.component.target] entry in ../Cargo.toml.
#[allow(warnings)]
mod bindings;

mod adapter;
mod converters;
mod liveliness;
mod matching_listener;
mod open;
mod publisher;
mod querier;
mod query;
mod queryable;
mod reply_stream;
mod sample_convert;
mod session_guest;
mod session_resource;
mod subscription;

use std::sync::Arc;

use bindings::exports::zenoh::runtime::session::{
    Guest as SessionGuest, Session as SessionResourceHandle, SessionError,
};

use zenoh_runtime::{ZRuntime, ZRUNTIME_POOL};

use crate::liveliness::LivelinessTokenResource;
use crate::matching_listener::MatchingListenerResource;
use crate::publisher::PublisherResource;
use crate::querier::QuerierResource;
use crate::query::QueryResource;
use crate::queryable::QueryableResource;
use crate::reply_stream::ReplyStreamResource;
use crate::session_resource::SessionResource;
use crate::subscription::SubscriptionResource;

/// Milestone 14 — drive a WIT-export body under Application's
/// `Runtime::block_on`. Patch 0023 §A exposes `ZRuntimePool::block_on`
/// which reaches the concrete `&Runtime` (not just `&Handle`) —
/// `Runtime::block_on` polls both the outer future AND every task
/// queued via `Handle::spawn` (per-link TX/RX loops, KeepAlive
/// bg task, etc.), unlike `Handle::block_on` which parks.
///
/// Nested-block_on hazards inside the outer future (e.g.
/// `ResolveFuture::wait() → block_in_place`) are covered by patch
/// 0023 §B's reentry-safe `block_in_place` — it detects the outer
/// runtime context and manually polls with a noop waker instead of
/// panicking with "cannot start a runtime from within a runtime".
///
/// Deliberately no `yield_now × N` pump body here: any additional
/// yields inside a WIT-export drive give upstream's read_loop
/// scheduler runway to be polled, and its first-ever poll calls the
/// JSPI-suspending `socket.recv` — the entire WIT-export stack then
/// blocks (JSPI-suspended) until the WebSocket receives a message
/// or the router closes the transport at t≈10s (lease expiry).
/// M13 §H8 hypothesised this; the M14 empirical run confirmed it
/// (see landing doc §"read_loop JSPI-suspend blocks pump"). The
/// persistent JS-side pump remains the mechanism for driving
/// Application's scheduler between WIT calls, but pump ticks
/// suffer the same stall for the FIRST tick per session.
#[inline]
pub(crate) fn drive<F, R>(fut: F) -> R
where
    F: std::future::Future<Output = R>,
{
    ZRUNTIME_POOL.block_on(&ZRuntime::Application, fut)
}

/// Zero-sized marker; wit-bindgen's `export!` needs a single type name
/// implementing every `Guest` trait for the world. Session state lives
/// on the resource types below.
struct Component;

// ---------------------------------------------------------------------------
// Guest impl for the `session` interface.
// ---------------------------------------------------------------------------

impl SessionGuest for Component {
    // Five associated types — one per WIT resource declared inside
    // `interface session`. wit-bindgen threads the concrete Rust
    // implementers through the exported vtable via these type aliases.
    // The three added in Milestone 7 (Query / Queryable / ReplyStream)
    // mirror the poll-model shape of Subscription — see the resource
    // struct doc-blocks in their respective modules for the layout
    // rationale.
    type Session = SessionResource;
    type Subscription = SubscriptionResource;
    type Queryable = QueryableResource;
    type Query = QueryResource;
    type ReplyStream = ReplyStreamResource;
    type Publisher = PublisherResource;
    type LivelinessToken = LivelinessTokenResource;
    type Querier = QuerierResource;
    type MatchingListener = MatchingListenerResource;

    /// Top-level static function on `interface session`. Delegated to
    /// `open::open_session` for readability.
    fn open(config_json5: String) -> Result<SessionResourceHandle, SessionError> {
        open::open_session(&config_json5)
            .map(|s| SessionResourceHandle::new(s))
    }

    // -----------------------------------------------------------------
    // Milestone 55 — KeyExpr helpers (pure, no session required).
    // -----------------------------------------------------------------

    // Milestone 68 — scope-cleanup deleted the M64 scout stub.
    // Upstream `zenoh::scouting` is `#[cfg(not(target_family = "wasm"))]`;
    // the stub always errored, so the whole surface was dropped
    // rather than shipped as a dishonest promise.

    /// Milestone 65 — upstream Zenoh git-version + features constants.
    fn zenoh_git_version() -> String {
        zenoh::GIT_VERSION.to_string()
    }

    fn zenoh_features() -> String {
        zenoh::FEATURES.to_string()
    }

    fn keyexpr_is_valid(key: String) -> bool {
        zenoh::key_expr::keyexpr::new(key.as_str()).is_ok()
    }

    fn keyexpr_canonize(key: String) -> Result<String, SessionError> {
        let mut owned = key;
        match zenoh::key_expr::keyexpr::autocanonize(&mut owned) {
            Ok(_) => Ok(owned),
            Err(e) => Err(SessionError::InvalidKeyExpr(format!("canonize failed: {e}"))),
        }
    }

    fn keyexpr_intersects(a: String, b: String) -> bool {
        let Ok(ke_a) = zenoh::key_expr::keyexpr::new(a.as_str()) else { return false };
        let Ok(ke_b) = zenoh::key_expr::keyexpr::new(b.as_str()) else { return false };
        ke_a.intersects(ke_b)
    }

    fn keyexpr_includes(a: String, b: String) -> bool {
        let Ok(ke_a) = zenoh::key_expr::keyexpr::new(a.as_str()) else { return false };
        let Ok(ke_b) = zenoh::key_expr::keyexpr::new(b.as_str()) else { return false };
        ke_a.includes(ke_b)
    }
}

// ---------------------------------------------------------------------------
// Send/Sync assertion.
//
// Every resource type needs Send + Sync so wit-bindgen can store it in
// the component instance's resource table. The upstream `zenoh::Session`
// and `Subscriber<...>` are Send; the Mutex + Arc-clone gives us Sync.
// If a future upstream change breaks the assertion, the compiler surfaces
// the failure right here instead of somewhere deep in wit-bindgen output.
// ---------------------------------------------------------------------------
#[allow(dead_code)]
fn _assert_send_sync<T: Send + Sync>() {}
#[allow(dead_code)]
fn _static_assertions() {
    _assert_send_sync::<SessionResource>();
    _assert_send_sync::<SubscriptionResource>();
    _assert_send_sync::<QueryableResource>();
    _assert_send_sync::<ReplyStreamResource>();
    _assert_send_sync::<QueryResource>();
    _assert_send_sync::<PublisherResource>();
    _assert_send_sync::<LivelinessTokenResource>();
    _assert_send_sync::<QuerierResource>();
    _assert_send_sync::<MatchingListenerResource>();
    _assert_send_sync::<Arc<SessionResource>>();
}

// wit-bindgen `export!` wires the traits above into the WIT world's
// canonical ABI exports. The macro discovers every `Guest` impl on
// `Component` from its `with_types_in` module scan.
bindings::export!(Component with_types_in bindings);
