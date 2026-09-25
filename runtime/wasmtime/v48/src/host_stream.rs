//! Category-2 follow-on for the database-API deferred-items pass
//! — investigation of the wasmtime v48 side of Item 4 (WASI 0.3
//! `stream<batch>`).
//!
//! # Finding
//!
//! Production `HostCallCtxImpl::new_host_stream` requires
//! constructing a `wasmtime::component::StreamAny` on the host
//! side. In wasmtime 48, that goes through
//! [`wasmtime::component::StreamAny::try_from_stream_reader<T>`]
//! which requires `T: ComponentType + 'static` — a **compile-time
//! type** wasmtime knows how to lift/lower.
//!
//! For `wasmos:data/result-set.stream: func() -> stream<batch>`,
//! `T` is the WIT `batch` record shape. To satisfy the compile-
//! time bound, this crate would need a Rust type like:
//!
//! ```rust,ignore
//! #[derive(ComponentType, Lift, Lower)]
//! #[component(record)]
//! struct Batch {
//!     columns: Vec<ColumnData>,
//!     row_count: u64,
//! }
//!
//! #[derive(ComponentType, Lift, Lower)]
//! #[component(record)]
//! struct ColumnData {
//!     values: Vec<Option<Value>>,
//! }
//!
//! #[derive(ComponentType, Lift, Lower)]
//! #[component(variant)]
//! enum Value {
//!     #[component(name = "null")]
//!     Null,
//!     #[component(name = "boolean")]
//!     Boolean(bool),
//!     #[component(name = "s8")]
//!     S8(i8),
//!     // ... 16 more arms
//! }
//! ```
//!
//! The types would come either from a `wasmtime::component::bindgen!`
//! macro invocation over `wit/deps/wasmos-data/data.wit`, or from
//! a hand-derived module. Once available, the override becomes:
//!
//! ```rust,ignore
//! impl HostCallCtxImpl for AdapterHostCallCtx<'_> {
//!     fn new_host_stream(
//!         &mut self,
//!         _iface: &str,
//!         _resource_name: &str,
//!         producer: Box<dyn Iterator<Item = RuntimeResult<Value>> + Send + 'static>,
//!     ) -> RuntimeResult<Value> {
//!         let store = /* the store handle */;
//!         let typed_producer = producer.map(|v| -> Result<Batch, _> {
//!             wasmos_data::Batch::from_value(v?).map(convert_to_wasmtime_batch)
//!         });
//!         let reader = StreamReader::new(store, typed_producer)?;
//!         let stream_any = StreamAny::try_from_stream_reader(store, reader)?;
//!         let handle = self.state.register_stream(Val::Stream(stream_any));
//!         Ok(Value::Stream {
//!             store_id: handle.0,
//!             handle_id: handle.1,
//!         })
//!     }
//! }
//! ```
//!
//! # Why this isn't landing here
//!
//! Adding wit-bindgen-generated `Batch`/`ColumnData`/`Value` to
//! this crate ties `wasmos-runtime-wasmtime-v48` — currently a
//! wasmos:data-shape-agnostic adapter — to the wasmos:data WIT.
//! That's a real architectural coupling that belongs in a
//! dedicated `wasmos-runtime-wasmtime-v48-data-stream` bridge
//! crate or (better) as a generic mechanism for host-side stream
//! producers in `wasmos-runtime-api` (a producer trait bounded by
//! `T: WitBridge + ComponentType + Lift + Lower` — but the two
//! trait systems don't intersect today).
//!
//! # Fallback until then
//!
//! The trait-default `Err(CapabilityUnavailable(WASMOS_HOST_STREAM))`
//! is what this adapter surfaces today. The
//! `wasmos:data/result-set` router (see
//! `crates/wasmos-data/src/result_set_router.rs`) translates that
//! into a guest-visible `database-error::unsupported` variant.
//!
//! # ADR-0029 hook
//!
//! When someone opens the bridge-crate arc, this file is the entry
//! point. It's zero-code today so nothing depends on its being
//! present — the goal is to give the next author a documented
//! starting point rather than a placeholder impl that silently
//! misleads about behaviour.

// Intentionally empty — the crate module exists as a signpost for
// the follow-on work described above.
