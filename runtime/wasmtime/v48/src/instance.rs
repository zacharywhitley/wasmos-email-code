//! Adapter-side [`wasmos_runtime_api::InstanceImpl`] backed by a
//! wasmtime `Store` + a raw `wasmtime::component::Instance` + a
//! lazily-populated wasip2 `Command` binding.

use async_trait::async_trait;

use std::sync::Arc;

use futures::future::FutureExt;
use http_body_util::{BodyExt, Full};
use wasmos_runtime_api::error::MissingImportError;
use wasmos_runtime_api::preemption::{
    BoxedPreemptionHandler, PreemptionOutcome, cooperative_preemption_unavailable,
};
use wasmos_runtime_api::runtime::{
    ExportHandle, ExportHandleImpl, InstanceImpl, MemoryView, MemoryViewImpl,
    ModuleInstanceImpl,
};
use wasmos_runtime_api::{
    CoreValue, HttpRequest, HttpResponse, RuntimeError, RuntimeResult, Value,
};
use wasmtime::Store;
use wasmtime::component::{Func, Instance};
use wasmtime_wasi::p2::bindings::Command;
use wasmtime_wasi::p2::bindings::sync::Command as CommandSync;
use wasmtime_wasi_http::WasiHttpView;
use wasmtime_wasi_http::p2::bindings::Proxy;
use wasmtime_wasi_http::p2::bindings::sync::Proxy as ProxySync;
use wasmtime_wasi_http::p2::bindings::http::types::Scheme;
use wasmtime_wasi_http::p2::body::HyperIncomingBody;

use crate::error::{internal, internal_msg};
use crate::host_state::AdapterHostState;
use crate::preemption::{PreemptionRequestedTrap, swap_handler};
use crate::value::{value_to_wasmtime, wasmtime_to_value};

/// The `WasmtimeV48Runtime`'s concrete [`InstanceImpl`]. Owns the
/// per-instantiation `wasmtime::Store<AdapterHostState>`, the raw
/// `wasmtime::component::Instance` (needed for arbitrary export
/// lookup via `call_export`), and a lazily-populated Command
/// binding (populated only if the guest exports the wasip2 Command
/// world).
pub(crate) struct WasmtimeInstance {
    pub(crate) name: String,
    pub(crate) store: Store<AdapterHostState>,
    /// The raw component instance. Used by [`Self::call_export`] for
    /// dynamic export lookup.
    pub(crate) raw: Instance,
    /// Per-instance opaque id used to stamp
    /// [`WasmtimeExportHandle`]s produced from `get_export`, so
    /// `call_export_handle` can detect (and reject) an
    /// ExportHandle produced by a different `WasmtimeInstance` on
    /// the same adapter. Defense-in-depth against caller confusion;
    /// wasmtime itself rejects cross-Store `Func` use with an
    /// error message, but the wasmos-level check surfaces a
    /// clean `RuntimeError::msg` naming the misuse instead of a
    /// wasmtime backtrace.
    pub(crate) instance_id: u64,
    /// Handle to the background task that will fire
    /// `engine.increment_epoch()` when the caller's
    /// `ExecutionLimits::execution_deadline` elapses. `None` when no
    /// deadline was configured. The Drop impl aborts the task, so
    /// if the guest finishes normally before the deadline the timer
    /// never fires — no stray increments after the instance is
    /// gone.
    pub(crate) deadline_timer: Option<tokio::task::JoinHandle<()>>,
    /// Present only when the guest exports the wasip2 Command world
    /// AND sync_dispatch is off. Populated at instantiation time so
    /// `call_wasi_command` can surface a MissingImport error cleanly
    /// if the guest doesn't implement the Command world.
    pub(crate) command: Option<Command>,
    /// Sync-mode counterpart of [`Self::command`] — populated only
    /// when `sync_dispatch = true` at instantiate. Wraps
    /// `wasmtime_wasi::p2::bindings::sync::Command`, whose
    /// `call_run(&mut store)` is a SYNC method that internally uses
    /// wasmtime-wasi's `in_tokio` helper to drive its own async work.
    /// Under sync_dispatch the store's `async_required` flag is
    /// false, so the sync path is the only one that works — the
    /// async `Command::call_run(...).await` requires an async-required
    /// store and would trap with "store configuration requires
    /// `*_async` functions".
    pub(crate) command_sync: Option<CommandSync>,
    /// Present only when the guest exports the wasi:http/proxy
    /// world (i.e. `wasi:http/incoming-handler.handle`) AND
    /// sync_dispatch is off. Populated at instantiation time so
    /// `call_wasi_http_incoming_handler` can surface a MissingImport
    /// error cleanly if the guest is not an http/proxy component.
    pub(crate) proxy: Option<Proxy>,
    /// Sync-mode counterpart of [`Self::proxy`] — populated only
    /// when `sync_dispatch = true` at instantiate. Wraps
    /// `wasmtime_wasi_http::p2::bindings::sync::Proxy` (see
    /// `command_sync` for the rationale). Under sync_dispatch,
    /// [`Self::call_wasi_http_incoming_handler`] drives this
    /// binding's `wasi_http_incoming_handler().call_handle(...)`
    /// synchronously — no tokio runtime is entered on the call
    /// path (wasmtime-wasi's sync path uses `in_tokio` internally
    /// with a fresh mini-runtime when there is no ambient tokio).
    ///
    /// # What works on this path
    ///
    /// The BUFFERED response pattern only: the guest fully writes
    /// and `finish`es its response body BEFORE returning from
    /// `handle`. Under that shape, by the time the sync
    /// `call_handle` returns, the internal
    /// `tokio::sync::mpsc<Bytes>` between the guest's
    /// outgoing-body write stream and the response body handed to
    /// the host is CLOSED with all frames queued, so
    /// [`http_body_util::BodyExt::collect`] is Ready on first poll
    /// (`.now_or_never()` observes the closed receiver as
    /// `Poll::Ready(None)` after draining queued frames) — no
    /// runtime required to finish the drain.
    ///
    /// # Why streaming is not supported here
    ///
    /// The STREAMING pattern (guest calls `set-response-outparam`
    /// early, then keeps writing body chunks until much later, or
    /// until it hits backpressure and yields via
    /// `blocking-write-and-flush` → `subscribe` → `poll`) is not
    /// supported. The mechanics are:
    ///
    /// - Guest writes go through
    ///   `wasmtime_wasi_http::p2::body::BodyWriteStream::write`,
    ///   which does `mpsc::Sender::try_send`. Once the channel
    ///   fills (`buffer_chunks + 1` slots) `check_write` returns
    ///   0 and the guest waits on the write-stream's `Pollable`.
    /// - The pollable's `ready()` is `writer.reserve().await`.
    ///   Under the sync http binding, wasmtime-wasi drives that
    ///   `await` via `in_tokio`, which enters wasmtime-wasi's
    ///   process-global `LazyLock<tokio::runtime::Runtime>` and
    ///   `block_on`s the reserve future on the guest thread.
    /// - The reserve future only wakes when the corresponding
    ///   `mpsc::Receiver` is drained (a frame is `recv`'d,
    ///   freeing one slot). The receiver lives inside the
    ///   `HyperOutgoingBody` we get through the response
    ///   oneshot, and NOTHING on the sync-dispatch call path
    ///   drains it while `call_handle` is running — the guest
    ///   thread is inside `in_tokio.block_on(reserve)` and the
    ///   host has not yet reached its `body.collect()` step
    ///   (that happens only after `call_handle` returns).
    /// - Result: the guest thread parks forever waiting for
    ///   capacity that will never open.
    ///
    /// # Routes considered
    ///
    /// - **(a) Concurrent body-drain on the sync call path.**
    ///   Technically implementable via
    ///   `wasmtime_wasi::runtime::spawn(async move {
    ///   body.collect().await })` before `call_handle`,
    ///   piggy-backing on wasmtime-wasi's global runtime for
    ///   both the drain task and the guest's `reserve()`
    ///   waits — mpsc wakers propagate cross-thread. Adds a
    ///   persistent per-request spawned task, plus the cross-
    ///   thread coordination between the drain task on the
    ///   RUNTIME's workers and the guest thread's `in_tokio`
    ///   block_on. Fundamentally shifts the sync-dispatch call
    ///   shape from "pure synchronous drive with transient
    ///   per-call `in_tokio`" to "synchronous drive plus a
    ///   call-lifetime background task", and requires the
    ///   response body to be `Send + 'static` (which
    ///   `HyperIncomingBody = UnsyncBoxBody<Bytes, Error>` is,
    ///   but that guarantee is not part of the wasmtime-wasi-http
    ///   public contract). Out of scope for the sync-dispatch
    ///   config knob as of 2026-09-23 — sync_dispatch consumers
    ///   almost universally use buffered handlers, and the
    ///   escape hatch below is clean.
    ///
    /// - **(b) A sync body-reader API from wasmtime-wasi-http.**
    ///   Not on the horizon. `HyperOutgoingBody`'s `BodyImpl`
    ///   polls `mpsc::Receiver::poll_recv`, which for streaming
    ///   returns `Pending` waiting for a wake that only fires
    ///   when the sender's task on a live tokio runtime runs.
    ///   No pending upstream API change would let a body be
    ///   drained synchronously.
    ///
    /// # Escape hatch
    ///
    /// Consumers that need HTTP streaming should build the
    /// runtime WITHOUT `RuntimeConfig::sync_dispatch(true)`.
    /// The async path in [`Self::call_wasi_http_incoming_handler`]
    /// already handles both buffered and streaming patterns
    /// cleanly via same-task concurrency (`tokio::select!` for
    /// the response arrival + `tokio::join!` on
    /// `call_handle` and `body.collect()` for the drain).
    /// `&mut Store<'_>: !Send` rules out cross-thread fan-out
    /// there, so same-task multiplexing is the pattern the async
    /// path is built around.
    pub(crate) proxy_sync: Option<ProxySync>,
    /// Phase 6.10 D1 Session 2 — the `(module, name)` yield-import
    /// pair the adapter bound at instantiate time. `Some((m, n))`
    /// when the caller declared a preemption slot on the
    /// `ExecutionContext`; `None` otherwise. The two preemption
    /// methods below check `Some(...)` matching the caller's
    /// `install_preemption_handler(module, name, ...)` arguments
    /// before touching the store's `preemption_slot` mutex.
    pub(crate) preemption_yield_import: Option<(String, String)>,
    /// Foundational-correctness follow-up (2026-09-22) — snapshot of
    /// [`wasmos_runtime_api::RuntimeConfig::sync_dispatch`] at
    /// instantiate time. When `true`, [`Self::call_export`] uses
    /// wasmtime's sync `Func::call` (via [`invoke_func_sync`])
    /// instead of `Func::call_async` — matching the sync host-import
    /// wiring done during instantiate, so the store's
    /// `async_required` flag stays `false` and the sibling
    /// `SyncInstance::call_export_reentrant` succeeds on the same
    /// instance across subsequent calls.
    pub(crate) sync_dispatch: bool,
}

