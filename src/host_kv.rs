//! Wasmtime host implementation of the Layer-1 `wasmos:host/kv`
//! primitive.
//!
//! Backs the uniform KV substrate contract with an in-process
//! `wasm_continuity_kv_backend::KvStore` — the same store the
//! `wasm-continuity-kv` profile uses as its reference substrate.
//! Every mutating call is journalled by op-id, so `lookup-op` after a
//! handoff answers "did my op actually take" without re-mutation.
//!
//! # Snapshot / restore
//!
//! The backing `KvStore` snapshots the whole store rather than a
//! single namespace, so `snapshot-namespace` and `restore-namespace`
//! serialise / restore the WHOLE-store `KvSnapshot` as opaque bytes.
//! The WIT declares the encoding host-defined and guests treat it as
//! opaque, which keeps this compliant; a real per-namespace slice is
//! a follow-up when the backend grows a namespace-filtered snapshot.

use std::sync::Arc;

use wasm_continuity_kv_backend::{
    KvError as StoreErr, KvOp, KvOpKind, KvOpOutcome as StoreOut, KvSnapshot, KvStore,
};
use wasmtime::component::Linker;

use crate::{HostData, HostState};

wasmtime::component::bindgen!({
    inline: r#"
        package wasmos:host-kv-bindings@0.1.0;
        world host-kv {
            import wasmos:host/kv@0.1.0;
        }
    "#,
    path: "wit",
});

pub use wasmos::host::kv as kv_wit;

/// Per-embedder KV context surfaced through `wasmos:host/kv`. Kept in
/// its own struct so a `HostState` that does not want continuity KV
/// (native embedders that never load an adapter importing
/// `wasmos:host/kv`) can leave the field `None`.
///
/// The store is behind an `Arc` so the linker registration and any
/// direct native embedder can share the same backing state.
#[derive(Debug, Default)]
pub struct HostKvCtx {
    pub store: Arc<KvStore>,
}

impl HostKvCtx {
    #[must_use]
    pub fn new() -> Self {
        Self {
            store: Arc::new(KvStore::new()),
        }
    }
}

fn missing_ctx() -> kv_wit::KvError {
    kv_wit::KvError::Internal("wasmos:host/kv called on a HostState without HostKvCtx".into())
}

fn store_out_to_wit(o: StoreOut) -> kv_wit::KvOpOutcome {
    match o {
        StoreOut::Committed { previous } => {
            kv_wit::KvOpOutcome::Committed(kv_wit::CommittedOutcome { previous })
        }
        StoreOut::Rejected { reason } => {
            kv_wit::KvOpOutcome::Rejected(kv_wit::RejectedOutcome { reason })
        }
        StoreOut::Uncertain => kv_wit::KvOpOutcome::Uncertain,
    }
}

fn store_err_to_wit(e: StoreErr) -> kv_wit::KvError {
    match e {
        StoreErr::UnknownNamespace(n) => kv_wit::KvError::UnknownNamespace(n),
        StoreErr::InjectedBeforeCommit => {
            kv_wit::KvError::Internal("injected pre-commit failure".into())
        }
    }
}

fn store(state: &HostState) -> Result<Arc<KvStore>, kv_wit::KvError> {
    state
        .host_kv
        .as_ref()
        .map(|c| c.store.clone())
        .ok_or_else(missing_ctx)
}

impl kv_wit::Host for HostState {
    fn create_namespace(&mut self, namespace: String) -> Result<(), kv_wit::KvError> {
        let s = store(self)?;
        s.create_namespace(namespace);
        Ok(())
    }

    fn get(
        &mut self,
        namespace: String,
        key: String,
        operation_id: String,
        idempotency_key: Option<String>,
    ) -> Result<kv_wit::KvOpOutcome, kv_wit::KvError> {
        let s = store(self)?;
        s.apply(KvOp {
            id: operation_id,
            idempotency_key,
            kind: KvOpKind::Get { namespace, key },
        })
        .map(store_out_to_wit)
        .map_err(store_err_to_wit)
    }

    fn put(
        &mut self,
        namespace: String,
        key: String,
        value: Vec<u8>,
        operation_id: String,
        idempotency_key: Option<String>,
    ) -> Result<kv_wit::KvOpOutcome, kv_wit::KvError> {
        let s = store(self)?;
        s.apply(KvOp {
            id: operation_id,
            idempotency_key,
            kind: KvOpKind::Put {
                namespace,
                key,
                value,
            },
        })
        .map(store_out_to_wit)
        .map_err(store_err_to_wit)
    }

    fn delete(
        &mut self,
        namespace: String,
        key: String,
        operation_id: String,
        idempotency_key: Option<String>,
    ) -> Result<kv_wit::KvOpOutcome, kv_wit::KvError> {
        let s = store(self)?;
        s.apply(KvOp {
            id: operation_id,
            idempotency_key,
            kind: KvOpKind::Delete { namespace, key },
        })
        .map(store_out_to_wit)
        .map_err(store_err_to_wit)
    }

    fn lookup_op(&mut self, operation_id: String) -> Option<kv_wit::KvOpOutcome> {
        self.host_kv
            .as_ref()
            .and_then(|c| c.store.lookup_op(&operation_id))
            .map(store_out_to_wit)
    }

    fn snapshot_namespace(&mut self, _namespace: String) -> Result<Vec<u8>, kv_wit::KvError> {
        let s = store(self)?;
        let snap = s.snapshot();
        serde_json::to_vec(&snap)
            .map_err(|e| kv_wit::KvError::Internal(format!("snapshot serialize: {e}")))
    }

    fn restore_namespace(
        &mut self,
        _namespace: String,
        snapshot: Vec<u8>,
    ) -> Result<(), kv_wit::KvError> {
        let Some(ctx) = self.host_kv.as_mut() else {
            return Err(missing_ctx());
        };
        let snap: KvSnapshot = serde_json::from_slice(&snapshot)
            .map_err(|e| kv_wit::KvError::Internal(format!("snapshot deserialize: {e}")))?;
        ctx.store = Arc::new(KvStore::restore(snap));
        Ok(())
    }
}

/// Register the `wasmos:host/kv` host implementation on `linker`.
/// Matches the shape of the sibling `caps::host_*` helpers.
pub fn add_to_linker<T: Send + 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> &mut HostState,
) -> wasmtime::Result<()> {
    kv_wit::add_to_linker::<T, HostData>(linker, getter)
}
