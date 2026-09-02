//! ADR-0029 Phase 6.7 follow-up (2026-09-01) — `#[host_iface]` on
//! generic impl blocks.
//!
//! The MVP rejected `impl<T> Type<T> { ... }` shapes with a clear
//! error asking for a Phase 6.7 follow-up. This test confirms the
//! follow-up landed: a generic host struct with a bound on `T`
//! carries the generic through to the generated `impl HostCall for
//! Type<T> where T: Bound` block.
//!
//! Consumer motivator: sqlink Session 15a's `wasmos_tvm.rs` used a
//! fn-pointer extractor workaround (`extract: fn(...) ->
//! RuntimeResult<&mut TvmHost>`) because it couldn't write
//! `impl<T: AsMut<TvmHost>> TvmManagerHost<T> { ... }` under the
//! MVP restriction. This test exercises the natural generic shape.

use std::marker::PhantomData;
use std::sync::Arc;

use wasmos_runtime_api::{
    host_iface, HostCall, HostCallContext, HostCallCtxImpl, RuntimeResult, SyncHostCall, Value,
};

// ── Shape 1: sync mode, generic on the state type T ──────────────

/// State projection trait mirroring `AsMut<Inner>` — carries only
/// the shape the test needs (a `read_counter` accessor). Real
/// consumers use `AsMut<T>` or a domain-specific trait.
trait Countable {
    fn counter(&mut self) -> &mut u32;
}

/// The consumer's own state type A — impls Countable and lives in
/// the caller's ctx.consumer_state slot.
struct StateA {
    counter: u32,
}
impl Countable for StateA {
    fn counter(&mut self) -> &mut u32 {
        &mut self.counter
    }
}

/// Second state type B — proves the generic impl block below
/// dispatches correctly against multiple monomorphisations.
struct StateB {
    counter: u32,
}
impl Countable for StateB {
    fn counter(&mut self) -> &mut u32 {
        &mut self.counter
    }
}

/// Host struct generic over the consumer state type T.
///
/// PhantomData<fn() -> T> keeps the struct Send + Sync
/// unconditionally (no T value at runtime).
struct CounterHost<T> {
    _marker: PhantomData<fn() -> T>,
}

impl<T> CounterHost<T> {
    fn new() -> Self {
        Self { _marker: PhantomData }
    }
}

// The whole point: generic impl block accepted by the macro. The
// bound `T: Countable + Send + Sync + 'static` splices through to
// the generated `impl SyncHostCall for CounterHost<T> where ...`.
#[host_iface(sync)]
impl<T: Countable + Send + Sync + 'static> CounterHost<T> {
    fn bump(&self, ctx: &mut HostCallContext<'_>, delta: u32) -> RuntimeResult<u32> {
        let state = ctx
            .consumer_state::<T>()
            .ok_or_else(|| wasmos_runtime_api::RuntimeError::msg("no T in ctx"))?;
        let c = state.counter();
        *c = c.saturating_add(delta);
        Ok(*c)
    }
}

// ── Shape 2: async mode, generic + where-clause split ────────────

struct AsyncCounterHost<T>
where
    T: Countable + Send + Sync + 'static,
{
    _marker: PhantomData<fn() -> T>,
}

impl<T> AsyncCounterHost<T>
where
    T: Countable + Send + Sync + 'static,
{
    fn new() -> Self {
        Self { _marker: PhantomData }
    }
}

#[host_iface]
impl<T> AsyncCounterHost<T>
where
    T: Countable + Send + Sync + 'static,
{
    async fn bump(&self, ctx: &mut HostCallContext<'_>, delta: u32) -> RuntimeResult<u32> {
        let state = ctx
            .consumer_state::<T>()
            .ok_or_else(|| wasmos_runtime_api::RuntimeError::msg("no T in ctx"))?;
        let c = state.counter();
        *c = c.saturating_add(delta);
        Ok(*c)
    }
}