impl Drop for WasmtimeInstance {
    fn drop(&mut self) {
        if let Some(handle) = self.deadline_timer.take() {
            handle.abort();
        }
    }
}

#[async_trait]
impl InstanceImpl for WasmtimeInstance {
    fn name(&self) -> &str {
        &self.name
    }

    /// ADR-0029 Phase 6.5.e follow-up (2026-09-02) — read the
    /// per-store flag stamped by
    /// [`crate::host_state::AdapterHostState::memory_limit_tripped`]
    /// when the ResourceLimiter vetoes a memory.grow against
    /// [`wasmos_runtime_api::ExecutionLimits::memory_bytes`].
    fn memory_limit_tripped(&self) -> bool {
        self.store.data().memory_limit_tripped
    }

    fn consumer_state_mut(
        &mut self,
    ) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        self.store.data_mut().consumer_state.as_deref_mut()
    }

    fn as_any_mut(&mut self) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        // ADR-0029 Phase 6.24 — adapter-internal downcast seam so
        // `SyncInstance::cross_instance_reentry_handle` (defined in
        // this same crate) can reach the concrete
        // `WasmtimeInstance` from a wasmos-api `Instance` wrapper.
        Some(self)
    }

    async fn call_wasi_command(&mut self) -> RuntimeResult<Result<(), ()>> {
        // sync_dispatch: the store was instantiated with
        // `add_to_linker_sync` under the sync-dispatch config knob, so
        // its `async_required` flag is false and the async
        // `Command::call_run(...).await` path traps with "store
        // configuration requires `*_async` functions". Route through
        // the sync `sync::Command::call_run(&mut store)` binding, which
        // does sync `Func::call` internally (wrapping wasmtime-wasi's
        // own `in_tokio` helper for the wasi side-effects). No outer
        // `tokio::block_on` is entered on this call path, so a host
        // callback that dispatches through
        // `SyncInstance::call_export_reentrant` can safely use
        // wasmtime-wasi imports without hitting the nested-runtime
        // panic in `wasmtime_wasi::runtime::in_tokio`.
        let call_result = if self.sync_dispatch {
            let command = self.command_sync.as_ref().ok_or_else(|| {
                RuntimeError::MissingImport(MissingImportError::method(
                    "wasi:cli/run@0.2.0",
                    "run",
                ))
            })?;
            command.wasi_cli_run().call_run(&mut self.store)
        } else {
            let command = self.command.as_ref().ok_or_else(|| {
                RuntimeError::MissingImport(MissingImportError::method(
                    "wasi:cli/run@0.2.0",
                    "run",
                ))
            })?;
            command.wasi_cli_run().call_run(&mut self.store).await
        };

        match call_result {
            Ok(result) => Ok(result),
            Err(e) => {
                // wasi:cli/exit.exit / exit-with-code raises an
                // anyhow error wrapping wasmtime_wasi::I32Exit. Treat
                // that as a normal termination: exit(0) => Ok(Ok(())),
                // exit(N != 0) => Ok(Err(())). This mirrors wasmtime
                // CLI's `-S cli-exit-with-code` behavior so guests
                // that call `System.exit(0)` do not surface as
                // runtime errors to the operator.
                if let Some(exit) = e.downcast_ref::<wasmtime_wasi::I32Exit>() {
                    if exit.0 == 0 {
                        return Ok(Ok(()));
                    } else {
                        return Ok(Err(()));
                    }
                }
                Err(internal(e, Some("wasi:cli/run.run")))
            }
        }
    }

    async fn call_wasi_http_incoming_handler(
        &mut self,
        request: HttpRequest,
    ) -> RuntimeResult<HttpResponse> {
        // The guest must be a wasi:http/proxy component. Under
        // sync_dispatch the sync `proxy_sync` binding is populated
        // (and `proxy` is None); non-sync the async `proxy` binding
        // is populated. Not-a-proxy in either mode surfaces the same
        // MissingImport shape `call_wasi_command` uses.
        let is_proxy = if self.sync_dispatch {
            self.proxy_sync.is_some()
        } else {
            self.proxy.is_some()
        };
        if !is_proxy {
            return Err(RuntimeError::MissingImport(MissingImportError::method(
                "wasi:http/incoming-handler@0.2.0",
                "handle",
            )));
        }

        // Portable request → wasmtime IncomingRequest resource.
        // Build an http::Request first, then hand it to the
        // WasiHttpView helper on our AdapterHostState.
        let scheme = if request.scheme.eq_ignore_ascii_case("https") {
            Scheme::Https
        } else {
            Scheme::Http
        };
        let body: HyperIncomingBody = Full::new(bytes::Bytes::from(request.body))
            .map_err(|never| match never {})
            .boxed_unsync();
        // wasi:http/incoming-handler requires either an authority in
        // the URI or a Host header. Synthesise "localhost" when the
        // caller supplied neither — the guest normally doesn't care
        // about the exact host, just needs SOMETHING to parse the
        // scoped URI. Real HTTP clients always send Host; wasmos
        // callers building requests from scratch shouldn't be forced
        // to.
        let authority: &str = request.authority.as_deref().unwrap_or("localhost");
        let builder = http::Request::builder()
            .method(request.method.as_str())
            .uri(request.path_with_query.as_str())
            .header(http::header::HOST, authority);
        let mut http_req = builder
            .body(body)
            .map_err(|e| internal(e.into(), Some("wasi:http build request")))?;
        for (k, v) in request.headers {
            let name = http::header::HeaderName::from_bytes(k.as_bytes())
                .map_err(|e| internal(e.into(), Some("wasi:http header name")))?;
            let value = http::header::HeaderValue::from_bytes(&v)
                .map_err(|e| internal(e.into(), Some("wasi:http header value")))?;
            http_req.headers_mut().append(name, value);
        }

        let incoming = self
            .store
            .data_mut()
            .http()
            .new_incoming_request(scheme, http_req)
            .map_err(|e| internal(e.into(), Some("wasi:http new-incoming-request")))?;

        let (sender, mut receiver) = tokio::sync::oneshot::channel();
        let outparam = self
            .store
            .data_mut()
            .http()
            .new_response_outparam(sender)
            .map_err(|e| internal(e, Some("wasi:http new-response-outparam")))?;

        if self.sync_dispatch {
            // Sync path: drive the sync Proxy binding's
            // `wasi_http_incoming_handler().call_handle` synchronously.
            // The sync `call_handle` returns only after the guest's
            // `handle` finishes, so this path supports the BUFFERED
            // pattern — guest calls
            // `set-response-outparam(outparam, resp)` and finishes the
            // body before returning from handle. Streaming (guest
            // sets response early and keeps writing after handle
            // returns) is INTENTIONALLY not supported here — see the
            // `proxy_sync` doc-comment on `WasmtimeInstance` for the
            // mechanism breakdown, the two routes considered, and the
            // escape hatch (drop sync_dispatch for streaming
            // workloads; the async path below handles both patterns
            // via tokio::select! + tokio::join!).
            let proxy_sync = self
                .proxy_sync
                .as_ref()
                .expect("checked above: sync_dispatch implies proxy_sync.is_some()");
            let handle_result = proxy_sync
                .wasi_http_incoming_handler()
                .call_handle(&mut self.store, incoming, outparam);

            // By the time handle returned, the outparam sender either
            // fired (guest called `set-response-outparam`) or was
            // dropped (guest never set). No `.await` required —
            // `try_recv()` observes the terminal state directly.
            use tokio::sync::oneshot::error::TryRecvError;
            let response = match receiver.try_recv() {
                Ok(Ok(resp)) => resp,
                Ok(Err(err)) => {
                    return Err(internal_msg(
                        format!("{err:?}"),
                        "wasi:http guest signalled response-outparam Err",
                    ));
                }
                Err(TryRecvError::Closed) => {
                    // Sender dropped: guest returned from handle
                    // without ever setting the response. Prefer
                    // surfacing the underlying call_handle error if
                    // one is available.
                    if let Err(e) = handle_result {
                        return Err(internal(e, Some("wasi:http call_handle")));
                    }
                    return Err(internal_msg(
                        "guest never sent a response".to_string(),
                        "wasi:http/incoming-handler.handle",
                    ));
                }
                Err(TryRecvError::Empty) => {
                    // Sender still alive and un-fired after handle
                    // returned. This shouldn't be reachable — when
                    // `handle` returns, the guest's `own` of the
                    // outparam resource is dropped, which drops the
                    // sender if the guest didn't consume it via
                    // `set-response`. Surface a targeted diagnostic
                    // rather than deadlocking on a `.await`.
                    if let Err(e) = handle_result {
                        return Err(internal(e, Some("wasi:http call_handle")));
                    }
                    return Err(internal_msg(
                        "response-outparam sender still alive and un-fired \
                         after handle returned (sync_dispatch path expects the \
                         guest's `own` to have been consumed or dropped)"
                            .to_string(),
                        "wasi:http/incoming-handler.handle",
                    ));
                }
            };

            if let Err(e) = handle_result {
                return Err(internal(e, Some("wasi:http call_handle post-response")));
            }

            // Body-collect. Under sync_dispatch we require the
            // buffered pattern: the guest's `finish` on the outgoing
            // body has already been called (handle has returned), so
            // the internal channel is closed with all frames queued.
            // `Collect::poll` reads frames from a `tokio::mpsc`
            // receiver — receivers accept `poll_recv` calls without a
            // runtime context and return Ready(Some(_)) / Ready(None)
            // as long as data / a close marker is queued, so this
            // future is Ready on first poll.
            let (parts, body) = response.into_parts();
            let collect_result = body.collect().now_or_never().ok_or_else(|| {
                RuntimeError::msg(
                    "wasi:http/incoming-handler.handle: the response body future \
                     was still Pending after `handle` returned on the sync-dispatch \
                     call path. \
                     \
                     `RuntimeConfig::sync_dispatch(true)` supports the BUFFERED \
                     response pattern only: the guest must fully write and \
                     `finish` its response body BEFORE returning from \
                     `handle`. Under buffered mode the internal \
                     tokio::sync::mpsc between the guest's outgoing-body write \
                     stream and the host-side response body is closed with all \
                     frames queued by the time `call_handle` returns, so \
                     `body.collect()` is Ready on first poll and no async \
                     drain is required. \
                     \
                     Reaching this error means the guest EITHER set the \
                     response outparam and kept writing body chunks after \
                     handle returned (streaming shape — the mpsc is still \
                     open at this point) OR left the mpsc non-empty with the \
                     sender still alive for some other reason. Streaming \
                     under sync_dispatch is intentionally not supported: it \
                     would require draining the mpsc concurrently with the \
                     guest's `handle` execution (so the guest's \
                     `blocking-write-and-flush` can make progress past \
                     backpressure), which is same-task async concurrency the \
                     sync-dispatch call path does not enter. \
                     \
                     Fix: build the runtime WITHOUT sync_dispatch for \
                     streaming HTTP workloads. The async path in \
                     `WasmtimeInstance::call_wasi_http_incoming_handler` \
                     already handles both buffered and streaming patterns \
                     cleanly via tokio::select! + tokio::join!. See the \
                     `proxy_sync` doc-comment on `WasmtimeInstance` for the \
                     full mechanism breakdown and the two routes considered \
                     for supporting streaming under sync_dispatch.",
                )
            })?;
            let bytes = collect_result
                .map_err(|e| internal_msg(format!("{e:?}"), "wasi:http body collect"))?
                .to_bytes()
                .to_vec();
            let headers = parts
                .headers
                .iter()
                .map(|(k, v)| (k.as_str().to_string(), v.as_bytes().to_vec()))
                .collect();
            return Ok(HttpResponse {
                status: parts.status.as_u16(),
                headers,
                body: bytes,
            });
        }

        // Async path — see the sync branch above for the mode split
        // rationale. Async proxy binding drives call_handle +
        // body-drain concurrently in the same task via
        // `tokio::select!` / `tokio::join!` (`&mut Store<'_>: !Send`
        // rules out task fan-out).
        let proxy = self
            .proxy
            .as_ref()
            .expect("checked above: !sync_dispatch implies proxy.is_some()");

        // wasi:http/incoming-handler.handle can either:
        //   a) buffer the whole body in the guest and finish before
        //      returning (the pattern most simple handlers use), or
        //   b) stream the body — set the response via the outparam
        //      early, then keep writing chunks over `handle`'s
        //      remaining execution. The host must drain those
        //      chunks as they arrive, otherwise the guest's
        //      `blocking-write-and-flush` blocks on backpressure
        //      that only clears if the host reads → deadlock.
        //
        // So we drive `call_handle` in the SAME task alongside the
        // receiver (to get the response handle) and the body-drain
        // (to relieve backpressure). Same-task concurrency avoids
        // `&mut Store<'_>: !Send`; `tokio::select!` + `tokio::join!`
        // multiplex the polls.
        let handle_fut =
            proxy
                .wasi_http_incoming_handler()
                .call_handle(&mut self.store, incoming, outparam);
        tokio::pin!(handle_fut);

        // Step 1: poll handle + receiver together until the
        // response arrives OR handle finishes without setting it.
        // Track whether handle completed inside this step — if it
        // did, we MUST NOT poll it again in step 2 (polling a
        // completed future is UB for the async blocks bindgen
        // emits and panics with "resumed after completion").
        let mut handle_done: Option<wasmtime::Result<()>> = None;
        let response = tokio::select! {
            biased;
            recv = &mut receiver => match recv {
                Ok(Ok(resp)) => resp,
                Ok(Err(err)) => {
                    return Err(internal_msg(
                        format!("{err:?}"),
                        "wasi:http guest signalled response-outparam Err",
                    ));
                }
                Err(_recv_err) => {
                    // Sender dropped without setting a response.
                    // Await handle to surface its error (or a
                    // "guest never sent" if it just returned Ok).
                    let handle_result = (&mut handle_fut).await;
                    if let Err(e) = handle_result {
                        return Err(internal(e, Some("wasi:http call_handle")));
                    }
                    return Err(internal_msg(
                        "guest never sent a response".to_string(),
                        "wasi:http/incoming-handler.handle",
                    ));
                }
            },
            result = &mut handle_fut => {
                // Handle returned before the receiver observed the
                // response. The send may still be in flight (buffered
                // handler: `set` → `finish` → `return`, all
                // synchronously). Race the receiver one more time.
                handle_done = Some(result);
                let recv = receiver.await;
                match recv {
                    Ok(Ok(resp)) => resp,
                    _ => {
                        let handle_result = handle_done.take().unwrap();
                        if let Err(e) = handle_result {
                            return Err(internal(e, Some("wasi:http call_handle")));
                        }
                        return Err(internal_msg(
                            "guest never sent a response".to_string(),
                            "wasi:http/incoming-handler.handle",
                        ));
                    }
                }
            }
        };

        // Step 2: drive body.collect.
        //
        // If handle is already done (buffered case), just collect —
        // the mpsc is closed with all frames queued.
        //
        // If handle hasn't finished yet, `tokio::join!` on the same
        // task deadlocks: the guest's `blocking-write-and-flush`
        // (inside handle, once the body doesn't fit in the mpsc's
        // `buffer_chunks + 1` slot budget in one shot) reaches
        // wasmtime-wasi's `in_tokio(pollable.ready())` which does
        // `Handle::current().block_on`. That synchronously blocks
        // the CURRENT worker while the co-scheduled `collect_fut`
        // sits waiting on the same task poll → guest's `reserve()`
        // never wakes → hang at ~2 KB.
        //
        // Fix: drain the body on a dedicated OS thread that carries
        // its own tokio runtime. That runtime's block_on is
        // independent of our private tokio_rt, so blocking one does
        // not block the other. Mpsc wakers cross threads freely.
        // We drive handle_fut in the current task (async, on our
        // tokio_rt) and pull the collect result off the OS thread
        // via a `tokio::sync::oneshot` when both are done.
        let (parts, body) = response.into_parts();
        let (handle_result, collect_result) = if handle_done.is_some() {
            let cr = body.collect().await;
            (handle_done.take().unwrap(), cr)
        } else {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let drain_thread = std::thread::Builder::new()
                .name("wasmos-wasi-http-body-drain".into())
                .spawn(move || {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("build drain-thread runtime");
                    let result = rt.block_on(body.collect());
                    // Receiver may be dropped if the outer task
                    // aborted; ignore the send error.
                    let _ = tx.send(result);
                })
                .expect("spawn drain thread");
            let handle_result = (&mut handle_fut).await;
            let collect_result = rx.await.map_err(|e| {
                internal_msg(
                    format!("drain thread dropped without sending: {e}"),
                    "wasi:http body collect",
                )
            })?;
            drain_thread
                .join()
                .expect("drain thread panicked");
            (handle_result, collect_result)
        };
        if let Err(e) = handle_result {
            return Err(internal(e, Some("wasi:http call_handle post-response")));
        }
        let bytes = collect_result
            .map_err(|e| internal_msg(format!("{e:?}"), "wasi:http body collect"))?
            .to_bytes()
            .to_vec();
        let headers = parts
            .headers
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.as_bytes().to_vec()))
            .collect();
        Ok(HttpResponse {
            status: parts.status.as_u16(),
            headers,
            body: bytes,
        })
    }

    async fn call_export(&mut self, name: &str, args: &[Value]) -> RuntimeResult<Vec<Value>> {
        let func = resolve_export(&self.raw, &mut self.store, name)?;
        if self.sync_dispatch {
            // Foundational-correctness follow-up (2026-09-22) — sync
            // dispatch mode. Wire matches sync host-import wiring at
            // instantiate: use wasmtime's sync `Func::call` so the
            // store's `async_required` flag stays `false` and a
            // subsequent `SyncInstance::call_export_reentrant`
            // succeeds on the same instance. `call_export` remains
            // `async fn` at the trait level; the body just doesn't
            // hit any `.await` in sync mode.
            invoke_func_sync(func, &mut self.store, args)
        } else {
            invoke_func(func, &mut self.store, args).await
        }
    }

    async fn get_export(&mut self, name: &str) -> RuntimeResult<ExportHandle> {
        let func = resolve_export(&self.raw, &mut self.store, name)?;
        Ok(ExportHandle::from_impl(Arc::new(WasmtimeExportHandle {
            func,
            instance_id: self.instance_id,
        })))
    }

    async fn call_export_handle(
        &mut self,
        handle: &ExportHandle,
        args: &[Value],
    ) -> RuntimeResult<Vec<Value>> {
        let wt = handle
            .as_any()
            .downcast_ref::<WasmtimeExportHandle>()
            .ok_or_else(|| {
                RuntimeError::msg(
                    "call_export_handle: ExportHandle did not come from this adapter \
                     (wasmos-runtime-wasmtime-v48)",
                )
            })?;
        // Defense-in-depth same-instance check. Wasmtime itself
        // rejects cross-Store Func use, but its error is a
        // backtrace-heavy generic message; catching here surfaces
        // the misuse with a clear diagnostic.
        if wt.instance_id != self.instance_id {
            return Err(RuntimeError::msg(format!(
                "call_export_handle: ExportHandle originates from a \
                 different Instance (handle instance_id={}, target \
                 instance_id={}). The ExportHandle from Instance A \
                 cannot be invoked on Instance B — wasmtime's \
                 Store-lifetime rules forbid cross-Store Func use.",
                wt.instance_id, self.instance_id,
            )));
        }
        // `func` is Copy — safe to snapshot for the async call.
        if self.sync_dispatch {
            invoke_func_sync(wt.func, &mut self.store, args)
        } else {
            invoke_func(wt.func, &mut self.store, args).await
        }
    }

    /// Phase 6.10 D1 Session 2 — swap `handler` into the store's
    /// preemption cell. Verifies:
    ///
    ///  1. The instance was instantiated with a preemption slot
    ///     (i.e. `context.preemption_slot` was `Some`), else
    ///     `CapabilityUnavailable`.
    ///  2. The `(module, name)` matches what the slot was bound
    ///     to — mismatch is a caller bug (they'd get a silent
    ///     no-op otherwise since the wasmtime yield-import
    ///     binding is fixed at instantiate time). Surface as
    ///     `CapabilityUnavailable` with the same well-known
    ///     capability id so consumers use one error-check.
    async fn install_preemption_handler(
        &mut self,
        module: &str,
        name: &str,
        handler: BoxedPreemptionHandler,
    ) -> RuntimeResult<()> {
        let Some(expected) = self.preemption_yield_import.as_ref() else {
            // Empty available-caps list — the WamrRuntime-style
            // "adapter doesn't support the capability" case
            // would populate this; here the case is "adapter
            // supports the capability but this instance wasn't
            // preemption-enabled." Callers who want to
            // enumerate the runtime's caps use
            // `runtime.metadata().capabilities()`; the error's
            // `required` field names the specific gap.
            return Err(cooperative_preemption_unavailable(Vec::new()));
        };
        if expected.0 != module || expected.1 != name {
            return Err(RuntimeError::msg(format!(
                "install_preemption_handler: (module, name) = ({module:?}, {name:?}) does not \
                 match the bound yield-import ({:?}, {:?}) declared on the ExecutionContext's \
                 preemption_slot at instantiate time",
                expected.0, expected.1,
            )));
        }
        let Some(cell) = self.store.data().preemption_slot.as_ref() else {
            // Should be unreachable — preemption_yield_import is
            // Some iff the slot was populated at instantiate
            // time. Belt-and-braces: fail loudly.
            return Err(RuntimeError::msg(
                "install_preemption_handler: adapter bug — preemption_yield_import is Some \
                 but AdapterHostState.preemption_slot is None",
            ));
        };
        let _prev = swap_handler(cell, handler);
        Ok(())
    }

    /// Phase 6.10 D1 Session 2 — run the export normally + catch
    /// the adapter's typed preemption trap via
    /// `err.downcast_ref::<PreemptionRequestedTrap>()`. See the
    /// `preemption.rs` module for the trap-injection design.
    async fn call_export_preemptible(
        &mut self,
        name: &str,
        args: &[Value],
    ) -> RuntimeResult<PreemptionOutcome> {
        if self.preemption_yield_import.is_none() {
            // Empty available-caps list — the WamrRuntime-style
            // "adapter doesn't support the capability" case
            // would populate this; here the case is "adapter
            // supports the capability but this instance wasn't
            // preemption-enabled." Callers who want to
            // enumerate the runtime's caps use
            // `runtime.metadata().capabilities()`; the error's
            // `required` field names the specific gap.
            return Err(cooperative_preemption_unavailable(Vec::new()));
        }
        let func = resolve_export(&self.raw, &mut self.store, name)?;
        // Same shape as `invoke_func` but we bypass its
        // `.map_err(internal)` — we need to inspect the raw
        // `wasmtime::Error` for a PreemptionRequestedTrap
        // downcast before deciding whether to surface as
        // `Preempted` or `Trapped`.
        let param_types: Vec<wasmtime::component::Type> =
            func.ty(&self.store).params().map(|(_, t)| t).collect();
        let mut wt_args: Vec<wasmtime::component::Val> = Vec::with_capacity(args.len());
        for (i, v) in args.iter().enumerate() {
            let target = param_types.get(i);
            wt_args.push(value_to_wasmtime(v, self.store.data_mut(), target)?);
        }
        let results_len = func.ty(&self.store).results().len();
        let mut wt_results: Vec<wasmtime::component::Val> = (0..results_len)
            .map(|_| wasmtime::component::Val::Bool(false))
            .collect();
        match func
            .call_async(&mut self.store, &wt_args, &mut wt_results)
            .await
        {
            Ok(()) => {
                let mut out = Vec::with_capacity(wt_results.len());
                for v in &wt_results {
                    out.push(wasmtime_to_value(v, self.store.data_mut())?);
                }
                Ok(PreemptionOutcome::Completed(out))
            }
            Err(e) => {
                if e.downcast_ref::<PreemptionRequestedTrap>().is_some() {
                    Ok(PreemptionOutcome::Preempted)
                } else {
                    Ok(PreemptionOutcome::Trapped(internal(
                        e,
                        Some("call_export_preemptible"),
                    )))
                }
            }
        }
    }
}

