//! `graph-loader` — native host binding for the ADR-0004 Layer-1
//! primitive `host:graph-loader/loader@0.1.0`. Sibling to
//! [`crate::native`] (the `host:executorch-runtime/runtime@0.1.0` host
//! binding), gated on the same `#[cfg(not(target_family = "wasm"))]`
//! discipline: this module compiles as an empty rlib on wasm because
//! wasmtime + tvm-wasmtime link C++ dependencies that don't cross the
//! wasm boundary.
//!
//! ## What this primitive does
//!
//! A wasm consumer calls
//! [`loader::Host::load_into_tvm`](crate::graph_loader::native::loader::Host::load_into_tvm)
//! with a filesystem path. The host reads the file into a fresh
//! Tiered VM (tvm-wasm, NOT Apache TVM) `BlobArena` region on the
//! embedder's `SharedTvmHost` and returns a `loaded-region` record
//! naming the region by packed `u64` handle plus byte length. The
//! consumer then forwards both fields to a Layer-1 primitive that
//! accepts a Tiered VM handle — today that means
//! `host:executorch-runtime/runtime.session::load-by-handle`; future
//! ORT / Apache TVM sibling verbs are Phase 6 follow-ups.
//!
//! ## Why it exists
//!
//! The Tiered VM tiered-load path exists specifically to sidestep
//! wasm32's 4 GiB linear-memory ceiling. A wasm consumer that
//! materialised the model bytes in its own linear memory (either
//! directly or as a `list<u8>` graph-builder chunk crossing the WIT
//! boundary) walks straight into that ceiling on any Llama-13B-Q4-
//! sized model. `load-into-tvm` moves the file-read + region-fill
//! phases entirely to the host side; the wasm consumer never touches
//! the bytes. See `docs/tvm-tiered-vm-integration-plan.md` §6.6 for
//! the design frame and §Phase 3 sub-item B.2 for this specific
//! primitive.
//!
//! ## Wiring
//!
//! Embedders that also expose the sibling
//! `host:executorch-runtime/runtime@0.1.0` primitive must register
//! both against the SAME `SharedTvmHost` — a handle returned by
//! `load-into-tvm` would decode to a dead region on the other side
//! otherwise. The canonical shape is:
//!
//! ```ignore
//! use executorch_runtime_native::{
//!     add_executorch_runtime_to_linker, add_graph_loader_to_linker,
//!     ExecutorchRuntimeCtx, GraphLoaderCtx,
//! };
//!
//! fn executorch_ctx(s: &mut HostState) -> ExecutorchRuntimeCtx<'_> {
//!     ExecutorchRuntimeCtx {
//!         table: &mut s.table,
//!         tvm_host: Some(&s.tvm_host),
//!     }
//! }
//! fn graph_loader_ctx(s: &mut HostState) -> GraphLoaderCtx<'_> {
//!     GraphLoaderCtx { tvm_host: &s.tvm_host }
//! }
//!
//! add_executorch_runtime_to_linker(&mut linker, executorch_ctx)?;
//! add_graph_loader_to_linker(&mut linker, graph_loader_ctx)?;
//! ```

#[cfg(not(target_family = "wasm"))]
pub mod native {

    use std::path::Path;

    use wasmtime::component::{HasData, Linker};

    use tvm_wasmtime::SharedTvmHost;

    use crate::native::stream_model_into_region;
    use crate::native::stream_model_into_regions;
    use crate::native::StreamModelError;
    use crate::native::DEFAULT_REGION_CAPACITY;

    // ── bindgen! ─────────────────────────────────────────────────────
    //
    // Same shape as the sibling `crate::native` bindgen! call — point
    // at the shared repo-root WIT tree so the whole dep graph resolves
    // via `wit/deps/*`. Only import the loader interface; no resource
    // types to substitute (the primitive exposes no resources).
    wasmtime::component::bindgen!({
        path: "../../wit",
        interfaces: "import host:graph-loader/loader@0.1.0;",
        imports: { default: trappable },
    });

    pub use host::graph_loader::loader;

