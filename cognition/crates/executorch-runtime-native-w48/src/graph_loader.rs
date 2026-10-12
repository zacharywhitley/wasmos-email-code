//! `graph-loader` — native host binding for the ADR-0004 Layer-1
//! primitive `host:graph-loader/loader@0.1.0`.
//!
//! Migrated 2026-10-11 off `wasmtime::component::bindgen!` onto
//! `wasmos-runtime-api`'s `#[host_iface(sync)]` abstraction. The
//! handler lives on [`GraphLoaderHost`]; raw-wasmtime consumers
//! install it via
//! `wasmos_runtime_select::sync_bridge_resource::install_host_call`.
//! A legacy [`loader`] types-only alias module stays alive so the
//! previously-generated types `LoadedRegion` / `LoadError` are still
//! reachable by downstream crates.
//!
//! ## What this primitive does
//!
//! A wasm consumer calls `load_into_tvm` with a filesystem path. The
//! host reads the file into a fresh Tiered VM (tvm-wasm, NOT Apache
//! TVM) `BlobArena` region on the embedder's `SharedTvmHost` and
//! returns a `loaded-region` record naming the region by packed
//! `u64` handle plus byte length. The consumer then forwards both
//! fields to a Layer-1 primitive that accepts a Tiered VM handle —
//! today that means
//! `host:executorch-runtime/runtime.session::load-by-handle`.
//!
//! ## Wiring
//!
//! Embedders that also expose the sibling
//! `host:executorch-runtime/runtime@0.1.0` primitive must register
//! both against the SAME `SharedTvmHost` — a handle returned by
//! `load-into-tvm` would decode to a dead region on the other side
//! otherwise.

#[cfg(not(target_family = "wasm"))]
pub mod native {

    use std::path::Path;

    use tvm_wasmtime::SharedTvmHost;

    use wasmos_runtime_api::{
        host_iface, HostCallContext, HostImports, RuntimeResult, WitRecord, WitVariant,
    };

    use crate::native::stream_model_into_region;
    use crate::native::stream_model_into_regions;
    use crate::native::StreamModelError;
    use crate::native::DEFAULT_REGION_CAPACITY;

    /// Canonical interface name the guest imports and this handler
    /// registers under.
    pub const INTERFACE_NAME: &str = "host:graph-loader/loader@0.1.0";

    // ── WIT mirror types ────────────────────────────────────────────

    /// Mirror of the WIT `host:graph-loader/loader.load-error` variant.
    #[derive(Debug, Clone, PartialEq, WitVariant)]
    pub enum LoadError {
        FileNotFound(String),
        FileTooLarge(u64),
        RegionAlloc(String),
        RegionWrite(String),
        Internal(String),
    }

    /// Mirror of the WIT `host:graph-loader/loader.loaded-region` record.
    #[derive(Debug, Clone, PartialEq, WitRecord)]
    pub struct LoadedRegion {
        pub handle: u64,
        pub len: u64,
    }

    // Legacy types-only module alias for pre-migration call-sites that
    // referenced `loader::LoadedRegion` / `loader::LoadError`.
    pub mod loader {
        pub use super::{LoadError, LoadedRegion};
    }

    // ── Handler ─────────────────────────────────────────────────────

    /// Abstraction-side satisfier for [`INTERFACE_NAME`]. Owns a
    /// clone of the shared [`SharedTvmHost`] the sibling
    /// `host:executorch-runtime/runtime` host also wraps —
    /// different `SharedTvmHost` instances = handle decodes to a
    /// dead region on the other side = silent-corruption bug.
    pub struct GraphLoaderHost {
        tvm_host: SharedTvmHost,
    }

    impl GraphLoaderHost {
        /// Associated-const form of [`INTERFACE_NAME`] for ergonomic
        /// use at bridge call-sites.
        pub const INTERFACE_NAME: &'static str = INTERFACE_NAME;

