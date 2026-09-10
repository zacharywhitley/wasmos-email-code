//! ADR-0029 Phase 6.2.h.1 — sync bridge from `SyncHostCall` handlers into
//! a consumer's own `wasmtime::component::Linker<S>` on a sync engine.
//!
//! ## Why a separate module
//!
//! The main [`crate::host_imports::wire_host_imports`] entry point is
//! bound to two things a downstream consumer doesn't share:
//!   1. The adapter's own [`crate::host_state::AdapterHostState`] as the
//!      store data type.
//!   2. `func_new_async` (because
//!      [`wasmos_runtime_api::Runtime::instantiate`] is async, so the
//!      adapter's engine is configured with `async_support(true)`).
//!
//! Consumers like ducklink whose wasmtime engine is SYNC
//! (`Config::new()` with no `async_support`) and whose store data type is
//! their OWN (`ExtensionStoreState`, not `AdapterHostState`) can't reach
//! through the async adapter path — the linker they hold is
//! `Linker<ExtensionStoreState>` and it expects sync `func_new`
//! registrations, and it can't stuff an AdapterHostState-typed store into
//! its instantiate flow.
//!
//! This module gives those consumers a purpose-built sync bridge:
//! `install_stateless_host_call` takes their linker + a wasmos
//! [`wasmos_runtime_api::SyncHostCall`] handler + the component (needed
//! to enumerate method signatures) and registers each method via
//! `func_new` — dispatching to the handler synchronously.
//!
//! ## Session 1 scope: no resources
//!
//! Only interfaces WITHOUT `Resource<T>` in any method signature are
//! supported. Resource marshalling requires the store data type to hold
//! its own resource machinery (a `ResourceTable<T>` map plus a way to
//! canonicalise between the store's typed handles and wasmos's opaque
//! `Value::Resource { store_id, handle_id }` shape). That's a
//! per-consumer integration point that would double the surface here.
//!
//! An interface with a resource in its export type surface produces an
//! explicit error at `install_stateless_host_call` time, directing the
//! caller to the resource-aware bridge (Phase 6.2.h.N follow-up) or a
//! per-interface hand-wired migration.
//!
//! ## Not a value-marshalling replacement
//!
//! The lift/lower here is a stripped-down subset of
//! [`crate::value::value_to_wasmtime`] /
//! [`crate::value::wasmtime_to_value`] — enough for the primitive +
//! record + variant + list + option + result + flags + tuple shapes an
//! extension SPI without resources actually uses. Resource / Stream /
//! Future / ErrorContext variants return `Err` at lift or lower time
//! rather than panic, so a misconfigured install surfaces cleanly as an
//! instantiate-time error.

use std::sync::Arc;

use wasmos_runtime_api::{
    HostCallContext, HostCallCtxImpl, RuntimeError, RuntimeResult, SyncHostCall, Value,
};
use wasmtime::component::{Component, Linker, Val, types::ComponentItem};

use crate::error::instantiation;

