//! Shared `wasmos:data/result-set@1.0.0` handler that routes method
//! calls to the backend that minted each result-set rep.
//!
//! Slice B follow-on: closes the cross-backend routing caveat noted
//! in `wasmos-sqlite`'s Slice B doc. A guest that imports BOTH
//! `wasmos:sqlite` and `wasmos:duckdb` in the same instance had a
//! single `wasmos:data/result-set` handler — whichever service was
//! registered last silently overrode the other's registration.
//!
//! # The shape
//!
//! [`SharedResultSetRouter`] centralises rep allocation for the
//! `wasmos:data/result-set` resource. Each backend registers itself
//! as a [`ResultSetBackend`] and asks the router to allocate reps.
//! When the router receives a dispatch on
//! `[method]result-set.schema` or `[method]result-set.next-batch`,
//! it looks up the rep → backend map and delegates.
//!
//! # Single-backend consumers unchanged
//!
//! Backends still work standalone: their existing per-instance
//! result-set state map is untouched, they just allocate reps via
//! the router's counter and mirror the rep in the router's
//! backend-lookup map. When only one backend is registered, dispatch
//! goes through the same router with a single backend entry — the
//! extra indirection is a hash lookup per call, negligible in the
//! rusqlite/duckdb critical path.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use wasmos_runtime_api::{
    HostCall, HostCallContext, RuntimeError, RuntimeResult, Value, WitBridge,
};

use crate::{Batch, DatabaseError, ErrorCategory, Schema};

/// The interface + resource names this router registers under.
pub const INTERFACE_NAME: &str = "wasmos:data/result-set@1.0.0";
/// See [`INTERFACE_NAME`].
pub const RESOURCE_NAME: &str = "result-set";

/// A backend that owns some result-set state and can serve
/// `schema()` / `next_batch()` / drop notifications for the reps it
/// minted through a [`SharedResultSetRouter`].
///
/// Implemented by `wasmos_sqlite::host::SqliteHost` and
/// `wasmos_duckdb::host::DuckdbHost` — same shape on both.
pub trait ResultSetBackend: Send + Sync + 'static {
    /// Return this rep's schema. `None` when the rep is not owned by
    /// this backend (router falls through to the next backend).
    fn result_set_schema(&self, rep: u32) -> Option<Schema>;

    /// Pop the next batch. Returns `None` at end-of-stream; the
    /// backend is responsible for the design §13 idempotent-exhausted
    /// contract. Outer `None` means "rep not owned here" (router
    /// falls through).
    fn result_set_next_batch(
        &self,
        rep: u32,
    ) -> Option<Result<Option<Batch>, DatabaseError>>;

    /// Notify the backend that the guest dropped this rep. The
    /// backend releases its internal state; the router already
    /// removed its own mapping before calling this.
    fn result_set_drop(&self, rep: u32);
}

/// Shared router. Clone the handle (it's `Arc`-inside) to hand the
/// same router to multiple services.
#[derive(Clone)]
pub struct SharedResultSetRouter {
    inner: Arc<RouterState>,
}

struct RouterState {
    /// rep → the backend that owns it.
    reps: Mutex<HashMap<u32, Arc<dyn ResultSetBackend>>>,
    /// Fresh reps for newly-minted result-sets. 1-based; monotonic;
    /// process-wide across backends.
    next_rep: AtomicU32,
}