    // ── ctx carrier ──────────────────────────────────────────────────

    /// Wrapper the `bindgen!` [`HasData`] layer sees as `Data<'a>`.
    /// Bundles a reference to a [`SharedTvmHost`] (Tiered VM — NOT
    /// Apache TVM, per the naming discipline in the plan doc). No
    /// `ResourceTable` here because this primitive exports no
    /// resources; contrast [`crate::native::ExecutorchRuntimeCtx`]
    /// which needs the table for `session` resources.
    ///
    /// Wiring discipline: the `tvm_host` here MUST be the same
    /// `SharedTvmHost` the sibling
    /// [`crate::native::ExecutorchRuntimeCtx`] wraps for
    /// `session::load-by-handle` to see the region this primitive
    /// wrote into. Different `SharedTvmHost` instances = handle
    /// decodes to a dead region on the other side = silent-corruption
    /// bug. See the module-level docstring for the canonical two-fn
    /// wiring shape.
    pub struct GraphLoaderCtx<'a> {
        pub tvm_host: &'a SharedTvmHost,
    }

    /// Private marker used to plumb [`GraphLoaderCtx`] through
    /// `bindgen!`'s [`HasData`] layer. Not exposed to consumers — they
    /// call [`add_graph_loader_to_linker`], which hides the marker.
    pub struct GraphLoaderData;

    impl HasData for GraphLoaderData {
        type Data<'a> = GraphLoaderCtx<'a>;
    }

    // ── Host trait impl ──────────────────────────────────────────────

    impl loader::Host for GraphLoaderCtx<'_> {
        fn load_into_tvm(
            &mut self,
            path: String,
        ) -> wasmtime::Result<Result<loader::LoadedRegion, loader::LoadError>> {
            // Delegate to the crate's existing Phase 3.B.1 helper. The
            // helper does the whole `fs::read` → `create_region` →
            // `alloc` → `BytesHost::write` chain and returns the
            // packed `u64` handle + byte length; we only need to map
            // its 5-arm `StreamModelError` onto the 5-arm WIT
            // `load-error` variant.
            //
            // Kept as one `match` on the outer result so the happy
            // path is one line — makes it obvious the primitive is
            // "call stream_model_into_region + repack the error"
            // rather than any additional logic living here.
            match stream_model_into_region(self.tvm_host, Path::new(&path)) {
                Ok((handle, len)) => Ok(Ok(loader::LoadedRegion { handle, len })),
                Err(e) => Ok(Err(map_stream_model_error(e))),
            }
        }

        fn load_into_tvm_composed(
            &mut self,
            path: String,
            region_capacity: Option<u32>,
        ) -> wasmtime::Result<Result<Vec<loader::LoadedRegion>, loader::LoadError>> {
            // Phase 4.B host binding — chunks the file into N regions
            // whose per-region byte length caps at `region_capacity`
            // (default 3.5 GiB — see `DEFAULT_REGION_CAPACITY`). The
            // multi-region variant of `load-into-tvm`; the returned
            // list is in file byte-order and the reassembly side
            // (`session::load-by-handles`) reads regions in that order.
            //
            // The `region_capacity` selector is optional at the WIT
            // boundary because the wasm consumer typically doesn't have
            // a policy view on region sizing — the host is in a better
            // position to pick a sensible default. Test harnesses that
            // want to force multi-region behavior without a >4 GiB
            // fixture pass a small value explicitly (e.g. 1 KiB).
            let cap = region_capacity.unwrap_or(DEFAULT_REGION_CAPACITY);
            match stream_model_into_regions(self.tvm_host, Path::new(&path), cap) {
                Ok(regions) => {
                    let wit_regions: Vec<loader::LoadedRegion> = regions
                        .into_iter()
                        .map(|r| loader::LoadedRegion {
                            handle: r.packed_handle,
                            len: r.len,
                        })
                        .collect();
                    Ok(Ok(wit_regions))
                }
                Err(e) => Ok(Err(map_stream_model_error(e))),
            }
        }
    }

    /// Map a [`StreamModelError`] onto the 5-arm WIT `load-error`
    /// variant. The mapping is 1:1 by phase — `ReadFile` →
    /// `file-not-found`, `FileTooLargeForRegion` → `file-too-large`,
    /// `CreateRegion` + `Alloc` collapse to `region-alloc` (both fail
    /// at the "get a region" phase from the WIT caller's POV),
    /// `WriteBytes` → `region-write`. Any future
    /// non-`#[non_exhaustive]` addition to `StreamModelError` falls
    /// through to `internal` with a message that names the missing
    /// arm so operators can file a mapping bug.
    ///
    /// Pulled into a free fn so a unit test can exercise every arm
    /// without needing a real `SharedTvmHost` transition (the round-
    /// trip test in `mod tests` covers the successful path against a
    /// real host; the mapping test synthesizes each error variant).
    pub fn map_stream_model_error(e: StreamModelError) -> loader::LoadError {
        match e {
            StreamModelError::ReadFile { path, source } => {
                loader::LoadError::FileNotFound(format!(
                    "graph-loader.load-into-tvm: read {}: {source}",
                    path.display()
                ))
            }
            StreamModelError::FileTooLargeForRegion { path: _, len } => {
                // Carry the file's actual size on the WIT variant —
                // the WIT `file-too-large(u64)` arm is that length,
                // per the plan doc. Path lives in the enclosing
                // debug-log if anyone needs it.
                loader::LoadError::FileTooLarge(len)
            }
            StreamModelError::CreateRegion { source } => {
                loader::LoadError::RegionAlloc(format!(
                    "graph-loader.load-into-tvm: SharedTvmHost::create_region: {source:?}"
                ))
            }
            StreamModelError::Alloc { region_id, source } => {
                // Same WIT arm as CreateRegion — both are "we couldn't
                // secure a region to write into." The message
                // distinguishes them for operators reading logs.
                loader::LoadError::RegionAlloc(format!(
                    "graph-loader.load-into-tvm: SharedTvmHost::alloc(region {region_id}): {source:?}"
                ))
            }
            StreamModelError::WriteBytes { region_id, source } => {
                loader::LoadError::RegionWrite(format!(
                    "graph-loader.load-into-tvm: BytesHost::write(region {region_id}): {source:?}"
                ))
            }
            StreamModelError::ZeroRegionCapacity => loader::LoadError::Internal(format!(
                "graph-loader.load-into-tvm-composed: region_capacity == 0 \
                 — pass None (use the host default) or a positive u32"
            )),
        }
    }

    // ── public linker helper ─────────────────────────────────────────

    /// Register `host:graph-loader/loader@0.1.0` on `linker`.
    ///
    /// `getter` is a bare `fn` pointer returning a [`GraphLoaderCtx`]
    /// borrowed from the caller's host state. Same fn-pointer
    /// discipline as [`crate::native::add_executorch_runtime_to_linker`]
    /// — the wasmtime `HasData` layer requires a fn pointer (no
    /// closures / no captures).
    ///
    /// Must be registered against the SAME `SharedTvmHost` any
    /// sibling primitive that accepts a Tiered VM handle wraps —
    /// today that means
    /// [`crate::native::add_executorch_runtime_to_linker`] with a
    /// `tvm_host: Some(&s.tvm_host)` getter. See the module-level
    /// docstring for the canonical wiring shape.
    pub fn add_graph_loader_to_linker<T: 'static>(
        linker: &mut Linker<T>,
        getter: fn(&mut T) -> GraphLoaderCtx<'_>,
    ) -> wasmtime::Result<()> {
        loader::add_to_linker::<T, GraphLoaderData>(linker, getter)
    }
}