// ── Test ctx populating consumer_state with `&mut T` ─────────────

struct StateCtx<'a, T: 'static + Send> {
    state: &'a mut T,
}

impl<T: 'static + Send> HostCallCtxImpl for StateCtx<'_, T> {
    fn new_host_resource(
        &mut self,
        _iface: &str,
        _name: &str,
        _rep: u32,
    ) -> RuntimeResult<Value> {
        unreachable!()
    }
    fn resource_rep(&mut self, _v: &Value) -> RuntimeResult<u32> {
        unreachable!()
    }
    fn consumer_state(&mut self) -> Option<&mut (dyn std::any::Any + Send)> {
        Some(self.state as &mut (dyn std::any::Any + Send))
    }
}

#[test]
fn sync_generic_impl_dispatches_against_state_a() {
    let mut state = StateA { counter: 0 };
    let handler: CounterHost<StateA> = CounterHost::new();
    let mut inner_ctx = StateCtx { state: &mut state };
    let mut ctx = HostCallContext::new(&mut inner_ctx);
    let out = handler
        .call(&mut ctx, "bump", vec![Value::U32(5)])
        .expect("dispatch");
    assert_eq!(out, vec![Value::U32(5)]);
    let out = handler
        .call(&mut ctx, "bump", vec![Value::U32(3)])
        .expect("dispatch");
    assert_eq!(out, vec![Value::U32(8)]);
    assert_eq!(state.counter, 8);
}

#[test]
fn sync_generic_impl_dispatches_against_state_b() {
    // Same handler struct family, different monomorphisation. If
    // the generic-impl expansion failed to specialise on T, this
    // would dispatch through the same code as state_a — or fail
    // to compile because CounterHost<StateB> wouldn't have SyncHostCall.
    let mut state = StateB { counter: 100 };
    let handler: CounterHost<StateB> = CounterHost::new();
    let mut inner_ctx = StateCtx { state: &mut state };
    let mut ctx = HostCallContext::new(&mut inner_ctx);
    let out = handler
        .call(&mut ctx, "bump", vec![Value::U32(1)])
        .expect("dispatch");
    assert_eq!(out, vec![Value::U32(101)]);
    assert_eq!(state.counter, 101);
}

#[tokio::test]
async fn async_generic_impl_dispatches() {
    let mut state = StateA { counter: 0 };
    let handler: Arc<dyn HostCall> = Arc::new(AsyncCounterHost::<StateA>::new());
    let mut inner_ctx = StateCtx { state: &mut state };
    let mut ctx = HostCallContext::new(&mut inner_ctx);
    let out = handler
        .call(&mut ctx, "bump", vec![Value::U32(42)])
        .await
        .expect("dispatch");
    assert_eq!(out, vec![Value::U32(42)]);
    assert_eq!(state.counter, 42);
}

/// Non-generic impl blocks still compile — regression guard for
/// the empty-generics splice.
struct PlainHost;

#[host_iface(sync)]
impl PlainHost {
    fn identity(&self, _ctx: &mut HostCallContext<'_>, n: u32) -> RuntimeResult<u32> {
        Ok(n)
    }
}

#[test]
fn non_generic_impl_still_compiles_and_dispatches() {
    struct EmptyCtx;
    impl HostCallCtxImpl for EmptyCtx {
        fn new_host_resource(
            &mut self,
            _i: &str,
            _n: &str,
            _r: u32,
        ) -> RuntimeResult<Value> {
            unreachable!()
        }
        fn resource_rep(&mut self, _v: &Value) -> RuntimeResult<u32> {
            unreachable!()
        }
    }
    let handler = PlainHost;
    let mut inner = EmptyCtx;
    let mut ctx = HostCallContext::new(&mut inner);
    let out = handler
        .call(&mut ctx, "identity", vec![Value::U32(7)])
        .expect("dispatch");
    assert_eq!(out, vec![Value::U32(7)]);
}