impl SharedResultSetRouter {
    /// Construct a fresh router.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RouterState {
                reps: Mutex::new(HashMap::new()),
                next_rep: AtomicU32::new(1),
            }),
        }
    }

    /// Allocate a fresh rep for `owner`. The router remembers the
    /// ownership so a later `[method]result-set.*` call routes to
    /// the correct backend.
    pub fn allocate_rep(&self, owner: Arc<dyn ResultSetBackend>) -> u32 {
        let rep = self.inner.next_rep.fetch_add(1, Ordering::Relaxed);
        let mut map = self
            .inner
            .reps
            .lock()
            .expect("SharedResultSetRouter Mutex poisoned");
        map.insert(rep, owner);
        rep
    }

    /// Explicit forget — called by a backend when it removes a rep
    /// as part of a connection-cascade drop (Slice B's
    /// `[drop]connection` cascades to children). The router removes
    /// its ownership entry; the backend does not need to also see
    /// a `[drop]result-set` from the runtime for that same rep.
    pub fn forget_rep(&self, rep: u32) {
        if let Ok(mut map) = self.inner.reps.lock() {
            map.remove(&rep);
        }
    }

    /// Diagnostic: number of live result-sets across all backends.
    pub fn len(&self) -> usize {
        self.inner
            .reps
            .lock()
            .map(|m| m.len())
            .unwrap_or_default()
    }

    /// Diagnostic: is the router currently empty?
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Deferred-plan Item 4 hook — a materialised iterator over
    /// every remaining batch of a result-set, in the order the
    /// backend produces them.
    ///
    /// Today this exists as a stepping stone: when
    /// `wasmos_runtime_api::HostCallContext::new_host_stream` lands
    /// (WASI 0.3 stream integration in ADR-0029), the router's
    /// `stream: func() -> stream<batch>` handler wraps THIS
    /// iterator in a `Value::Stream` handoff. Callers who need
    /// materialised results today can drain the iterator directly.
    ///
    /// Returns `None` when the router doesn't own `rep`.
    pub fn drain_batches(
        &self,
        rep: u32,
    ) -> Option<impl Iterator<Item = Result<Batch, DatabaseError>>> {
        let backend = self.inner.reps.lock().ok()?.get(&rep).cloned()?;
        Some(std::iter::from_fn(move || {
            match backend.result_set_next_batch(rep) {
                Some(Ok(Some(batch))) => Some(Ok(batch)),
                Some(Ok(None)) => None,
                Some(Err(e)) => Some(Err(e)),
                None => None,
            }
        }))
    }

    fn owner(&self, rep: u32) -> Option<Arc<dyn ResultSetBackend>> {
        self.inner.reps.lock().ok()?.get(&rep).cloned()
    }
}