#[cfg(not(target_family = "wasm"))]
pub use native::{
    add_graph_loader_to_linker, loader, map_stream_model_error, GraphLoaderCtx,
};

// ── wasm target: empty module ────────────────────────────────────────
//
// Same discipline as [`crate::native`]: this module is a no-op on
// wasm so a workspace-wide `cargo build --target wasm32-wasip1` still
// succeeds.

#[cfg(test)]
#[cfg(not(target_family = "wasm"))]
mod tests {
    use super::native::{loader, map_stream_model_error, GraphLoaderCtx};
    use crate::native::StreamModelError;
    use tvm_wasmtime::SharedTvmHost;

    // ── happy path: round-trip through load_into_tvm ─────────────────
    //
    // No ExecuTorch install needed — the graph-loader primitive is
    // pure bytes-in / handle-out. Verifies the returned
    // `LoadedRegion.handle` unpacks to a live handle on the same
    // `SharedTvmHost` (so a subsequent `BytesHost::read` at that
    // handle returns the fixture bytes byte-for-byte).

    #[test]
    fn load_into_tvm_round_trip_returns_live_handle() {
        use loader::Host;
        use std::io::Write;
        use tempfile::NamedTempFile;
        use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
        use tvm_wasmtime::bindings::tvm::memory::types::Handle as TvmWitHandle;

        // Pattern the fixture bytes so a read-back mismatch surfaces
        // as a byte-level diff rather than a length mismatch. 4 KiB
        // is enough to exercise the loop without straining the test
        // harness.
        let fixture: Vec<u8> = (0u8..=255u8).cycle().take(4096).collect();
        let mut tmp = NamedTempFile::new().expect("tempfile");
        tmp.write_all(&fixture).expect("write fixture");
        tmp.as_file_mut().sync_all().expect("sync fixture");

        let host = SharedTvmHost::new();
        let mut ctx = GraphLoaderCtx { tvm_host: &host };
        let loaded = ctx
            .load_into_tvm(tmp.path().to_string_lossy().into_owned())
            .expect("no wasmtime trap")
            .expect("load_into_tvm should succeed on 4 KiB fixture");

        assert_eq!(
            loaded.len as usize,
            fixture.len(),
            "reported len must match file"
        );
        assert_ne!(
            loaded.handle, 0,
            "returned handle must be non-null on success"
        );

        // Reconstruct the WIT handle from the packed u64 and read
        // back — same shape session::load-by-handle uses on the
        // sibling primitive. Byte-for-byte equality is the contract
        // graph-loader owes its callers.
        let core_handle = tvm_core::Handle::unpack(loaded.handle);
        let wit_handle = TvmWitHandle {
            region_id: core_handle.region_id,
            generation: core_handle.generation,
            offset: core_handle.offset,
        };
        let mut h = host.clone();
        let read_back = TvmBytesHost::read(&mut h, wit_handle, loaded.len as u32)
            .expect("BytesHost::read should succeed on the just-written handle");
        assert_eq!(
            read_back, fixture,
            "round-trip through graph-loader must preserve every byte"
        );
    }