/// Adapter-side wrapper: carries a wasmtime `Func` alongside the
/// opaque handle. Cheap Copy — the Arc<dyn ExportHandleImpl>
/// outer wrapping keeps the trait-object shape without a
/// per-call clone of the Func.
pub(crate) struct WasmtimeExportHandle {
    pub(crate) func: Func,
    /// The originating [`WasmtimeInstance::instance_id`]. Checked
    /// in `call_export_handle` to reject an ExportHandle produced
    /// on a different Instance — same-Store rule enforcement.
    pub(crate) instance_id: u64,
}

impl ExportHandleImpl for WasmtimeExportHandle {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// Shared name-lookup helper for both `call_export` and
/// `get_export`. Same two-shape resolution the pre-refactor code
/// used: "foo" (root export) and "iface#method"
/// (`#`-delimited nested path for wit-bindgen-style interface
/// exports).
pub(crate) fn resolve_export(
    instance: &Instance,
    mut store: impl wasmtime::AsContextMut<Data = AdapterHostState>,
    name: &str,
) -> RuntimeResult<Func> {
    if let Some((iface, method)) = name.split_once('#') {
        let iface_idx = instance
            .get_export_index(store.as_context_mut(), None, iface)
            .ok_or_else(|| {
                RuntimeError::MissingImport(MissingImportError::interface(iface.to_string()))
            })?;
        let method_idx = instance
            .get_export_index(store.as_context_mut(), Some(&iface_idx), method)
            .ok_or_else(|| {
                RuntimeError::MissingImport(MissingImportError::interface(name.to_string()))
            })?;
        instance
            .get_func(store.as_context_mut(), &method_idx)
            .ok_or_else(|| {
                RuntimeError::MissingImport(MissingImportError::interface(name.to_string()))
            })
    } else {
        instance
            .get_func(store.as_context_mut(), name)
            .ok_or_else(|| {
                RuntimeError::MissingImport(MissingImportError::interface(name.to_string()))
            })
    }
}

/// Shared invoke helper. Marshals Value args → wasmtime component
/// Vals, calls, marshals results back. Same value-marshalling
/// contract as the pre-refactor `call_export`.
pub(crate) async fn invoke_func(
    func: Func,
    mut store: impl wasmtime::AsContextMut<Data = AdapterHostState>,
    args: &[Value],
) -> RuntimeResult<Vec<Value>> {
    // Snapshot the WIT param types so `value_to_wasmtime` can dispatch on
    // Own vs Borrow at the resource-lowering site. For `borrow<T>` params
    // the store entry is preserved (keep-alive lower); for `own<T>` it's
    // consumed as before.
    let param_types: Vec<wasmtime::component::Type> =
        func.ty(store.as_context()).params().map(|(_, t)| t).collect();
    let mut wt_args: Vec<wasmtime::component::Val> = Vec::with_capacity(args.len());
    for (i, v) in args.iter().enumerate() {
        let target = param_types.get(i);
        wt_args.push(value_to_wasmtime(
            v,
            store.as_context_mut().data_mut(),
            target,
        )?);
    }

    let results_len = func.ty(store.as_context()).results().len();
    let mut wt_results: Vec<wasmtime::component::Val> = (0..results_len)
        .map(|_| wasmtime::component::Val::Bool(false))
        .collect();

    func.call_async(store.as_context_mut(), &wt_args, &mut wt_results)
        .await
        .map_err(|e| internal(e, Some("call_export")))?;

    // Post-return is a no-op in wasmtime 42+ (deprecated) — see
    // the 42.0.0 release notes. Deliberately not called.

    let mut out = Vec::with_capacity(wt_results.len());
    for v in &wt_results {
        out.push(wasmtime_to_value(v, store.as_context_mut().data_mut())?);
    }
    Ok(out)
}

/// Synchronous sibling of [`invoke_func`]. Same value-marshalling
/// contract — `Value::Resource` in `args` is lowered against the
/// store's per-instance resource table (via `AdapterHostState`),
/// and returned resources are registered back into the same table
/// — but the wasmtime call uses `Func::call` (sync) instead of
/// `Func::call_async`.
///
/// Provided for cross-instance sync reentry: a sync host handler
/// on one `SyncInstance` reaches into a different `SyncInstance`'s
/// store to dispatch a nested export. The nested call cannot use
/// `call_async` because the caller sits on a tokio executor thread
/// driving `block_on` for its own instance — a second `block_on`
/// on a different tokio runtime would deadlock or panic.
///
/// # Preconditions
///
/// The target instance must be QUIESCENT (no `call_export` in
/// progress). Cross-instance reentry into an already-running
/// instance is UB regardless of how the dispatch is spelled.
///
/// # Wasmtime config note
///
/// `Func::call` (sync) on a component function of an async-support
/// store works in wasmtime 48 when the target component instance's
/// `may_enter` gate is permissive. For cross-instance dispatch this
/// is trivially satisfied (the target's `may_enter` sees no
/// already-entered state — the entered instance is the caller's).
/// Same-instance sync reentry (Phase 6.22) has to trade away
/// `wasm_component_model_async` to make this work; cross-instance
/// does not.
pub(crate) fn invoke_func_sync(
    func: Func,
    mut store: impl wasmtime::AsContextMut<Data = AdapterHostState>,
    args: &[Value],
) -> RuntimeResult<Vec<Value>> {
    let param_types: Vec<wasmtime::component::Type> =
        func.ty(store.as_context()).params().map(|(_, t)| t).collect();
    let mut wt_args: Vec<wasmtime::component::Val> = Vec::with_capacity(args.len());
    for (i, v) in args.iter().enumerate() {
        let target = param_types.get(i);
        wt_args.push(value_to_wasmtime(
            v,
            store.as_context_mut().data_mut(),
            target,
        )?);
    }

    let results_len = func.ty(store.as_context()).results().len();
    let mut wt_results: Vec<wasmtime::component::Val> = (0..results_len)
        .map(|_| wasmtime::component::Val::Bool(false))
        .collect();

    func.call(store.as_context_mut(), &wt_args, &mut wt_results)
        .map_err(|e| internal(e, Some("call_export_sync")))?;

    let mut out = Vec::with_capacity(wt_results.len());
    for v in &wt_results {
        out.push(wasmtime_to_value(v, store.as_context_mut().data_mut())?);
    }
    Ok(out)
}

/// Store-data type for the core-module direct-call path. Carries
/// the memory budget from `ExecutionContext::limits.memory_bytes`
/// so wasmtime's `ResourceLimiter` can veto a `memory.grow` that
/// would exceed it, and records that a veto happened so
/// [`ModuleInstanceImpl::memory_limit_tripped`] can distinguish a
/// resource-exhaustion trap from an ordinary trap (girder §8.4).
///
/// Previously `()` — the ResourceLimiter has no place to live on a
/// unit store. Girder Stage 2+3 (2026-09-24) needs this so a SIR
/// actor's private-memory grow past its `Budgets::max_linear_memory_bytes`
/// classifies as `ResourceExhausted` instead of a plain `Trap`.
pub(crate) struct ModuleStoreState {
    /// Upper bound on total linear-memory bytes (across all memories
    /// in the instance). `None` = unbounded (`ResourceLimiter` allows
    /// any grow). Mirrors [`AdapterHostState::memory_bytes`].
    pub(crate) memory_bytes: Option<u64>,
    /// Set to `true` when [`Self::memory_growing`] denies a grow
    /// against `memory_bytes`. Consumers read it after a call that
    /// returned an error to route the error into the right failure
    /// class (girder classifies this as `ResourceExhausted`).
    pub(crate) memory_limit_tripped: bool,
    /// Consumer state (taken from `ExecutionContext::consumer_state`)
    /// stored in the Store's data so it is reachable from core-import
    /// handlers via `CoreImportContext::consumer_state()` and from the
    /// epoch-deadline callback. Girder migration Stage 5 Path A
    /// (2026-09-24) needed both surfaces to reach the same slot —
    /// raw-tvm's `alloc` core-import call handler reads it to project
    /// `TvmHost`, and the actor's fairness callback reads it to
    /// increment `turn_slices`.
    pub(crate) consumer_state: Option<Box<dyn std::any::Any + Send + 'static>>,
}

impl ModuleStoreState {
    pub(crate) fn new(
        memory_bytes: Option<u64>,
        consumer_state: Option<Box<dyn std::any::Any + Send + 'static>>,
    ) -> Self {
        Self {
            memory_bytes,
            memory_limit_tripped: false,
            consumer_state,
        }
    }
}

impl wasmtime::ResourceLimiter for ModuleStoreState {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        match self.memory_bytes {
            Some(cap) if desired as u64 > cap => {
                self.memory_limit_tripped = true;
                Ok(false)
            }
            _ => Ok(true),
        }
    }