impl Default for SharedResultSetRouter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl HostCall for SharedResultSetRouter {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let rs_arg = args.first().ok_or_else(|| {
            RuntimeError::msg(format!(
                "wasmos-data-router {method}: missing result-set resource arg"
            ))
        })?;
        let rep = ctx.resource_rep(rs_arg)?;
        let backend = self.owner(rep).ok_or_else(|| {
            RuntimeError::msg(format!(
                "wasmos-data-router {method}: no backend owns rep {rep}"
            ))
        })?;
        match method {
            "[method]result-set.schema" => match backend.result_set_schema(rep) {
                Some(schema) => Ok(vec![schema.to_value()]),
                None => Err(RuntimeError::msg(format!(
                    "wasmos-data-router: backend disowned rep {rep} between dispatch and lookup"
                ))),
            },
            "[method]result-set.next-batch" => match backend.result_set_next_batch(rep) {
                Some(Ok(Some(batch))) => Ok(vec![Value::Result(Ok(Some(Box::new(
                    Value::Option(Some(Box::new(batch.to_value()))),
                ))))]),
                Some(Ok(None)) => {
                    Ok(vec![Value::Result(Ok(Some(Box::new(Value::Option(None)))))])
                }
                Some(Err(e)) => Ok(vec![Value::Result(Err(Some(Box::new(e.to_value()))))]),
                None => {
                    let err = DatabaseError::new(
                        ErrorCategory::InvalidState,
                        format!("wasmos-data-router: backend disowned rep {rep}"),
                    );
                    Ok(vec![Value::Result(Err(Some(Box::new(err.to_value()))))])
                }
            },
            "[method]result-set.stream" => {
                // Deferred-plan Item 4 — WASI 0.3 stream<batch>.
                // Materialise every remaining batch into an
                // iterator, hand to the adapter via
                // `new_host_stream`. Adapters that don't support
                // the wasmos:host-stream capability surface an
                // error variant to the guest.
                let backend_for_producer = backend.clone();
                let producer: Box<dyn Iterator<Item = RuntimeResult<Value>> + Send + 'static> =
                    Box::new(std::iter::from_fn(move || {
                        match backend_for_producer.result_set_next_batch(rep) {
                            Some(Ok(Some(batch))) => Some(Ok(batch.to_value())),
                            Some(Ok(None)) => None,
                            Some(Err(e)) => Some(Err(RuntimeError::msg(e.to_string()))),
                            None => None,
                        }
                    }));
                match ctx.new_host_stream(INTERFACE_NAME, RESOURCE_NAME, producer) {
                    Ok(handle) => Ok(vec![Value::Result(Ok(Some(Box::new(handle))))]),
                    Err(RuntimeError::CapabilityUnavailable(_)) => {
                        let err = DatabaseError::new(
                            ErrorCategory::Unsupported,
                            "wasmos-data-router: result-set.stream requires the \
                             wasmos:host-stream capability, which this runtime \
                             adapter does not advertise",
                        );
                        Ok(vec![Value::Result(Err(Some(Box::new(err.to_value()))))])
                    }
                    Err(e) => Err(e),
                }
            }
            other => Err(RuntimeError::msg(format!(
                "wasmos-data-router: unknown method {other:?} on wasmos:data/result-set"
            ))),
        }
    }

    async fn on_resource_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<()> {
        if resource_name != RESOURCE_NAME {
            return Err(RuntimeError::msg(format!(
                "wasmos-data-router: unknown resource_name {resource_name:?} on drop"
            )));
        }
        let owner = {
            let mut map = self.inner.reps.lock().map_err(|_| {
                RuntimeError::msg("wasmos-data-router Mutex poisoned on drop")
            })?;
            map.remove(&rep)
        };
        if let Some(backend) = owner {
            backend.result_set_drop(rep);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Column, ColumnData, DataType, Value as DataValue};
    use std::sync::atomic::AtomicUsize;
    use std::collections::HashMap as StdHashMap;
    use wasmos_runtime_api::HostCallCtxImpl;

    /// A stub backend that owns some fixed result-set state.
    struct StubBackend {
        label: &'static str,
        // rep → (schema, batches, exhausted, dropped-count)
        reps: Mutex<StdHashMap<u32, StubEntry>>,
        drops: AtomicUsize,
    }

    struct StubEntry {
        schema: Schema,
        batches: std::collections::VecDeque<Batch>,
        exhausted: bool,
    }

    impl StubBackend {
        fn new(label: &'static str) -> Arc<Self> {
            Arc::new(Self {
                label,
                reps: Mutex::new(StdHashMap::new()),
                drops: AtomicUsize::new(0),
            })
        }

        fn install(self: &Arc<Self>, router: &SharedResultSetRouter, batches: Vec<Batch>) -> u32 {
            let rep = router.allocate_rep(self.clone() as Arc<dyn ResultSetBackend>);
            self.reps.lock().unwrap().insert(
                rep,
                StubEntry {
                    schema: Schema {
                        columns: vec![Column {
                            name: format!("{}_col", self.label),
                            data_type: DataType::S64,
                            nullable: true,
                        }],
                    },
                    batches: batches.into_iter().collect(),
                    exhausted: false,
                },
            );
            rep
        }
    }

    impl ResultSetBackend for StubBackend {
        fn result_set_schema(&self, rep: u32) -> Option<Schema> {
            self.reps.lock().ok()?.get(&rep).map(|e| e.schema.clone())
        }
        fn result_set_next_batch(
            &self,
            rep: u32,
        ) -> Option<Result<Option<Batch>, DatabaseError>> {
            let mut map = self.reps.lock().ok()?;
            let entry = map.get_mut(&rep)?;
            if entry.exhausted {
                return Some(Ok(None));
            }
            match entry.batches.pop_front() {
                Some(b) => Some(Ok(Some(b))),
                None => {
                    entry.exhausted = true;
                    Some(Ok(None))
                }
            }
        }
        fn result_set_drop(&self, rep: u32) {
            self.reps.lock().unwrap().remove(&rep);
            self.drops.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[derive(Default)]
    struct StubCtxState {
        reps: StdHashMap<(u64, u64), u32>,
        next_handle: u64,
    }
    struct StubCtx {
        state: Arc<Mutex<StubCtxState>>,
    }
    impl HostCallCtxImpl for StubCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _res: &str,
            rep: u32,
        ) -> RuntimeResult<Value> {
            let mut s = self.state.lock().unwrap();
            let handle_id = s.next_handle;
            s.next_handle += 1;
            s.reps.insert((0xF00D, handle_id), rep);
            Ok(Value::Resource {
                store_id: 0xF00D,
                handle_id,
            })
        }
        fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
            let Value::Resource {
                store_id,
                handle_id,
            } = value
            else {
                return Err(RuntimeError::msg("expected Value::Resource"));
            };
            let s = self.state.lock().unwrap();
            s.reps
                .get(&(*store_id, *handle_id))
                .copied()
                .ok_or_else(|| RuntimeError::msg("stub: no rep"))
        }
    }

    fn make_batch(vals: Vec<i64>) -> Batch {
        Batch {
            row_count: vals.len() as u64,
            columns: vec![ColumnData {
                values: vals.into_iter().map(|v| Some(DataValue::S64(v))).collect(),
            }],
        }
    }

    fn resource_value(state: &Arc<Mutex<StubCtxState>>, rep: u32) -> Value {
        let mut s = state.lock().unwrap();
        let handle_id = s.next_handle;
        s.next_handle += 1;
        s.reps.insert((0xF00D, handle_id), rep);
        Value::Resource {
            store_id: 0xF00D,
            handle_id,
        }
    }

    async fn call_router(
        router: &SharedResultSetRouter,
        state: &Arc<Mutex<StubCtxState>>,
        method: &str,
        rep: u32,
    ) -> Value {
        let mut stub = StubCtx {
            state: Arc::clone(state),
        };
        let mut ctx = HostCallContext::new(&mut stub);
        let handle = resource_value(state, rep);
        let mut out = router.call(&mut ctx, method, vec![handle]).await.unwrap();
        assert_eq!(out.len(), 1);
        out.remove(0)
    }

    #[tokio::test]
    async fn router_dispatches_by_rep_across_two_backends() {
        let router = SharedResultSetRouter::new();
        let a = StubBackend::new("A");
        let b = StubBackend::new("B");
        let rep_a = a.install(&router, vec![make_batch(vec![1, 2, 3])]);
        let rep_b = b.install(&router, vec![make_batch(vec![10, 20])]);
        assert_eq!(router.len(), 2);

        let state = Arc::new(Mutex::new(StubCtxState::default()));

        // Schema dispatch — routes to correct backend by rep.
        let sch_a = call_router(&router, &state, "[method]result-set.schema", rep_a).await;
        let sch_a = Schema::from_value(sch_a).unwrap();
        assert_eq!(sch_a.columns[0].name, "A_col");

        let sch_b = call_router(&router, &state, "[method]result-set.schema", rep_b).await;
        let sch_b = Schema::from_value(sch_b).unwrap();
        assert_eq!(sch_b.columns[0].name, "B_col");

        // next-batch dispatch — pops from A, then A returns end, B still has one.
        let first_a =
            call_router(&router, &state, "[method]result-set.next-batch", rep_a).await;
        match first_a {
            Value::Result(Ok(Some(inner))) => match *inner {
                Value::Option(Some(bv)) => {
                    let batch = Batch::from_value(*bv).unwrap();
                    assert_eq!(batch.row_count, 3);
                }
                other => panic!("some(batch) expected, got {other:?}"),
            },
            other => panic!("ok(some(batch)) expected, got {other:?}"),
        }
        let end_a =
            call_router(&router, &state, "[method]result-set.next-batch", rep_a).await;
        assert!(matches!(
            end_a,
            Value::Result(Ok(Some(inner))) if matches!(&*inner, Value::Option(None))
        ));

        let first_b =
            call_router(&router, &state, "[method]result-set.next-batch", rep_b).await;
        match first_b {
            Value::Result(Ok(Some(inner))) => match *inner {
                Value::Option(Some(bv)) => {
                    let batch = Batch::from_value(*bv).unwrap();
                    assert_eq!(batch.row_count, 2);
                }
                other => panic!("some(batch) expected, got {other:?}"),
            },
            other => panic!("ok(some(batch)) expected, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn router_drop_notifies_owning_backend() {
        let router = SharedResultSetRouter::new();
        let a = StubBackend::new("A");
        let rep = a.install(&router, vec![make_batch(vec![1])]);

        let mut stub = StubCtx {
            state: Arc::new(Mutex::new(StubCtxState::default())),
        };
        let mut ctx = HostCallContext::new(&mut stub);
        router
            .on_resource_drop(&mut ctx, RESOURCE_NAME, rep)
            .await
            .unwrap();

        assert_eq!(a.drops.load(Ordering::Relaxed), 1);
        assert_eq!(router.len(), 0);
    }

    #[test]
    fn forget_rep_removes_router_mapping_without_notifying_backend() {
        let router = SharedResultSetRouter::new();
        let a = StubBackend::new("A");
        let rep = a.install(&router, vec![]);
        assert_eq!(router.len(), 1);
        router.forget_rep(rep);
        assert_eq!(router.len(), 0);
        // The backend's drop() callback was NOT invoked — cascade
        // drops are the backend's job to handle.
        assert_eq!(a.drops.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn drain_batches_yields_every_batch_until_end() {
        // Deferred-plan Item 4 preflight — the router's
        // batch-iterator helper drains the backend cleanly. When
        // Value::Stream primitive lands, this iterator gets wrapped
        // for the wire.
        let router = SharedResultSetRouter::new();
        let a = StubBackend::new("A");
        let rep = a.install(
            &router,
            vec![
                make_batch(vec![1, 2, 3]),
                make_batch(vec![4, 5]),
                make_batch(vec![6]),
            ],
        );
        let all: Vec<Batch> = router
            .drain_batches(rep)
            .expect("router owns rep")
            .map(|r| r.expect("no error"))
            .collect();
        assert_eq!(all.len(), 3);
        assert_eq!(all.iter().map(|b| b.row_count).sum::<u64>(), 6);
        // Draining exhausts the backend — a fresh next-batch call
        // returns None.
        assert!(matches!(a.result_set_next_batch(rep), Some(Ok(None))));
    }

    // Deferred-plan Item 4 test scaffolding — a ctx that
    // overrides `new_host_stream` to materialise into a
    // synthetic Value::Stream handle. Adapters that DO support
    // WASI 0.3 streams override the trait method with a real
    // wasmtime StreamAny bridge; this test proves the seam.
    struct StreamCapableCtx {
        state: Arc<Mutex<StubCtxState>>,
        // Track how many stream handles we've minted (bookkeeping
        // only — the assertion is that the dispatch reaches our
        // override at all).
        streams_minted: Arc<AtomicUsize>,
        // Latest producer's drained values, for the assertion.
        drained: Arc<Mutex<Vec<RuntimeResult<Value>>>>,
    }

    impl HostCallCtxImpl for StreamCapableCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _res: &str,
            rep: u32,
        ) -> RuntimeResult<Value> {
            let mut s = self.state.lock().unwrap();
            let handle_id = s.next_handle;
            s.next_handle += 1;
            s.reps.insert((0xF00D, handle_id), rep);
            Ok(Value::Resource {
                store_id: 0xF00D,
                handle_id,
            })
        }
        fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
            let Value::Resource {
                store_id,
                handle_id,
            } = value
            else {
                return Err(RuntimeError::msg("expected Value::Resource"));
            };
            self.state
                .lock()
                .unwrap()
                .reps
                .get(&(*store_id, *handle_id))
                .copied()
                .ok_or_else(|| RuntimeError::msg("no rep"))
        }
        fn new_host_stream(
            &mut self,
            _iface: &str,
            _res: &str,
            producer: Box<dyn Iterator<Item = RuntimeResult<Value>> + Send + 'static>,
        ) -> RuntimeResult<Value> {
            // Drain the producer eagerly (like a Vec-materialising
            // adapter would do internally). Store the drained
            // values so the test can assert on them.
            let drained: Vec<RuntimeResult<Value>> = producer.collect();
            *self.drained.lock().unwrap() = drained;
            let handle_id = self.streams_minted.fetch_add(1, Ordering::Relaxed) as u64;
            Ok(Value::Stream {
                store_id: 0xF00D,
                handle_id,
            })
        }
    }

    #[tokio::test]
    async fn stream_method_returns_unsupported_when_capability_absent() {
        let router = SharedResultSetRouter::new();
        let a = StubBackend::new("A");
        let rep = a.install(&router, vec![make_batch(vec![1, 2, 3])]);
        let state = Arc::new(Mutex::new(StubCtxState::default()));
        // Default StubCtx doesn't override new_host_stream — falls
        // back to the trait default (CapabilityUnavailable). The
        // router converts that into a `sql-error::unsupported`
        // variant on the guest-visible result.
        let mut stub = StubCtx {
            state: Arc::clone(&state),
        };
        let mut ctx = HostCallContext::new(&mut stub);
        let handle = resource_value(&state, rep);
        let out = router
            .call(&mut ctx, "[method]result-set.stream", vec![handle])
            .await
            .unwrap();
        match &out[0] {
            Value::Result(Err(Some(payload))) => {
                let err = DatabaseError::from_value((**payload).clone()).unwrap();
                assert_eq!(err.category, ErrorCategory::Unsupported);
                assert!(err.message.contains("wasmos:host-stream"));
            }
            other => panic!("expected result::err(database-error), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn stream_method_reaches_override_when_capability_present() {
        let router = SharedResultSetRouter::new();
        let a = StubBackend::new("A");
        let rep = a.install(
            &router,
            vec![make_batch(vec![1, 2]), make_batch(vec![3, 4, 5])],
        );
        let state = Arc::new(Mutex::new(StubCtxState::default()));
        let streams_minted = Arc::new(AtomicUsize::new(0));
        let drained = Arc::new(Mutex::new(Vec::new()));
        let mut cap_ctx = StreamCapableCtx {
            state: Arc::clone(&state),
            streams_minted: Arc::clone(&streams_minted),
            drained: Arc::clone(&drained),
        };
        let mut ctx = HostCallContext::new(&mut cap_ctx);
        // Register the rep with the fresh ctx (need to do this
        // manually because we didn't go through new_host_resource
        // for it).
        let handle_id: u64 = {
            let mut s = state.lock().unwrap();
            let hid = s.next_handle;
            s.next_handle += 1;
            s.reps.insert((0xF00D, hid), rep);
            hid
        };
        let handle = Value::Resource {
            store_id: 0xF00D,
            handle_id,
        };
        let out = router
            .call(&mut ctx, "[method]result-set.stream", vec![handle])
            .await
            .unwrap();
        // Adapter returned a Value::Stream; router wraps in
        // Result::Ok.
        match &out[0] {
            Value::Result(Ok(Some(inner))) => {
                assert!(matches!(**inner, Value::Stream { .. }));
            }
            other => panic!("expected result::ok(stream), got {other:?}"),
        }
        // Producer was drained during new_host_stream — the
        // adapter observed two Batch values.
        let drained = drained.lock().unwrap();
        assert_eq!(drained.len(), 2);
        assert!(drained.iter().all(|item| item.is_ok()));
        assert_eq!(streams_minted.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn unknown_rep_dispatch_surfaces_clean_error() {
        let router = SharedResultSetRouter::new();
        let state = Arc::new(Mutex::new(StubCtxState::default()));
        let mut stub = StubCtx {
            state: Arc::clone(&state),
        };
        let mut ctx = HostCallContext::new(&mut stub);
        // Fabricate a resource value for a rep the router never
        // allocated.
        let bogus = resource_value(&state, 999);
        let err = router
            .call(&mut ctx, "[method]result-set.schema", vec![bogus])
            .await
            .expect_err("should reject unknown rep");
        assert!(err.to_string().contains("no backend owns rep 999"));
    }
}
