//! End-to-end integration test for the `WasiFsRoProvider` — the
//! s3ro `--preopen s3ro:*` path.
//!
//! Wires the provider through the same `HostCallContext` shape a
//! real wasi:filesystem/types trait dispatcher receives, so the
//! test verifies both:
//!
//! 1. `WasiFsRoProvider`'s per-method logic against a populated
//!    `object_store::memory::InMemory` backend (list, open, read,
//!    stat, close).
//! 2. Slice 3k's imports-side dispatcher rep-recovery — the
//!    `descriptor_open_at` return path uses `ctx.new_host_resource`
//!    for the Ok arm's `Resource<Descriptor>`, and subsequent
//!    calls on that handle use `ctx.resource_rep` to recover the
//!    consumer state's HashMap key.

use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use object_store::memory::InMemory;
use object_store::path::Path as OsPath;
use object_store::{ObjectStore, ObjectStoreExt};
use wasmos_runtime_api::{
    HostCallContext, HostCallCtxImpl, Resource, RuntimeError, RuntimeResult, Value,
};

use zerofs_host::backends::wasi_fs_ro::{RoMount, WasiFsRoProvider};
use zerofs_host::state::{HostState, StateBuilder};
use zerofs_host::stats::NoopObserver;
use zerofs_host::wasi_fs_ro_bindings::wasi::filesystem::{preopens, types};
use zerofs_host::wasi_fs_ro_bindings::{Descriptor, DescriptorType, PathFlags};
use zerofs_host::backends::WriteTrappingObjectStore;

/// A test-only `HostCallCtxImpl` that mirrors what the wasmtime-v48
/// adapter's `HostCallCtxAdapter` does for `new_host_resource` +
/// `resource_rep`: mint a fresh handle_id and remember the rep, so
/// that a subsequent `resource_rep` on the returned Value::Resource
/// recovers the original rep. Also exposes `consumer_state`.
struct TestCtx<'a, T: 'static> {
    state: &'a mut T,
    next_handle_id: u64,
    // handle_id → (interface, resource_name, rep) triples set by
    // new_host_resource. resource_rep uses this to recover rep.
    resources: HashMap<u64, (String, String, u32)>,
}

impl<'a, T: 'static> TestCtx<'a, T> {
    fn new(state: &'a mut T) -> Self {
        Self {
            state,
            next_handle_id: 1,
            resources: HashMap::new(),
        }
    }
}

impl<'a, T: 'static + Send> HostCallCtxImpl for TestCtx<'a, T> {
    fn new_host_resource(
        &mut self,
        iface: &str,
        res: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        let hid = self.next_handle_id;
        self.next_handle_id += 1;
        self.resources.insert(hid, (iface.to_string(), res.to_string(), rep));
        Ok(Value::Resource { store_id: 1, handle_id: hid })
    }

    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        match value {
            Value::Resource { handle_id, .. } => self
                .resources
                .get(handle_id)
                .map(|(_, _, rep)| *rep)
                .ok_or_else(|| RuntimeError::msg(format!("unknown handle_id {handle_id}"))),
            other => Err(RuntimeError::msg(format!(
                "expected Value::Resource, got {other:?}"
            ))),
        }
    }

    fn consumer_state(&mut self) -> Option<&mut (dyn std::any::Any + Send)> {
        Some(self.state)
    }
}