    // ── failure path: file-not-found ─────────────────────────────────

    #[test]
    fn load_into_tvm_missing_file_returns_file_not_found() {
        use loader::Host;

        let host = SharedTvmHost::new();
        let mut ctx = GraphLoaderCtx { tvm_host: &host };
        let e = ctx
            .load_into_tvm(
                "/dev/does_not_exist/definitely_not_a_pte.pte".to_string(),
            )
            .expect("no wasmtime trap")
            .expect_err("missing file — should return file-not-found");
        match e {
            loader::LoadError::FileNotFound(msg) => {
                assert!(
                    msg.contains("definitely_not_a_pte.pte"),
                    "message should carry the offending path, got: {msg}"
                );
                assert!(
                    msg.contains("graph-loader.load-into-tvm"),
                    "message should identify the failing verb, got: {msg}"
                );
            }
            other => panic!("expected LoadError::FileNotFound, got {other:?}"),
        }
    }

    // ── error mapping — one test per StreamModelError arm ────────────
    //
    // The happy path + file-not-found test above cover the reachable-
    // without-fabrication branches. The remaining three arms
    // (FileTooLargeForRegion, CreateRegion, Alloc, WriteBytes) are
    // hard to trigger against a real SharedTvmHost without a
    // gigabyte-sized fixture or a corrupt allocator — synthesize the
    // StreamModelError values directly and check the mapping
    // instead.