        /// Fresh handler against the given [`SharedTvmHost`]. The
        /// SAME shared host must power any sibling primitive that
        /// decodes handles produced here.
        pub fn new(tvm_host: SharedTvmHost) -> Self {
            Self { tvm_host }
        }

        /// Register `self` on `imports` under [`INTERFACE_NAME`].
        pub fn install_on(self, imports: HostImports) -> HostImports {
            imports.register_sync(INTERFACE_NAME, self)
        }

        /// Backing implementation of `load-into-tvm`. Public for
        /// test harnesses and direct-dispatch callers.
        pub fn load_into_tvm(&self, path: &str) -> Result<LoadedRegion, LoadError> {
            match stream_model_into_region(&self.tvm_host, Path::new(path)) {
                Ok((handle, len)) => Ok(LoadedRegion { handle, len }),
                Err(e) => Err(map_stream_model_error(e)),
            }
        }

        /// Backing implementation of `load-into-tvm-composed`.
        pub fn load_into_tvm_composed(
            &self,
            path: &str,
            region_capacity: Option<u32>,
        ) -> Result<Vec<LoadedRegion>, LoadError> {
            let cap = region_capacity.unwrap_or(DEFAULT_REGION_CAPACITY);
            match stream_model_into_regions(&self.tvm_host, Path::new(path), cap) {
                Ok(regions) => Ok(regions
                    .into_iter()
                    .map(|r| LoadedRegion {
                        handle: r.packed_handle,
                        len: r.len,
                    })
                    .collect()),
                Err(e) => Err(map_stream_model_error(e)),
            }
        }
    }

    #[host_iface(sync)]
    impl GraphLoaderHost {
        /// `load-into-tvm(path) -> result<loaded-region, load-error>`.
        #[method("load-into-tvm")]
        fn load_into_tvm_wit(
            &self,
            _ctx: &mut HostCallContext<'_>,
            path: String,
        ) -> RuntimeResult<Result<LoadedRegion, LoadError>> {
            Ok(self.load_into_tvm(&path))
        }

        /// `load-into-tvm-composed(path, region-capacity)
        ///   -> result<list<loaded-region>, load-error>`.
        #[method("load-into-tvm-composed")]
        fn load_into_tvm_composed_wit(
            &self,
            _ctx: &mut HostCallContext<'_>,
            path: String,
            region_capacity: Option<u32>,
        ) -> RuntimeResult<Result<Vec<LoadedRegion>, LoadError>> {
            Ok(self.load_into_tvm_composed(&path, region_capacity))
        }
    }

    /// Map a [`StreamModelError`] onto the 5-arm WIT `load-error`
    /// variant. See the WIT docstring for the mapping bias.
    pub fn map_stream_model_error(e: StreamModelError) -> LoadError {
        match e {
            StreamModelError::ReadFile { path, source } => LoadError::FileNotFound(format!(
                "graph-loader.load-into-tvm: read {}: {source}",
                path.display()
            )),
            StreamModelError::FileTooLargeForRegion { path: _, len } => {
                LoadError::FileTooLarge(len)
            }
            StreamModelError::CreateRegion { source } => LoadError::RegionAlloc(format!(
                "graph-loader.load-into-tvm: SharedTvmHost::create_region: {source:?}"
            )),
            StreamModelError::Alloc { region_id, source } => LoadError::RegionAlloc(format!(
                "graph-loader.load-into-tvm: SharedTvmHost::alloc(region {region_id}): {source:?}"
            )),
            StreamModelError::WriteBytes { region_id, source } => LoadError::RegionWrite(format!(
                "graph-loader.load-into-tvm: BytesHost::write(region {region_id}): {source:?}"
            )),
            StreamModelError::ZeroRegionCapacity => LoadError::Internal(format!(
                "graph-loader.load-into-tvm-composed: region_capacity == 0 \
                 — pass None (use the host default) or a positive u32"
            )),
        }
    }
}

#[cfg(not(target_family = "wasm"))]
pub use native::{
    loader, map_stream_model_error, GraphLoaderHost, LoadError, LoadedRegion,
    INTERFACE_NAME as GRAPH_LOADER_IFACE,
};