/// Wire a wasmos [`SyncHostCall`] handler into a consumer's own
/// `wasmtime::component::Linker<S>`, for an interface with NO
/// `Resource<T>` in any method signature.
///
/// ## Behaviour
///
/// - If `component` doesn't import `iface_name`, this is a **no-op** —
///   the consumer may register handlers for a family of interfaces some
///   subset of which any given component imports.
/// - If `iface_name` IS imported but declares a resource type, this is
///   an **error** — the stateless bridge can't marshal resources.
///   Migrate this interface separately or wait for the resource-aware
///   bridge (Phase 6.2.h.N).
/// - Each method import on `iface_name` gets a `func_new` registration
///   dispatching to `handler.call(ctx, method, args)`. The `ctx` is a
///   [`StatelessNoResourceCtx`] that errors on any resource-allocation
///   attempt, so a handler that tries to mint a `Value::Resource` fails
///   loudly (correct — this is the stateless bridge).
///
/// ## Comparison with the wit-bindgen path
///
/// This is the drop-in replacement for
/// `<interface>::add_to_linker::<S, S>(linker, |s| s)?` in a consumer's
/// linker setup, for stateless interfaces. Once every interface is
/// wired this way, the wit-bindgen `add_to_linker` calls (and the
/// generated code they depend on) can retire from the consumer's build.
pub fn install_stateless_host_call<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    iface_name: &str,
    handler: Arc<dyn SyncHostCall>,
) -> RuntimeResult<()> {
    // Locate the interface on the component's imports. Absent → no-op.
    let iface = match find_imported_interface(engine, component, iface_name) {
        Some(inst) => inst,
        None => return Ok(()),
    };

    let mut linker_iface = linker.instance(iface_name).map_err(instantiation)?;

    for (method, method_extern) in iface.exports(engine) {
        if matches!(method_extern.ty, ComponentItem::Resource(_)) {
            return Err(RuntimeError::msg(format!(
                "install_stateless_host_call: interface {iface_name:?} declares a resource \
                 type {method:?} — the stateless bridge cannot marshal resources. Migrate \
                 this interface via the resource-aware bridge (Phase 6.2.h.N) or keep it \
                 on the wit-bindgen `add_to_linker` path for now."
            )));
        }
        // Non-function items on an interface (nested instances, type
        // aliases) — the guest doesn't invoke them via a func_new
        // dispatch, so skip cleanly.
        if !matches!(method_extern.ty, ComponentItem::ComponentFunc(_)) {
            continue;
        }

        let handler = Arc::clone(&handler);
        let method_name = method.to_string();
        let iface_name_owned = iface_name.to_string();

        linker_iface
            .func_new(
                &method_name.clone(),
                move |_store, _ty, wt_args: &[Val], wt_results: &mut [Val]| {
                    let args: Vec<Value> = wt_args
                        .iter()
                        .map(lift_val_no_resource)
                        .collect::<Result<_, _>>()
                        .map_err(|e| {
                            wasmtime::Error::msg(format!(
                                "host arg marshalling failed for {}.{}: {e}",
                                iface_name_owned, method_name
                            ))
                        })?;

                    let mut stub = StatelessNoResourceCtx;
                    let mut ctx = HostCallContext::new(&mut stub);
                    let out = handler.call(&mut ctx, &method_name, args).map_err(|e| {
                        wasmtime::Error::msg(format!(
                            "host handler for {}.{} failed: {e}",
                            iface_name_owned, method_name
                        ))
                    })?;

                    if out.len() != wt_results.len() {
                        return Err(wasmtime::Error::msg(format!(
                            "host handler for {}.{} returned {} values, component \
                             expects {}",
                            iface_name_owned,
                            method_name,
                            out.len(),
                            wt_results.len()
                        )));
                    }
                    for (i, v) in out.into_iter().enumerate() {
                        wt_results[i] = lower_value_no_resource(&v).map_err(|e| {
                            wasmtime::Error::msg(format!(
                                "host return marshalling failed for {}.{}: {e}",
                                iface_name_owned, method_name
                            ))
                        })?;
                    }
                    Ok(())
                },
            )
            .map_err(instantiation)?;
    }

    Ok(())
}

/// Find `iface_name` among `component`'s imports. Returns the imported
/// `ComponentInstance` type if the guest imports the interface as an
/// instance; `None` for anything else (missing, bare function, resource
/// type at the top level, nested component).
fn find_imported_interface<'a>(
    engine: &wasmtime::Engine,
    component: &'a Component,
    iface_name: &str,
) -> Option<wasmtime::component::types::ComponentInstance> {
    for (name, extern_item) in component.component_type().imports(engine) {
        if name != iface_name {
            continue;
        }
        if let ComponentItem::ComponentInstance(inst) = extern_item.ty {
            return Some(inst);
        }
        return None;
    }
    None
}

/// Ctx implementation that treats every resource-related call as an
/// error. Fed into every dispatch on the stateless bridge — a handler
/// that tries to mint a `Value::Resource` (or accepts one as input)
/// fails loudly at that call site with a message pointing at the
/// stateless-bridge constraint.
struct StatelessNoResourceCtx;

impl HostCallCtxImpl for StatelessNoResourceCtx {
    fn new_host_resource(
        &mut self,
        interface: &str,
        resource_name: &str,
        _rep: u32,
    ) -> RuntimeResult<Value> {
        Err(RuntimeError::msg(format!(
            "install_stateless_host_call: handler for {interface:?} attempted to allocate \
             a host resource ({resource_name:?}) — the stateless bridge doesn't support \
             resources. Migrate this interface via the resource-aware bridge \
             (Phase 6.2.h.N)."
        )))
    }

    fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
        Err(RuntimeError::msg(
            "install_stateless_host_call: handler received a resource-shaped arg — \
             the stateless bridge doesn't support resources. Migrate this interface \
             via the resource-aware bridge (Phase 6.2.h.N).",
        ))
    }
}

// ─── Lift: wasmtime Val → wasmos Value (no resources) ─────────────