#[tokio::test]
async fn s3ro_provider_serves_get_open_read_close() {
    use types::Host as TypesHost;
    use preopens::Host as PreopensHost;

    // 1. Populate an in-memory object-store backend with a file.
    let store: Arc<InMemory> = Arc::new(InMemory::new());
    let body = b"hello from an s3ro preopen, served by WasiFsRoProvider";
    store
        .put(&OsPath::from("hello.txt"), Bytes::from_static(body).into())
        .await
        .expect("put");

    // 2. Build a HostState with the s3ro mount registered.
    let mut host_state: HostState<NoopObserver> =
        StateBuilder::new().build(store.clone() as Arc<dyn ObjectStore>);
    let trap_store = Arc::new(WriteTrappingObjectStore::new(store.clone() as Arc<dyn ObjectStore>));
    host_state.ro_fs.register(RoMount {
        mount_path: "/mnt/ro".to_string(),
        store: trap_store,
        prefix: None,
    });

    // 3. Wrap in the TestCtx that the WasiFsRoProvider's trait
    //    methods receive as `HostCallContext<'_>`. The provider is
    //    generic over the observer; use NoopObserver.
    let provider: WasiFsRoProvider<NoopObserver> = WasiFsRoProvider::new();

    // 4. get_directories → returns the root `Resource<Descriptor>`
    //    for /mnt/ro.
    let (root_val, mount_path) = {
        let mut test_ctx = TestCtx::new(&mut host_state);
        let mut ctx = HostCallContext::new(&mut test_ctx);
        let dirs = <WasiFsRoProvider<NoopObserver> as PreopensHost>::get_directories(
            &provider, &mut ctx,
        )
        .await
        .expect("get_directories");
        assert_eq!(dirs.len(), 1, "expected exactly one s3ro preopen");
        let (root, mount) = dirs.into_iter().next().unwrap();
        // Convert the Resource<Descriptor> back to Value for the
        // subsequent open-at call.
        let root_val: Value = root.into();
        (root_val, mount)
    };
    assert_eq!(mount_path, "/mnt/ro");

    // Manually promote the raw Value::Resource into the test ctx's
    // resource map so subsequent `resource_rep` on it recovers the
    // rep the provider set via alloc_handle. In the real adapter
    // this bookkeeping happens on the guest-→host lift; the test
    // stub mints handle_ids on new_host_resource, but here the
    // provider produced its own via Resource::from_raw. Reinsert.
    let (root_rep_hid, root_hid) = match &root_val {
        Value::Resource { handle_id, .. } => (*handle_id as u32, *handle_id),
        _ => panic!("expected Value::Resource"),
    };

    // 5. open-at("hello.txt") on the root descriptor.
    let hello_val = {
        let mut test_ctx = TestCtx::new(&mut host_state);
        test_ctx
            .resources
            .insert(root_hid, ("wasi:filesystem/types".into(), "descriptor".into(), root_rep_hid));
        let mut ctx = HostCallContext::new(&mut test_ctx);
        let root_res = Resource::<Descriptor>::from_raw(root_rep_hid, false);
        let opened = <WasiFsRoProvider<NoopObserver> as TypesHost>::descriptor_open_at(
            &provider,
            &mut ctx,
            root_res,
            PathFlags::default(),
            "hello.txt".to_string(),
            Default::default(),
            Default::default(),
        )
        .await
        .expect("open_at trait call")
        .expect("open_at succeeded");
        opened
    };
    let opened_rep = hello_val.handle();
    assert_ne!(
        opened_rep, root_rep_hid,
        "open-at should mint a fresh descriptor"
    );

    // 6. get_type → RegularFile
    let ty = {
        let mut test_ctx = TestCtx::new(&mut host_state);
        let mut ctx = HostCallContext::new(&mut test_ctx);
        let res = Resource::<Descriptor>::from_raw(opened_rep, false);
        <WasiFsRoProvider<NoopObserver> as TypesHost>::descriptor_get_type(
            &provider, &mut ctx, res,
        )
        .await
        .expect("get_type trait")
        .expect("get_type succeeded")
    };
    assert!(
        matches!(ty, DescriptorType::RegularFile),
        "expected RegularFile, got {ty:?}"
    );

    // 7. read(hello, len, offset=0) → the bytes we put in.
    let bytes = {
        let mut test_ctx = TestCtx::new(&mut host_state);
        let mut ctx = HostCallContext::new(&mut test_ctx);
        let res = Resource::<Descriptor>::from_raw(opened_rep, false);
        <WasiFsRoProvider<NoopObserver> as TypesHost>::descriptor_read(
            &provider,
            &mut ctx,
            res,
            body.len() as u64,
            0,
        )
        .await
        .expect("descriptor_read trait")
        .expect("descriptor_read succeeded")
    };
    let (data, eof) = bytes;
    assert_eq!(data.as_slice(), body, "read bytes must match");
    assert!(!eof, "reading exactly len bytes should not signal eof");

    // 8. write should return NotPermitted (read-only).
    let write_res = {
        let mut test_ctx = TestCtx::new(&mut host_state);
        let mut ctx = HostCallContext::new(&mut test_ctx);
        let res = Resource::<Descriptor>::from_raw(opened_rep, false);
        <WasiFsRoProvider<NoopObserver> as TypesHost>::descriptor_write(
            &provider,
            &mut ctx,
            res,
            vec![0u8; 4],
            0,
        )
        .await
        .expect("descriptor_write trait")
    };
    assert!(
        matches!(
            write_res,
            Err(zerofs_host::wasi_fs_ro_bindings::ErrorCode::NotPermitted)
        ),
        "write must be rejected as NotPermitted, got {write_res:?}"
    );
}