    fn table_growing(
        &mut self,
        _current: usize,
        _desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(true)
    }
}

/// Phase 6.5 — core-module direct-call instance. Analogous to the
/// component `WasmtimeInstance` above but for the core-Wasm path;
/// no AdapterHostState, no ResourceTable, no WASI. Store data is
/// [`ModuleStoreState`] — small carrier for the ResourceLimiter
/// that honours `ExecutionContext::limits.memory_bytes`.
///
/// Consumer entry via [`wasmos_runtime_api::Runtime::instantiate_module`]
/// → returns [`wasmos_runtime_api::ModuleInstance`] wrapping this
/// type behind the opaque handle.
pub(crate) struct WasmtimeModuleInstance {
    pub(crate) name: String,
    pub(crate) store: Store<ModuleStoreState>,
    pub(crate) instance: wasmtime::Instance,
}

#[async_trait]
impl ModuleInstanceImpl for WasmtimeModuleInstance {
    fn name(&self) -> &str {
        &self.name
    }

    /// True when this instance's store-attached ResourceLimiter
    /// vetoed a `memory.grow` against `ExecutionContext::limits.
    /// memory_bytes`. Mirrors [`WasmtimeInstance::memory_limit_tripped`]
    /// on the component path.
    fn memory_limit_tripped(&self) -> bool {
        self.store.data().memory_limit_tripped
    }