pub(crate) fn lift_val_no_resource(v: &Val) -> RuntimeResult<Value> {
    Ok(match v {
        Val::Bool(b) => Value::Bool(*b),
        Val::S8(n) => Value::S8(*n),
        Val::S16(n) => Value::S16(*n),
        Val::S32(n) => Value::S32(*n),
        Val::S64(n) => Value::S64(*n),
        Val::U8(n) => Value::U8(*n),
        Val::U16(n) => Value::U16(*n),
        Val::U32(n) => Value::U32(*n),
        Val::U64(n) => Value::U64(*n),
        Val::Float32(f) => Value::F32(*f),
        Val::Float64(f) => Value::F64(*f),
        Val::Char(c) => Value::Char(*c),
        Val::String(s) => Value::String(s.clone()),
        Val::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(lift_val_no_resource(it)?);
            }
            Value::List(out)
        }
        Val::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), lift_val_no_resource(val)?));
            }
            Value::Record(out)
        }
        Val::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(lift_val_no_resource(it)?);
            }
            Value::Tuple(out)
        }
        Val::Variant(disc, payload) => Value::Variant {
            discriminant: disc.clone(),
            payload: match payload.as_ref() {
                Some(p) => Some(Box::new(lift_val_no_resource(p)?)),
                None => None,
            },
        },
        Val::Enum(disc) => Value::Enum(disc.clone()),
        Val::Option(inner) => Value::Option(match inner.as_ref() {
            Some(v) => Some(Box::new(lift_val_no_resource(v)?)),
            None => None,
        }),
        Val::Result(inner) => Value::Result(match inner {
            Ok(Some(v)) => Ok(Some(Box::new(lift_val_no_resource(v)?))),
            Ok(None) => Ok(None),
            Err(Some(v)) => Err(Some(Box::new(lift_val_no_resource(v)?))),
            Err(None) => Err(None),
        }),
        Val::Flags(names) => Value::Flags(names.clone()),
        Val::Resource(_) => {
            return Err(RuntimeError::msg(
                "stateless bridge received a Val::Resource — this interface declares a \
                 resource type and belongs on the resource-aware bridge (Phase 6.2.h.N).",
            ));
        }
        other => {
            return Err(RuntimeError::msg(format!(
                "stateless bridge cannot lift wasmtime Val variant {other:?} — extend the \
                 lift set or route this interface through the full adapter."
            )));
        }
    })
}

// ─── Lower: wasmos Value → wasmtime Val (no resources) ────────────

