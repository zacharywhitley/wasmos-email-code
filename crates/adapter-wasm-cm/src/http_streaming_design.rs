//! Design reference: `wasmos:runtime/http-streaming` Layer-2 impl.
//!
//! # Status: NOT COMPILED
//!
//! This module is `#[cfg(any())]`-gated (i.e. never compiled). It
//! exists as the frozen design for how adapter-wasm-cm will export
//! the `wasmos:runtime/http-streaming` capability contract on top of
//! the `wasmos:host/http-streaming` Layer-1 primitive per ADR-0003
//! §Streaming + ADR-0004 layering rules.
//!
//! ## Why not compiled today
//!
//! adapter-wasm-cm builds via cargo-component 0.21.1, which pins an
//! internal wit-bindgen at 0.41. The `stream<u8>` return + `async
//! func` pattern this module follows requires wit-bindgen 0.60's
//! `wit_stream::new::<T>()` / `wit_future::new::<T>(default)`
//! constructors and `wit_bindgen::spawn_local` — none of which
//! exist in 0.41. Enabling this module without those pieces
//! produces a compile-error avalanche.
//!
//! ## Two forward paths
//!
//! 1. **cargo-component upstream lands wit-bindgen 0.60.** Once that
//!    ships, delete the `#[cfg(any())]` gate at the top of this file
//!    and add `HttpStreamingGuest` to the `impl` block list in
//!    `lib.rs`. No other changes needed.
//!
//! 2. **Migrate adapter-wasm-cm off cargo-component.** wasi-p3-http-cm
//!    (`../wasi-rs/crates/wasi-p3-http-cm`) does this today: it uses
//!    `wit_bindgen::generate!` directly + `wasm-tools component new`
//!    for the composition step. If we migrate first, this module
//!    turns on immediately. See
//!    `../wasi-rs/docs/wit-bindgen-stream-returns.md` for the recipe.
//!
//! ## Recipe followed here
//!
//! Straight from `wasi-rs/docs/wit-bindgen-stream-returns.md` §Recipe
//! corrections from real code — the seven empirical adjustments that
//! made 4 -cm crates componentize. Called out inline below.

#![cfg(any())] // never compile — design frozen for future turn-on

use wit_bindgen::rt::async_support::StreamResult;
use wit_bindgen::{spawn_local, FutureReader, StreamReader};

use crate::bindings::exports::wasmos::runtime::http_streaming::{
    Guest as HttpStreamingGuest, StreamingRequest as ExportedStreamingRequest,
    StreamingResponse as ExportedStreamingResponse,
};
use crate::bindings::tegmentum::common::errors::ErrorCategory;
use crate::bindings::wasmos::host::http_streaming as host_streaming;
use crate::bindings::wasmos::runtime::types::Error;
use crate::{err, Adapter};

/// Default end-to-end timeout when the caller passes 0. Matches the
/// ADR-0003 §MVP ceiling used by the buffered sibling.
const DEFAULT_HTTP_TIMEOUT_NANOS: u64 = 30_000_000_000;

/// Body-pump buffer size. Matches the buffer size used by cli-cm /
/// filesystem-cm stream loops per the recipe corrections doc §7.
const CHUNK_BUFFER_BYTES: usize = 4096;

impl HttpStreamingGuest for Adapter {
    /// The async guest half of the streaming HTTP capability.
    ///
    /// 1. Convert the caller's `stream<u8>` request body into a
    ///    channel that backs the Layer-1 primitive's own body stream
    ///    (or, in the pass-through case, hand the stream directly to
    ///    the Layer-1 impl if wit-bindgen exposes an owned move).
    /// 2. Call the Layer-1 `fetch` — this is `async` because the WIT
    ///    is `async func`.
    /// 3. Wrap the Layer-1 body stream in our own writer; return
    ///    `streaming-response` with the new stream half so the caller
    ///    can pull chunks.
    /// 4. Spawn a pump under `wit_bindgen::spawn_local` (Recipe fix
    ///    #1: `async_support::spawn` is private in 0.60) that copies
    ///    Layer-1 chunks into the returned writer using
    ///    `read(Vec::with_capacity(N))` buffer threading (Recipe fix
    ///    #2). Loop until `StreamResult::Dropped` / `Cancelled`
    ///    (Recipe fix #7: MVP backpressure is loop-until-empty).
    async fn fetch(
        req: ExportedStreamingRequest,
        req_body: StreamReader<u8>,
    ) -> Result<ExportedStreamingResponse, Error> {
        let timeout_ns = if req.timeout_ns == 0 {
            DEFAULT_HTTP_TIMEOUT_NANOS
        } else {
            req.timeout_ns
        };

        // -- Step 1: forward the caller's request body -----------------
        // Bridge the caller's stream<u8> into a new stream<u8> we hand
        // to Layer 1. In principle wit-bindgen may allow moving the
        // stream reader through unchanged; the pump below is the
        // conservative fallback that always works.
        let (mut host_req_body_w, host_req_body_r) = wit_stream::new::<u8>();
        spawn_local(async move {
            let mut r = req_body;
            let mut buf: Vec<u8> = Vec::new();
            loop {
                if buf.len() == buf.capacity() {
                    buf.reserve(CHUNK_BUFFER_BYTES);
                }
                let (status, filled) = r.read(buf).await;
                buf = filled;
                if !buf.is_empty() {
                    let (_res, drained) = host_req_body_w.write(buf).await;
                    buf = drained; // may return the vec back per Recipe fix #2
                    buf.clear();
                }
                if matches!(status, StreamResult::Dropped | StreamResult::Cancelled) {
                    break;
                }
            }
        });

        // -- Step 2: call the Layer-1 primitive ------------------------
        // Recipe fix #3: host primitives take &[u8]-flavoured refs to
        // records; we pass the record whole and the primitive takes it
        // by move.
        let host_req = host_streaming::StreamingRequest {
            method: req.method,
            url: req.url,
            headers: req.headers,
            timeout_ns,
        };
        let host_resp = host_streaming::fetch(host_req, host_req_body_r)
            .await
            .map_err(|e| err(ErrorCategory::from(e.category), e.message))?;

        // -- Step 3: build the response record with a new stream half --
        let (mut resp_body_w, resp_body_r) = wit_stream::new::<u8>();
        let (fw, _fr) = wit_future::new::<Result<(), Error>>(|| Ok(()));

        // -- Step 4: spawn the response-body pump ---------------------
        spawn_local(async move {
            let mut r = host_resp.body;
            let mut buf: Vec<u8> = Vec::new();
            loop {
                if buf.len() == buf.capacity() {
                    buf.reserve(CHUNK_BUFFER_BYTES);
                }
                let (status, filled) = r.read(buf).await;
                buf = filled;
                if !buf.is_empty() {
                    let (_res, drained) = resp_body_w.write(buf).await;
                    buf = drained;
                    buf.clear();
                }
                if matches!(status, StreamResult::Dropped | StreamResult::Cancelled) {
                    // ADR-0003 §Streaming truncation contract: mid-body
                    // errors surface via the stream half, not the
                    // returned result. Pass the discriminant through.
                    // Cancelled = truncation; Dropped = clean EOF.
                    // Writing nothing here leaves the reader to see
                    // the same status on its next read.
                    break;
                }
            }
            let _ = fw.write(Ok(())).await;
        });

        Ok(ExportedStreamingResponse {
            status: host_resp.status,
            headers: host_resp.headers,
            body: resp_body_r,
        })
    }
}