#[cfg(test)]
#[cfg(not(target_family = "wasm"))]
mod tests {
    use super::native::{loader, map_stream_model_error, GraphLoaderHost};
    use crate::native::StreamModelError;
    use tvm_wasmtime::SharedTvmHost;

    #[test]
    fn load_into_tvm_round_trip_returns_live_handle() {
        use std::io::Write;
        use tempfile::NamedTempFile;
        use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
        use tvm_wasmtime::bindings::tvm::memory::types::Handle as TvmWitHandle;

        let fixture: Vec<u8> = (0u8..=255u8).cycle().take(4096).collect();
        let mut tmp = NamedTempFile::new().expect("tempfile");
        tmp.write_all(&fixture).expect("write fixture");
        tmp.as_file_mut().sync_all().expect("sync fixture");

        let host = SharedTvmHost::new();
        let gl = GraphLoaderHost::new(host.clone());
        let loaded = gl
            .load_into_tvm(tmp.path().to_string_lossy().as_ref())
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

    #[test]
    fn load_into_tvm_missing_file_returns_file_not_found() {
        let host = SharedTvmHost::new();
        let gl = GraphLoaderHost::new(host);
        let e = gl
            .load_into_tvm("/dev/does_not_exist/definitely_not_a_pte.pte")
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

    #[test]
    fn map_stream_model_error_file_too_large_carries_len() {
        let e = StreamModelError::FileTooLargeForRegion {
            path: std::path::PathBuf::from("/tmp/huge.pte"),
            len: 5_000_000_000,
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

    #[test]
    fn load_into_tvm_composed_single_region_on_small_file() {
        use std::io::Write;
        use tempfile::NamedTempFile;

        let fixture: Vec<u8> = (0u8..=255u8).cycle().take(2048).collect();
        let mut tmp = NamedTempFile::new().expect("tempfile");
        tmp.write_all(&fixture).expect("write fixture");
        tmp.as_file_mut().sync_all().expect("sync fixture");

        let host = SharedTvmHost::new();
        let gl = GraphLoaderHost::new(host);
        let regions = gl
            .load_into_tvm_composed(tmp.path().to_string_lossy().as_ref(), None)
            .expect("load_into_tvm_composed should succeed");

        assert_eq!(regions.len(), 1, "small file → single region");
        assert_eq!(regions[0].len as usize, fixture.len());
        assert_ne!(regions[0].handle, 0);
    }

    #[test]
    fn load_into_tvm_composed_multi_region_with_explicit_capacity() {
        use std::io::Write;
        use tempfile::NamedTempFile;
        use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
        use tvm_wasmtime::bindings::tvm::memory::types::Handle as TvmWitHandle;

        let fixture: Vec<u8> = (0u8..=255u8).cycle().take(3072).collect();
        let mut tmp = NamedTempFile::new().expect("tempfile");
        tmp.write_all(&fixture).expect("write fixture");
        tmp.as_file_mut().sync_all().expect("sync fixture");

        let host = SharedTvmHost::new();
        let gl = GraphLoaderHost::new(host.clone());
        let regions = gl
            .load_into_tvm_composed(
                tmp.path().to_string_lossy().as_ref(),
                Some(1024),
            )
            .expect("load_into_tvm_composed should succeed");

        assert_eq!(regions.len(), 3, "3 KiB / 1 KiB = 3 regions");
        for r in &regions {
            assert_eq!(r.len, 1024);
            assert_ne!(r.handle, 0);
        }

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
        use std::io::Write;
        use tempfile::NamedTempFile;

        let mut tmp = NamedTempFile::new().expect("tempfile");
        tmp.write_all(b"nonempty").unwrap();
        tmp.as_file_mut().sync_all().unwrap();

        let host = SharedTvmHost::new();
        let gl = GraphLoaderHost::new(host);
        let e = gl
            .load_into_tvm_composed(
                tmp.path().to_string_lossy().as_ref(),
                Some(0),
            )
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