pub(crate) fn lower_value_no_resource(v: &Value) -> RuntimeResult<Val> {
    Ok(match v {
        Value::Unit => Val::Tuple(Vec::new()),
        Value::Bool(b) => Val::Bool(*b),
        Value::S8(n) => Val::S8(*n),
        Value::S16(n) => Val::S16(*n),
        Value::S32(n) => Val::S32(*n),
        Value::S64(n) => Val::S64(*n),
        Value::U8(n) => Val::U8(*n),
        Value::U16(n) => Val::U16(*n),
        Value::U32(n) => Val::U32(*n),
        Value::U64(n) => Val::U64(*n),
        Value::F32(f) => Val::Float32(*f),
        Value::F64(f) => Val::Float64(*f),
        Value::Char(c) => Val::Char(*c),
        Value::String(s) => Val::String(s.clone()),
        Value::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(lower_value_no_resource(it)?);
            }
            Val::List(out)
        }
        Value::Bytes(bytes) => {
            // Bytes lifts back to a list-of-u8 wire representation on
            // the wasmtime side; the interface author's WIT would have
            // said `list<u8>` and wit-bindgen's own generator does the
            // same. Preserves round-trip parity with the async adapter.
            let mut out = Vec::with_capacity(bytes.len());
            for b in bytes.iter() {
                out.push(Val::U8(*b));
            }
            Val::List(out)
        }
        Value::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), lower_value_no_resource(val)?));
            }
            Val::Record(out)
        }
        Value::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(lower_value_no_resource(it)?);
            }
            Val::Tuple(out)
        }
        Value::Variant {
            discriminant,
            payload,
        } => Val::Variant(
            discriminant.clone(),
            match payload {
                Some(p) => Some(Box::new(lower_value_no_resource(p)?)),
                None => None,
            },
        ),
        Value::Enum(disc) => Val::Enum(disc.clone()),
        Value::Option(inner) => Val::Option(match inner {
            Some(v) => Some(Box::new(lower_value_no_resource(v)?)),
            None => None,
        }),
        Value::Result(inner) => Val::Result(match inner {
            Ok(Some(v)) => Ok(Some(Box::new(lower_value_no_resource(v)?))),
            Ok(None) => Ok(None),
            Err(Some(v)) => Err(Some(Box::new(lower_value_no_resource(v)?))),
            Err(None) => Err(None),
        }),
        Value::Flags(names) => Val::Flags(names.clone()),
        Value::Resource { .. } => {
            return Err(RuntimeError::msg(
                "stateless bridge cannot lower a Value::Resource — this interface declares \
                 a resource type and belongs on the resource-aware bridge (Phase 6.2.h.N).",
            ));
        }
        other => {
            return Err(RuntimeError::msg(format!(
                "stateless bridge cannot lower Value variant {other:?} — extend the lower \
                 set or route this interface through the full adapter."
            )));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // A minimal HostCallCtxImpl for feeding the stub through unit tests
    // — mirrors what the sync bridge feeds at dispatch time.
    struct TestNoResourceCtx;
    impl HostCallCtxImpl for TestNoResourceCtx {
        fn new_host_resource(&mut self, _i: &str, _r: &str, _rep: u32) -> RuntimeResult<Value> {
            Err(RuntimeError::msg("test: no resources"))
        }
        fn resource_rep(&mut self, _: &Value) -> RuntimeResult<u32> {
            Err(RuntimeError::msg("test: no resources"))
        }
    }

    #[test]
    fn lift_primitives_round_trip() {
        assert_eq!(
            lift_val_no_resource(&Val::Bool(true)).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(lift_val_no_resource(&Val::U32(42)).unwrap(), Value::U32(42));
        assert_eq!(
            lift_val_no_resource(&Val::String("x".into())).unwrap(),
            Value::String("x".into())
        );
    }

    #[test]
    fn lift_flags_carries_active_names() {
        let v = lift_val_no_resource(&Val::Flags(vec!["opened".into(), "closed".into()])).unwrap();
        match v {
            Value::Flags(names) => {
                assert_eq!(names, vec!["opened".to_string(), "closed".to_string()]);
            }
            other => panic!("expected Flags, got {other:?}"),
        }
    }

    #[test]
    fn lower_result_ok_and_err_shapes() {
        let ok =
            lower_value_no_resource(&Value::Result(Ok(Some(Box::new(Value::U32(7)))))).unwrap();
        assert!(matches!(ok, Val::Result(Ok(Some(_)))));
        let err = lower_value_no_resource(&Value::Result(Err(Some(Box::new(Value::String(
            "oops".into(),
        ))))))
        .unwrap();
        assert!(matches!(err, Val::Result(Err(Some(_)))));
    }

    #[test]
    fn lift_variant_with_payload() {
        let v = lift_val_no_resource(&Val::Variant(
            "invalidargument".into(),
            Some(Box::new(Val::String("bad".into()))),
        ))
        .unwrap();
        match v {
            Value::Variant {
                discriminant,
                payload,
            } => {
                assert_eq!(discriminant, "invalidargument");
                assert!(matches!(payload, Some(_)));
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn resource_lift_errors_cleanly() {
        // Val::Resource lift with a ResourceAny is not easily constructible
        // in a test without a Store — but the lift branch matches on the
        // enum variant, so any Val::Resource errors regardless of payload.
        // Cover via the lower path instead which needs no adapter state.
        let e = lower_value_no_resource(&Value::Resource {
            store_id: 1,
            handle_id: 2,
        })
        .unwrap_err();
        let msg = e.to_string();
        assert!(msg.contains("stateless bridge"), "err: {msg}");
        assert!(msg.contains("resource-aware bridge"), "err: {msg}");
    }

    #[test]
    fn stub_ctx_errors_on_resource_ops() {
        let mut c = StatelessNoResourceCtx;
        let mut ctx = HostCallContext::new(&mut c);
        let e = ctx.new_host_resource("i", "r", 0).unwrap_err();
        assert!(e.to_string().contains("stateless bridge"));
        let e = ctx
            .resource_rep(&Value::Resource {
                store_id: 0,
                handle_id: 0,
            })
            .unwrap_err();
        assert!(e.to_string().contains("stateless bridge"));
    }

    // Silence an unused-import warning when the resource ctx isn't wired
    // into a test above — the type is exercised through the stub above.
    #[allow(dead_code)]
    fn _touch(_: TestNoResourceCtx) {}
}