    async fn call_function(
        &mut self,
        name: &str,
        args: &[CoreValue],
    ) -> RuntimeResult<Vec<CoreValue>> {
        let func = self
            .instance
            .get_func(&mut self.store, name)
            .ok_or_else(|| {
                RuntimeError::MissingImport(MissingImportError::interface(name.to_string()))
            })?;
        let ty = func.ty(&self.store);

        // Marshal args CoreValue → wasmtime::Val.
        let params: Vec<wasmtime::Val> = args.iter().map(core_value_to_wasmtime).collect();
        // Validate arg-count matches signature; wasmtime's call_async
        // will also validate, but a clean up-front error is friendlier.
        if params.len() != ty.params().len() {
            return Err(RuntimeError::msg(format!(
                "core function {name:?} expects {} args, got {}",
                ty.params().len(),
                params.len()
            )));
        }

        // Prepare results buffer sized per signature.
        let mut results: Vec<wasmtime::Val> = ty.results().map(|vt| default_val_for(vt)).collect();

        func.call_async(&mut self.store, &params, &mut results)
            .await
            .map_err(|e| internal(e, Some("call_function")))?;

        // Marshal results back.
        results.iter().map(wasmtime_val_to_core).collect()
    }

    async fn read_memory(
        &mut self,
        name: &str,
        offset: u64,
        dest: &mut [u8],
    ) -> RuntimeResult<()> {
        let mem = self.export_memory(name)?;
        let src = mem.data(&self.store);
        let start = offset as usize;
        let end = start
            .checked_add(dest.len())
            .ok_or_else(|| RuntimeError::msg("read_memory: offset+len overflow"))?;
        if end > src.len() {
            return Err(RuntimeError::msg(format!(
                "read_memory({name:?}): range {start}..{end} exceeds memory size {}",
                src.len()
            )));
        }
        dest.copy_from_slice(&src[start..end]);
        Ok(())
    }