    #[test]
    fn map_stream_model_error_file_too_large_carries_len() {
        let e = StreamModelError::FileTooLargeForRegion {
            path: std::path::PathBuf::from("/tmp/huge.pte"),
            len: 5_000_000_000, // 5 GiB, > u32::MAX
        };
        match map_stream_model_error(e) {
            loader::LoadError::FileTooLarge(len) => {
                assert_eq!(
                    len, 5_000_000_000,
                    "file-too-large must carry the exact byte count"
                );
            }
            other => panic!("expected LoadError::FileTooLarge, got {other:?}"),
        }
    }

    #[test]
    fn map_stream_model_error_create_region_becomes_region_alloc() {
        let e = StreamModelError::CreateRegion {
            source: tvm_wasmtime::bindings::tvm::memory::types::TvmError::AllocationFailed,
        };
        match map_stream_model_error(e) {
            loader::LoadError::RegionAlloc(msg) => {
                assert!(
                    msg.contains("create_region"),
                    "message should identify the failing phase, got: {msg}"
                );
                assert!(
                    msg.contains("AllocationFailed"),
                    "message should carry the underlying TvmError shape, got: {msg}"
                );
            }
            other => panic!("expected LoadError::RegionAlloc, got {other:?}"),
        }
    }

    #[test]
    fn map_stream_model_error_alloc_becomes_region_alloc_with_region_id() {
        let e = StreamModelError::Alloc {
            region_id: 42,
            source: tvm_wasmtime::bindings::tvm::memory::types::TvmError::AllocationFailed,
        };
        match map_stream_model_error(e) {
            loader::LoadError::RegionAlloc(msg) => {
                assert!(
                    msg.contains("alloc(region 42)"),
                    "message should identify the failing phase + region id, got: {msg}"
                );
            }
            other => panic!("expected LoadError::RegionAlloc, got {other:?}"),
        }
    }

    #[test]
    fn map_stream_model_error_write_bytes_becomes_region_write() {
        let e = StreamModelError::WriteBytes {
            region_id: 7,
            source: tvm_wasmtime::bindings::tvm::memory::types::TvmError::StaleHandle,
        };
        match map_stream_model_error(e) {
            loader::LoadError::RegionWrite(msg) => {
                assert!(
                    msg.contains("BytesHost::write(region 7)"),
                    "message should identify the failing phase + region id, got: {msg}"
                );
                assert!(
                    msg.contains("StaleHandle"),
                    "message should carry the underlying TvmError shape, got: {msg}"
                );
            }
            other => panic!("expected LoadError::RegionWrite, got {other:?}"),
        }
    }

    // ── Phase 4.B load_into_tvm_composed coverage ────────────────────

    #[test]
    fn load_into_tvm_composed_single_region_on_small_file() {
        use loader::Host;
        use std::io::Write;
        use tempfile::NamedTempFile;

        // 2 KiB fixture with default capacity → one region.
        let fixture: Vec<u8> = (0u8..=255u8).cycle().take(2048).collect();
        let mut tmp = NamedTempFile::new().expect("tempfile");
        tmp.write_all(&fixture).expect("write fixture");
        tmp.as_file_mut().sync_all().expect("sync fixture");

        let host = SharedTvmHost::new();
        let mut ctx = GraphLoaderCtx { tvm_host: &host };
        let regions = ctx
            .load_into_tvm_composed(tmp.path().to_string_lossy().into_owned(), None)
            .expect("no wasmtime trap")
            .expect("load_into_tvm_composed should succeed");

        assert_eq!(regions.len(), 1, "small file → single region");
        assert_eq!(regions[0].len as usize, fixture.len());
        assert_ne!(regions[0].handle, 0);
    }

