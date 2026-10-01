//! Tier-1 landing — v48 adapter implementation of
//! [`HostCallCtxImpl::new_host_stream`].
//!
//! Uses [`wasmos_data_wasmtime::WireBatch`] as the compile-time
//! `T: ComponentType` that satisfies wasmtime's
//! `StreamReader<T>::new` / `StreamAny::try_from_stream_reader<T>`
//! signature. The abstract `wasmos_runtime_api::Value` items from
//! the caller's producer materialise into `Vec<WireBatch>` and get
//! handed to wasmtime via its blanket
//! `impl<T, D> StreamProducer<D> for Vec<T>`.
//!
//! # Materialisation vs. laziness
//!
//! v1 of this bridge eagerly drains the producer and hands a
//! `Vec<WireBatch>` to wasmtime. Lazy streaming (the producer's
//! `next()` runs during guest reads instead of upfront) would
//! require a custom `impl StreamProducer<AdapterHostState, Item =
//! WireBatch>` around a `Mutex<Box<dyn Iterator<...>>>`. The eager
//! shape is correctness-first and matches the current
//! `SharedResultSetRouter` behaviour where batches materialise
//! from the backend anyway. If a real streaming consumer needs
//! true laziness (bounded host memory across a large stream), open
//! the follow-on and swap in a custom producer.
//!
//! # When this override is active
//!
//! Only when `RuntimeConfig::allow_host_callback_reentry` is
//! `false` (the default), which enables `concurrency_support` in
//! wasmtime — a wasmtime precondition for `StreamReader::new`.
//! Under `allow_host_callback_reentry = true`, we hit wasmtime's
//! `concurrent_disabled` shim and `StreamReader::new` returns an
//! error; the override surfaces that error via the router as
//! `Unsupported`.

use wasmos_data::Batch as AbstractBatch;
use wasmos_data_wasmtime::WireBatch;
use wasmos_runtime_api::{RuntimeError, RuntimeResult, Value as AbstractValue, WitBridge};
use wasmtime::AsContextMut;
use wasmtime::component::{StreamAny, StreamReader, Val};

use crate::host_state::AdapterHostState;

/// Bridge the abstract producer to a wasmtime `Val::Stream` and
/// register it in `state`'s stream table, returning the
/// `(store_id, handle_id)` pair the caller wraps into a
/// `Value::Stream`.
///
/// Called from `HostCallCtxAdapter::new_host_stream` — see
/// `crate::host_imports`.
pub(crate) fn build_stream(
    store: &mut wasmtime::StoreContextMut<'_, AdapterHostState>,
    producer: Box<dyn Iterator<Item = RuntimeResult<AbstractValue>> + Send + 'static>,
) -> RuntimeResult<(u64, u64)> {
    // Eagerly drain the producer, converting each abstract Value
    // into a WireBatch via wasmos-data's WitBridge.
    let mut wire_batches: Vec<WireBatch> = Vec::new();
    for item in producer {
        let abstract_value = item?;
        let abstract_batch = AbstractBatch::from_value(abstract_value).map_err(|e| {
            RuntimeError::msg(format!(
                "host_stream: producer emitted a value that is not a wasmos:data.batch: {e}"
            ))
        })?;
        wire_batches.push(abstract_batch.into());
    }

    // Hand the Vec to wasmtime as a StreamProducer via its
    // blanket impl<T, D> StreamProducer<D> for Vec<T>.
    let reader: StreamReader<WireBatch> = StreamReader::new(store.as_context_mut(), wire_batches)
        .map_err(|e| {
        RuntimeError::msg(format!(
            "host_stream: StreamReader::new failed (concurrency_support may be off): {e}"
        ))
    })?;
    let stream_any: StreamAny =
        reader
            .try_into_stream_any(store.as_context_mut())
            .map_err(|e| {
                RuntimeError::msg(format!(
                    "host_stream: StreamReader::try_into_stream_any failed: {e}"
                ))
            })?;
    let (store_id, handle_id) = store.data_mut().register_stream(Val::Stream(stream_any));
    Ok((store_id, handle_id))
}