    async fn write_memory(
        &mut self,
        name: &str,
        offset: u64,
        src: &[u8],
    ) -> RuntimeResult<()> {
        let mem = self.export_memory(name)?;
        let dest = mem.data_mut(&mut self.store);
        let start = offset as usize;
        let end = start
            .checked_add(src.len())
            .ok_or_else(|| RuntimeError::msg("write_memory: offset+len overflow"))?;
        if end > dest.len() {
            return Err(RuntimeError::msg(format!(
                "write_memory({name:?}): range {start}..{end} exceeds memory size {}",
                dest.len()
            )));
        }
        dest[start..end].copy_from_slice(src);
        Ok(())
    }

    async fn memory_size(&mut self, name: &str) -> RuntimeResult<u64> {
        let mem = self.export_memory(name)?;
        Ok(mem.data_size(&self.store) as u64)
    }

    async fn grow_memory(&mut self, name: &str, delta_pages: u64) -> RuntimeResult<u64> {
        let mem = self.export_memory(name)?;
        mem.grow(&mut self.store, delta_pages)
            .map_err(|e| internal(e, Some("grow_memory")))
    }

    fn memory_view(&mut self, name: &str) -> RuntimeResult<MemoryView<'_>> {
        // NB: export_memory returns a Copy handle. The mut borrow of
        // `self` released on return; borrowing `self.store` separately
        // now is fine.
        let memory = self.export_memory(name)?;
        Ok(MemoryView::from_impl(Box::new(WasmtimeMemoryView {
            memory,
            store: &mut self.store,
        })))
    }

    fn consumer_state_mut(
        &mut self,
    ) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        // Girder Stage 5 Path A (2026-09-24): consumer state now lives
        // on `ModuleStoreState` inside the Store's data (was on the
        // WasmtimeModuleInstance struct) so core-import handlers can
        // reach it through `CoreImportContext::consumer_state`. This
        // accessor mirrors the same slot for callers who reach it
        // through `ModuleInstance` directly (girder's actor-level
        // `mem_tripped` / per-turn-slice reset routes).
        self.store.data_mut().consumer_state.as_deref_mut()
    }

    async fn call_indirect(
        &mut self,
        table_name: &str,
        slot: u32,
        args: &[CoreValue],
    ) -> RuntimeResult<Vec<CoreValue>> {
        let table = self.export_table(table_name)?;
        let val = table
            .get(&mut self.store, slot as u64)
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "call_indirect({table_name:?}, {slot}): out-of-bounds table slot"
                ))
            })?;
        let func = val
            .unwrap_func()
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "call_indirect({table_name:?}, {slot}): table entry is not a funcref (or is null)"
                ))
            })?
            .clone();

        let params: Vec<wasmtime::Val> = args.iter().map(core_value_to_wasmtime).collect();
        let ty = func.ty(&self.store);
        if params.len() != ty.params().len() {
            return Err(RuntimeError::msg(format!(
                "call_indirect({table_name:?}, {slot}): func expects {} args, got {}",
                ty.params().len(),
                params.len(),
            )));
        }
        let mut results: Vec<wasmtime::Val> = ty.results().map(|vt| default_val_for(vt)).collect();
        func.call_async(&mut self.store, &params, &mut results)
            .await
            .map_err(|e| internal(e, Some("call_indirect")))?;
        results.iter().map(wasmtime_val_to_core).collect()
    }

}