    #[test]
    fn load_into_tvm_composed_multi_region_with_explicit_capacity() {
        use loader::Host;
        use std::io::Write;
        use tempfile::NamedTempFile;
        use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
        use tvm_wasmtime::bindings::tvm::memory::types::Handle as TvmWitHandle;

        // 3 KiB fixture, 1 KiB capacity → 3 regions in file byte-order.
        let fixture: Vec<u8> = (0u8..=255u8).cycle().take(3072).collect();
        let mut tmp = NamedTempFile::new().expect("tempfile");
        tmp.write_all(&fixture).expect("write fixture");
        tmp.as_file_mut().sync_all().expect("sync fixture");

        let host = SharedTvmHost::new();
        let mut ctx = GraphLoaderCtx { tvm_host: &host };
        let regions = ctx
            .load_into_tvm_composed(
                tmp.path().to_string_lossy().into_owned(),
                Some(1024),
            )
            .expect("no wasmtime trap")
            .expect("load_into_tvm_composed should succeed");

        assert_eq!(regions.len(), 3, "3 KiB / 1 KiB = 3 regions");
        for r in &regions {
            assert_eq!(r.len, 1024);
            assert_ne!(r.handle, 0);
        }

        // Reassemble via the same read path load_by_handles uses.
        let mut assembled = Vec::new();
        for r in &regions {
            let core_handle = tvm_core::Handle::unpack(r.handle);
            let wit_handle = TvmWitHandle {
                region_id: core_handle.region_id,
                generation: core_handle.generation,
                offset: core_handle.offset,
            };
            let mut h = host.clone();
            let chunk = TvmBytesHost::read(&mut h, wit_handle, r.len as u32).unwrap();
            assembled.extend_from_slice(&chunk);
        }
        assert_eq!(assembled, fixture, "round-trip through composed verb");
    }

    #[test]
    fn load_into_tvm_composed_zero_capacity_maps_to_internal_error() {
        use loader::Host;
        use std::io::Write;
        use tempfile::NamedTempFile;

        let mut tmp = NamedTempFile::new().expect("tempfile");
        tmp.write_all(b"nonempty").unwrap();
        tmp.as_file_mut().sync_all().unwrap();

        let host = SharedTvmHost::new();
        let mut ctx = GraphLoaderCtx { tvm_host: &host };
        let e = ctx
            .load_into_tvm_composed(
                tmp.path().to_string_lossy().into_owned(),
                Some(0),
            )
            .expect("no wasmtime trap")
            .expect_err("zero region_capacity must be refused");
        match e {
            loader::LoadError::Internal(msg) => {
                assert!(
                    msg.contains("region_capacity == 0"),
                    "message should name the degenerate input, got: {msg}"
                );
            }
            other => panic!("expected LoadError::Internal, got {other:?}"),
        }
    }

    #[test]
    fn map_stream_model_error_zero_region_capacity_becomes_internal() {
        let e = StreamModelError::ZeroRegionCapacity;
        match map_stream_model_error(e) {
            loader::LoadError::Internal(msg) => {
                assert!(
                    msg.contains("region_capacity == 0"),
                    "message should name the degenerate input, got: {msg}"
                );
            }
            other => panic!("expected LoadError::Internal, got {other:?}"),
        }
    }

    #[test]
    fn map_stream_model_error_read_file_becomes_file_not_found() {
        // Even a non-ENOENT io::Error (e.g. permission denied) folds
        // to file-not-found — the WIT contract's 5-arm variant does
        // not distinguish the two, and the human-readable message
        // carries the underlying kind. Verified here so a future
        // path that grows a 6th arm doesn't silently regress the
        // mapping.
        let e = StreamModelError::ReadFile {
            path: std::path::PathBuf::from("/tmp/x"),
            source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied"),
        };
        match map_stream_model_error(e) {
            loader::LoadError::FileNotFound(msg) => {
                assert!(
                    msg.contains("/tmp/x"),
                    "message should carry the path, got: {msg}"
                );
                assert!(
                    msg.contains("denied"),
                    "message should carry the io::Error shape, got: {msg}"
                );
            }
            other => panic!("expected LoadError::FileNotFound, got {other:?}"),
        }
    }
}