impl WasmtimeModuleInstance {
    fn export_memory(&mut self, name: &str) -> RuntimeResult<wasmtime::Memory> {
        match self.instance.get_export(&mut self.store, name) {
            Some(wasmtime::Extern::Memory(m)) => Ok(m),
            Some(_) => Err(RuntimeError::msg(format!(
                "ModuleInstance: export {name:?} exists but is not a memory"
            ))),
            None => Err(RuntimeError::msg(format!(
                "ModuleInstance: no exported memory named {name:?}"
            ))),
        }
    }

    fn export_table(&mut self, name: &str) -> RuntimeResult<wasmtime::Table> {
        match self.instance.get_export(&mut self.store, name) {
            Some(wasmtime::Extern::Table(t)) => Ok(t),
            Some(_) => Err(RuntimeError::msg(format!(
                "ModuleInstance: export {name:?} exists but is not a table"
            ))),
            None => Err(RuntimeError::msg(format!(
                "ModuleInstance: no exported table named {name:?}"
            ))),
        }
    }
}

pub(crate) fn core_value_to_wasmtime(v: &CoreValue) -> wasmtime::Val {
    match v {
        CoreValue::I32(x) => wasmtime::Val::I32(*x),
        CoreValue::I64(x) => wasmtime::Val::I64(*x),
        CoreValue::F32(x) => wasmtime::Val::F32(x.to_bits()),
        CoreValue::F64(x) => wasmtime::Val::F64(x.to_bits()),
    }
}

pub(crate) fn wasmtime_val_to_core(v: &wasmtime::Val) -> RuntimeResult<CoreValue> {
    match v {
        wasmtime::Val::I32(x) => Ok(CoreValue::I32(*x)),
        wasmtime::Val::I64(x) => Ok(CoreValue::I64(*x)),
        wasmtime::Val::F32(bits) => Ok(CoreValue::F32(f32::from_bits(*bits))),
        wasmtime::Val::F64(bits) => Ok(CoreValue::F64(f64::from_bits(*bits))),
        other => Err(RuntimeError::msg(format!(
            "core function returned unsupported wasmtime::Val variant: {other:?} \
             (Phase 6.5 supports I32/I64/F32/F64 only — reference types + V128 land \
             with a workload asking)"
        ))),
    }
}

fn default_val_for(vt: wasmtime::ValType) -> wasmtime::Val {
    match vt {
        wasmtime::ValType::I32 => wasmtime::Val::I32(0),
        wasmtime::ValType::I64 => wasmtime::Val::I64(0),
        wasmtime::ValType::F32 => wasmtime::Val::F32(0),
        wasmtime::ValType::F64 => wasmtime::Val::F64(0),
        // For unsupported types, use i32 zero as a placeholder; the
        // actual result is discarded via wasmtime_val_to_core's
        // error path.
        _ => wasmtime::Val::I32(0),
    }
}

/// Phase 6.13 — wasmtime-backed concrete for
/// [`wasmos_runtime_api::MemoryView`]. Holds the (Copy) memory
/// handle plus a mutable borrow of the module instance's store;
/// the `'a` lifetime is tied to the `&mut ModuleInstance` borrow
/// that created the view.
struct WasmtimeMemoryView<'a> {
    memory: wasmtime::Memory,
    store: &'a mut Store<ModuleStoreState>,
}

impl<'a> MemoryViewImpl for WasmtimeMemoryView<'a> {
    fn bytes(&self) -> &[u8] {
        self.memory.data(&*self.store)
    }
    fn bytes_mut(&mut self) -> &mut [u8] {
        self.memory.data_mut(&mut *self.store)
    }
    fn size_pages(&self) -> u64 {
        self.memory.size(&*self.store)
    }
}

/// Monotonic per-process counter for
/// [`WasmtimeInstance::instance_id`]. Starts at 1 so
/// zero-initialised (uninitialised) ids can be distinguished as
/// bugs. Overflow at u64::MAX is a theoretical concern only —
/// creating 2^64 instances at 1 ns each would take 584 years.
pub(crate) fn next_instance_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    COUNTER.fetch_add(1, Ordering::Relaxed)
}
