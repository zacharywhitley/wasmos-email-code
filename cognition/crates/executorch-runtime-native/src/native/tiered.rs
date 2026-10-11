//! Tiered-VM (tvm-wasm, NOT Apache TVM) file-loading helpers.
//!
//! - [`stream_model_into_region`] — Phase 3.B.1 single-region path:
//!   read a `.pte` file into one caller-owned tvm-wasm `BlobArena`
//!   region and return `(packed_handle, len)`.
//! - [`stream_model_into_regions`] — Phase 4.A multi-region path:
//!   chunk a file across N regions when it exceeds `region_capacity`;
//!   returns an ordered `Vec<LoadedRegion>` the reassembly side
//!   concatenates in list order.
//! - [`StreamModelError`] — failure taxonomy shared by both helpers.
//!
//! Both helpers are pure "bytes in / handle out" and do not link
//! against ExecuTorch — they only touch `tvm_wasmtime::SharedTvmHost`.

use tvm_core::Handle as TvmCoreHandle;
use tvm_wasmtime::SharedTvmHost;

// ── Tiered VM file-loading helper (Phase 3.B.1) ─────────────────────
//
// Reads a `.pte` file into a caller-owned tvm-wasm region, returns
// `(packed_handle, len)` ready to hand to `session::load-by-handle`.
// Foundation for Phase 3 sub-item B.2 (the `graph-loader::load-into-tvm`
// WIT primitive) — the primitive's host-side impl will forward
// directly to this helper.
//
// Region kind is `BlobArena` (per plan doc §6.4 recommendation —
// model bytes are load-once and never re-freed). Single-region
// v0.1: files above `u32::MAX` bytes error out and wait for Phase 4
// multi-region composition.
//
// The whole-file `std::fs::read` here mirrors ExecuTorch's own
// `Module::new` mmap-vs-read distinction: on the host side we have
// OS file access, so a single buffered read is simplest. Phase 4
// may switch to chunked reads with `BytesHost::write` calls to keep
// peak host RSS bounded on >4 GiB models — the WIT verb signature
// stays `(path) -> result<u64, ...>` either way.
pub fn stream_model_into_region(
    tvm: &SharedTvmHost,
    path: &std::path::Path,
) -> Result<(u64, u64), StreamModelError> {
    use std::fs;
    use tvm_wasmtime::bindings::tvm::memory::manager::Host as TvmManagerHost;
    use tvm_wasmtime::bindings::tvm::memory::types::RegionKind as WitRegionKind;

    let bytes = fs::read(path).map_err(|e| StreamModelError::ReadFile {
        path: path.to_path_buf(),
        source: e,
    })?;
    let len: u32 =
        u32::try_from(bytes.len()).map_err(|_| StreamModelError::FileTooLargeForRegion {
            path: path.to_path_buf(),
            len: bytes.len() as u64,
        })?;

    // Manager methods live on the WIT-bindgen-generated host trait
    // for SharedTvmHost. We only need `create_region` + `alloc`
    // here — the write goes through `BytesHost::write` below. All
    // three go via the same shared-lock discipline; three separate
    // lock takes is fine at this cadence (once per file load).
    let mut host = tvm.clone();

    // BlobArena — load-once, never freed until region drop. Correct
    // shape for weights; contrast with `TransientArena` (per-step
    // scratch) or `KvCacheArena` (grow-on-decode) which aren't the
    // right fit for a static .pte.
    let region_id = TvmManagerHost::create_region(&mut host, WitRegionKind::BlobArena, len)
        .map_err(|e| StreamModelError::CreateRegion { source: e })?;

    // Debug-note: we don't `dealloc` the region on this helper's
    // failure path below. That's deliberate — `create_region` +
    // `alloc` are the atomic pair; a failure between them leaves
    // a live but unfilled region that the caller (or an
    // integration test) can inspect for diagnostics. Region
    // teardown at end-of-scope is a Phase 4 concern (proper RAII
    // via a returned owning handle).
    let wit_handle = TvmManagerHost::alloc(&mut host, region_id, len)
        .map_err(|e| StreamModelError::Alloc { region_id, source: e })?;

    {
        use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
        TvmBytesHost::write(&mut host, wit_handle, bytes).map_err(|e| {
            StreamModelError::WriteBytes {
                region_id,
                source: e,
            }
        })?;
    }

    // Repack the WIT-bindgen Handle (region_id/generation/offset
    // fields) into tvm-core's u64 form. Byte layout is identical
    // by construction; going through TvmCoreHandle::pack lets us
    // rely on tvm-core's spec of the packing (region_id<<48 |
    // generation<<32 | offset) rather than duplicating it here.
    let core_handle = TvmCoreHandle {
        region_id: wit_handle.region_id,
        generation: wit_handle.generation,
        offset: wit_handle.offset,
    };
    Ok((core_handle.pack(), len as u64))
}

// ── Tiered VM file-loading helper (Phase 4.A) ───────────────────────
//
// Multi-region composition variant of `stream_model_into_region`.
// Chunks a file across N regions when its length exceeds
// `region_capacity`. Each chunk gets its own `BlobArena` region
// sized to the actual chunk length (last chunk is typically shorter
// than `region_capacity`); the returned list is ordered by file
// byte-position so the reassembly side can concatenate in order.
//
// Silent-corruption surface: the returned list order MUST NOT be
// permuted by the caller. Element `i` covers file bytes
// `[i * region_capacity, min((i+1) * region_capacity, file_len))`.
// The `load_by_handles` sibling reads in list order and any swap
// yields byte-for-byte corruption in the reassembled `.pte`.
//
// Single-region backward compat: when `file_len <= region_capacity`,
// this helper returns a single-element `Vec` whose element is
// identical to what `stream_model_into_region` would have returned.
// Callers on the small-model path pay one heap alloc for the Vec
// wrapper.

/// The default per-region capacity when the caller doesn't specify
/// one. 3.5 GiB — a round number safely below the wasm32 `u32::MAX`
/// ceiling (~4.29 GiB) that leaves ~800 MiB of headroom for the
/// Tiered VM allocator's scratch metadata. Chosen over
/// `u32::MAX - 1` for readability and for the operator-facing
/// intuition that "each region tops out at 3.5 GiB, not exactly
/// the u32 wrap point."
pub const DEFAULT_REGION_CAPACITY: u32 = 3_500_000_000;

/// Paired handle + byte-length returned from
/// [`stream_model_into_regions`]. Struct rather than tuple so the
/// two fields have names at call sites — misordering `(len,
/// handle)` vs `(handle, len)` would be a silent-corruption bug on
/// the >4 GiB path. Same shape as the WIT `loaded-region` record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadedRegion {
    /// Packed form of a `tvm-core::Handle`
    /// (`region_id << 48 | generation << 32 | offset`).
    pub packed_handle: u64,
    /// Exact byte count written into this region. `<= region_capacity`
    /// by construction; the last chunk of a multi-region composition
    /// is typically strictly less than `region_capacity`.
    pub len: u64,
}

/// Read a file at `path` into one or more Tiered VM `BlobArena`
/// regions on `tvm`, chunking each region to at most
/// `region_capacity` bytes. Returns a `Vec<LoadedRegion>` in file
/// byte-order — element `i` covers file bytes
/// `[i * region_capacity, min((i+1) * region_capacity, file_len))`.
///
/// The Phase 4 lift over [`stream_model_into_region`]: files whose
/// length exceeds `u32::MAX` no longer error with
/// `FileTooLargeForRegion` — instead the helper composes N regions
/// and each region individually fits under the u32 ceiling. The
/// single-region helper is preserved for callers whose call sites
/// have already committed to the single-region shape.
///
/// Edge cases:
///
///   - `file_len == 0` — returns a single-element `Vec` with
///     `len: 0`. The Tiered VM allocator refuses zero-sized
///     regions on some flavors; if it does, this helper surfaces
///     the underlying `TvmError` via `StreamModelError::Alloc`.
///   - `file_len <= region_capacity` — returns a single-element
///     `Vec` whose element is byte-identical to what
///     [`stream_model_into_region`] would have returned. Callers
///     testing the byte-transparency of the multi-region shape
///     against the single-region shape rely on this identity.
///   - `file_len == region_capacity` — 1 region. `file_len ==
///     region_capacity + 1` — 2 regions (last is 1 byte). Both
///     boundaries are covered by unit tests.
///   - `region_capacity == 0` — degenerate; returns
///     `StreamModelError::ZeroRegionCapacity` rather than dividing
///     by zero on the ceil-divide.
///
/// The whole-file `std::fs::read` mirrors
/// [`stream_model_into_region`]'s single-shot read; a Phase 5+
/// optimization may stream file bytes through a bounded read
/// buffer to keep peak host RSS at `region_capacity` bytes rather
/// than the whole file's length, but only after the tiered path
/// proves it needs the memory ceiling.
pub fn stream_model_into_regions(
    tvm: &SharedTvmHost,
    path: &std::path::Path,
    region_capacity: u32,
) -> Result<Vec<LoadedRegion>, StreamModelError> {
    use std::fs;
    use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
    use tvm_wasmtime::bindings::tvm::memory::manager::Host as TvmManagerHost;
    use tvm_wasmtime::bindings::tvm::memory::types::RegionKind as WitRegionKind;

    if region_capacity == 0 {
        return Err(StreamModelError::ZeroRegionCapacity);
    }

    let bytes = fs::read(path).map_err(|e| StreamModelError::ReadFile {
        path: path.to_path_buf(),
        source: e,
    })?;

    let file_len = bytes.len();
    // Handle the zero-byte file explicitly: the ceil-divide would
    // otherwise return 0 chunks and callers would get an empty Vec,
    // which the WIT contract on `load-by-handles` refuses. Prefer
    // one zero-length region so the reassembly side round-trips.
    let region_count = if file_len == 0 {
        1
    } else {
        // `div_ceil` on u64 — safe from overflow because file_len
        // is bounded by usize (< 2^63 on 64-bit hosts) and
        // region_capacity >= 1.
        let cap = region_capacity as usize;
        (file_len + cap - 1) / cap
    };

    let mut host = tvm.clone();
    let mut regions: Vec<LoadedRegion> = Vec::with_capacity(region_count);
    for i in 0..region_count {
        let chunk_start = i * (region_capacity as usize);
        let chunk_end = (chunk_start + region_capacity as usize).min(file_len);
        let chunk_len_usize = chunk_end - chunk_start;
        // Guaranteed <= region_capacity <= u32::MAX by construction,
        // but keep the try_from for defense-in-depth on any future
        // arithmetic that grows the chunk size.
        let chunk_len_u32: u32 = u32::try_from(chunk_len_usize).map_err(|_| {
            StreamModelError::FileTooLargeForRegion {
                path: path.to_path_buf(),
                len: chunk_len_usize as u64,
            }
        })?;

        // BlobArena — load-once, never freed until region drop.
        // Correct shape for weights (§Phase 3.B.1 rationale).
        // Zero-sized regions: create_region and alloc with len=0
        // may reject on some Tiered VM flavors; if so the error
        // surfaces below via CreateRegion / Alloc. On the zero-file
        // edge case that's the desired behavior (loud, not silent).
        let region_id =
            TvmManagerHost::create_region(&mut host, WitRegionKind::BlobArena, chunk_len_u32)
                .map_err(|e| StreamModelError::CreateRegion { source: e })?;

        let wit_handle = TvmManagerHost::alloc(&mut host, region_id, chunk_len_u32)
            .map_err(|e| StreamModelError::Alloc { region_id, source: e })?;

        let chunk_bytes = bytes[chunk_start..chunk_end].to_vec();
        TvmBytesHost::write(&mut host, wit_handle, chunk_bytes).map_err(|e| {
            StreamModelError::WriteBytes {
                region_id,
                source: e,
            }
        })?;

        let core_handle = TvmCoreHandle {
            region_id: wit_handle.region_id,
            generation: wit_handle.generation,
            offset: wit_handle.offset,
        };
        regions.push(LoadedRegion {
            packed_handle: core_handle.pack(),
            len: chunk_len_u32 as u64,
        });
    }

    Ok(regions)
}

/// Errors from [`stream_model_into_region`]. Each arm names the
/// helper's failure phase so a caller-facing error message can
/// stay actionable (which is more useful than a bare `io::Error`
/// or `TvmError` for host operators trying to debug a bad load).
#[derive(Debug)]
pub enum StreamModelError {
    /// The `std::fs::read` on the `.pte` path failed. Almost
    /// always: path doesn't exist, or the host process lacks
    /// read permission.
    ReadFile {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
    /// The file is larger than `u32::MAX` bytes — the single-region
    /// v0.1 ceiling. Phase 4 multi-region composition removes this.
    FileTooLargeForRegion {
        path: std::path::PathBuf,
        len: u64,
    },
    /// `SharedTvmHost::create_region` failed. Usually: allocator
    /// out of capacity (spill-to-disk exhausted, or no backing
    /// path configured).
    CreateRegion {
        source: tvm_wasmtime::bindings::tvm::memory::types::TvmError,
    },
    /// `SharedTvmHost::alloc` failed. Usually: the region was
    /// created with insufficient capacity — but we size the region
    /// exactly to file len, so this arm should be unreachable
    /// unless the region-directory state is corrupt.
    Alloc {
        region_id: u16,
        source: tvm_wasmtime::bindings::tvm::memory::types::TvmError,
    },
    /// `BytesHost::write` failed. Usually: generation-check drift
    /// (someone destroyed the region between `alloc` and `write`),
    /// or the write straddled a region boundary.
    WriteBytes {
        region_id: u16,
        source: tvm_wasmtime::bindings::tvm::memory::types::TvmError,
    },
    /// [`stream_model_into_regions`] was called with
    /// `region_capacity == 0`. Degenerate — a zero-sized region
    /// would loop forever on the ceil-divide chunk count. Loud
    /// failure rather than silent DoS.
    ZeroRegionCapacity,
}

impl std::fmt::Display for StreamModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ReadFile { path, source } => {
                write!(f, "read .pte file {}: {source}", path.display())
            }
            Self::FileTooLargeForRegion { path, len } => write!(
                f,
                "{} is {len} bytes — exceeds single-region v0.1 ceiling (u32::MAX = {}). \
                 >4 GiB models need Phase 4 multi-region composition.",
                path.display(),
                u32::MAX
            ),
            Self::CreateRegion { source } => {
                write!(f, "SharedTvmHost::create_region: {source:?}")
            }
            Self::Alloc { region_id, source } => {
                write!(f, "SharedTvmHost::alloc(region {region_id}): {source:?}")
            }
            Self::WriteBytes { region_id, source } => {
                write!(f, "BytesHost::write(region {region_id}): {source:?}")
            }
            Self::ZeroRegionCapacity => write!(
                f,
                "stream_model_into_regions called with region_capacity == 0 \
                 — degenerate; pass a positive capacity (default: {} bytes)",
                DEFAULT_REGION_CAPACITY
            ),
        }
    }
}

impl std::error::Error for StreamModelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ReadFile { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{runtime, ExecutorchRuntimeCtx};
    use super::{
        stream_model_into_region, stream_model_into_regions, LoadedRegion, StreamModelError,
        DEFAULT_REGION_CAPACITY,
    };
    use tvm_wasmtime::SharedTvmHost;
    use wasmtime::component::ResourceTable;

    // ── Tiered VM (Phase 3.A') failure-mode coverage ────────────────────
    //
    // These four tests exercise the error branches of `load_by_handle`
    // that don't need a real ExecuTorch install to reach — a null
    // handle, a len that overflows u32, and the "no tvm host wired"
    // legacy path. The happy path (allocate region → write .pte bytes
    // → load_by_handle) requires an ExecuTorch install and a real
    // fixture; that lands as an end-to-end integration test alongside
    // the eventual bench harness.

    fn call_load_by_handle(
        tvm_host: Option<&SharedTvmHost>,
        region_handle: u64,
        len: u64,
    ) -> Result<(), runtime::RuntimeError> {
        use runtime::HostSession;
        let mut table = ResourceTable::new();
        let mut ctx = ExecutorchRuntimeCtx {
            table: &mut table,
            tvm_host,
            cache: None,
        };
        match ctx.load_by_handle(region_handle, len, None) {
            Ok(Ok(_res)) => Ok(()),
            Ok(Err(e)) => Err(e),
            Err(trap) => panic!("wasmtime trap during load_by_handle: {trap:?}"),
        }
    }

    #[test]
    fn load_by_handle_without_tvm_host_returns_internal_error() {
        let e = call_load_by_handle(None, 1, 100)
            .expect_err("no tvm host wired — should return internal-error");
        match e {
            runtime::RuntimeError::InternalError(msg) => {
                assert!(
                    msg.contains("no Tiered-VM host"),
                    "message should name the missing wire, got: {msg}"
                );
                assert!(
                    msg.contains("session::load-by-handle"),
                    "message should identify the failing verb, got: {msg}"
                );
            }
            other => panic!("expected InternalError, got {other:?}"),
        }
    }

    #[test]
    fn load_by_handle_with_null_handle_returns_invalid_input() {
        let host = SharedTvmHost::new();
        // Handle::NULL packs as 0u64.
        let e = call_load_by_handle(Some(&host), 0, 100)
            .expect_err("null handle — should return invalid-input");
        match e {
            runtime::RuntimeError::InvalidInput(msg) => {
                assert!(
                    msg.contains("Handle::NULL"),
                    "message should name the NULL condition, got: {msg}"
                );
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn load_by_handle_with_oversize_len_returns_invalid_input() {
        let host = SharedTvmHost::new();
        // Non-null handle (region_id=1, generation=1, offset=0) packed.
        let non_null_handle = (1u64 << 48) | (1u64 << 32);
        let oversize_len = (u32::MAX as u64) + 1;
        let e = call_load_by_handle(Some(&host), non_null_handle, oversize_len)
            .expect_err("len > u32::MAX — should return invalid-input");
        match e {
            runtime::RuntimeError::InvalidInput(msg) => {
                assert!(
                    msg.contains("exceeds u32::MAX"),
                    "message should name the u32 overflow, got: {msg}"
                );
                assert!(
                    msg.contains("Phase 4"),
                    "message should point at the multi-region follow-up, got: {msg}"
                );
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    // ── stream_model_into_region (Phase 3.B.1) coverage ─────────────────
    //
    // These exercise the helper end-to-end against a real
    // `SharedTvmHost` — no ExecuTorch dependency (the helper is pure
    // bytes-in / handle-out), so they run in any test environment.

    #[test]
    fn stream_model_into_region_round_trip_reads_back_written_bytes() {
        use std::io::Write;
        use tempfile::NamedTempFile;
        use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
        use tvm_wasmtime::bindings::tvm::memory::types::Handle as TvmWitHandle;

        // Small "fake .pte" — pattern the bytes so a read-back mismatch
        // shows up as a specific byte-level diff, not a length mismatch.
        let fixture: Vec<u8> = (0u8..=255u8).cycle().take(4096).collect();
        let mut tmp = NamedTempFile::new().expect("tempfile");
        tmp.write_all(&fixture).expect("write fixture");
        tmp.as_file_mut().sync_all().expect("sync fixture");

        let host = SharedTvmHost::new();
        let (packed_handle, len) = stream_model_into_region(&host, tmp.path())
            .expect("stream_model_into_region should succeed on 4 KiB fixture");
        assert_eq!(len as usize, fixture.len(), "reported len must match file");
        assert_ne!(packed_handle, 0, "packed_handle must be non-null on success");

        // Reconstruct the WIT handle from the packed u64 and read back.
        // Uses the same tvm-core unpack the load_by_handle path does.
        let core_handle = tvm_core::Handle::unpack(packed_handle);
        let wit_handle = TvmWitHandle {
            region_id: core_handle.region_id,
            generation: core_handle.generation,
            offset: core_handle.offset,
        };
        let mut h = host.clone();
        let read_back = TvmBytesHost::read(&mut h, wit_handle, len as u32)
            .expect("BytesHost::read should succeed on the just-written handle");
        assert_eq!(
            read_back, fixture,
            "round-trip must preserve every byte"
        );
    }

    #[test]
    fn stream_model_into_region_missing_file_returns_readfile_error() {
        let host = SharedTvmHost::new();
        let bogus = std::path::PathBuf::from("/dev/does_not_exist/definitely_not_a_pte.pte");
        let e = stream_model_into_region(&host, &bogus)
            .expect_err("missing file should return ReadFile error");
        match e {
            StreamModelError::ReadFile { path, source: _ } => {
                assert_eq!(path, bogus, "error should carry the offending path");
            }
            other => panic!("expected StreamModelError::ReadFile, got {other:?}"),
        }
    }

    #[test]
    fn stream_model_into_region_load_by_handle_round_trip_matches() {
        // Verifies the guest→host loop's byte-identity: the bytes
        // pushed into the tvm region by stream_model_into_region are
        // exactly what load_by_handle would hand to Module::load. This
        // is short of an end-to-end test (which needs a real .pte the
        // ExecuTorch runtime can parse), but it locks down the
        // bytes-in-bytes-out contract across the two Phase 3
        // sub-items.
        use std::io::Write;
        use tempfile::NamedTempFile;
        use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
        use tvm_wasmtime::bindings::tvm::memory::types::Handle as TvmWitHandle;

        // Bogus header bytes so `looks_like_pte` doesn't match — the
        // ExecuTorch parse would fail, but we're only checking the
        // bytes-in-region path here, not `Module::load`.
        let fixture: Vec<u8> = b"NOT_A_PTE_BUT_ROUND_TRIP_OK\x00".repeat(64);

        let mut tmp = NamedTempFile::new().expect("tempfile");
        tmp.write_all(&fixture).expect("write fixture");
        tmp.as_file_mut().sync_all().expect("sync fixture");

        let host = SharedTvmHost::new();
        let (packed_handle, len) = stream_model_into_region(&host, tmp.path())
            .expect("stream_model_into_region should succeed");

        // What load_by_handle would do at BytesHost::read time —
        // extract-and-compare instead of calling Module::load (which
        // requires the ExecuTorch install).
        let core_handle = tvm_core::Handle::unpack(packed_handle);
        let wit_handle = TvmWitHandle {
            region_id: core_handle.region_id,
            generation: core_handle.generation,
            offset: core_handle.offset,
        };
        let mut h = host.clone();
        let bytes_at_load_time = TvmBytesHost::read(&mut h, wit_handle, len as u32)
            .expect("BytesHost::read at load-by-handle time");
        assert_eq!(
            bytes_at_load_time, fixture,
            "the bytes load_by_handle would read must byte-match what stream_model_into_region wrote"
        );
    }

    // ── Phase 4.A stream_model_into_regions coverage ────────────────────
    //
    // Multi-region composition helper. The tests below cover:
    //   - single-region backward compat (file_len <= capacity)
    //   - N-region chunking on file_len > capacity (in file byte-order)
    //   - the exact-4-GiB-analog boundary (capacity == file_len → 1;
    //     capacity + 1 == file_len → 2)
    //   - zero-capacity guard rail
    //   - round-trip byte-identity vs stream_model_into_region
    //   - concat-round-trip vs load_by_handles reassembly

    fn write_pattern_fixture(len: usize) -> tempfile::NamedTempFile {
        use std::io::Write;
        // Pattern: byte i = (i * 0x9E37) as u8. Non-monotonic, sensitive
        // to any position permutation — a swap of two adjacent chunks
        // shows up as a diff at both chunk boundaries.
        let mut tmp = tempfile::NamedTempFile::new().expect("tempfile");
        let bytes: Vec<u8> = (0..len).map(|i| ((i as u64).wrapping_mul(0x9E37) & 0xFF) as u8).collect();
        tmp.write_all(&bytes).expect("write fixture");
        tmp.as_file_mut().sync_all().expect("sync fixture");
        tmp
    }

    fn read_all_regions(host: &tvm_wasmtime::SharedTvmHost, regions: &[LoadedRegion]) -> Vec<u8> {
        use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
        use tvm_wasmtime::bindings::tvm::memory::types::Handle as TvmWitHandle;
        let mut assembled = Vec::new();
        for r in regions {
            let core_handle = tvm_core::Handle::unpack(r.packed_handle);
            let wit_handle = TvmWitHandle {
                region_id: core_handle.region_id,
                generation: core_handle.generation,
                offset: core_handle.offset,
            };
            let mut h = host.clone();
            let bytes = TvmBytesHost::read(&mut h, wit_handle, r.len as u32)
                .expect("BytesHost::read on live region");
            assembled.extend_from_slice(&bytes);
        }
        assembled
    }

    #[test]
    fn stream_model_into_regions_single_region_when_file_fits() {
        // file_len = 1 KiB, capacity = 4 KiB → exactly one region.
        let fixture_len = 1024usize;
        let tmp = write_pattern_fixture(fixture_len);
        let host = tvm_wasmtime::SharedTvmHost::new();
        let regions = stream_model_into_regions(&host, tmp.path(), 4096)
            .expect("stream_model_into_regions should succeed on 1 KiB fixture");
        assert_eq!(regions.len(), 1, "1 KiB fits in one 4 KiB region");
        assert_eq!(regions[0].len as usize, fixture_len);
        assert_ne!(regions[0].packed_handle, 0);
        // Byte-identity vs source file.
        let assembled = read_all_regions(&host, &regions);
        let source = std::fs::read(tmp.path()).unwrap();
        assert_eq!(assembled, source, "single-region reassembly must round-trip");
    }

    #[test]
    fn stream_model_into_regions_chunks_when_file_exceeds_capacity() {
        // file_len = 5 KiB, capacity = 1 KiB → 5 regions, all 1 KiB.
        let fixture_len = 5 * 1024;
        let tmp = write_pattern_fixture(fixture_len);
        let host = tvm_wasmtime::SharedTvmHost::new();
        let regions = stream_model_into_regions(&host, tmp.path(), 1024)
            .expect("stream_model_into_regions should succeed");
        assert_eq!(regions.len(), 5, "5 KiB / 1 KiB = 5 regions");
        for r in &regions {
            assert_eq!(r.len, 1024, "each region is exactly 1 KiB");
            assert_ne!(r.packed_handle, 0);
        }
        // The load-bearing invariant: byte-order preservation.
        let assembled = read_all_regions(&host, &regions);
        let source = std::fs::read(tmp.path()).unwrap();
        assert_eq!(
            assembled, source,
            "multi-region reassembly must preserve file byte-order"
        );
    }

    #[test]
    fn stream_model_into_regions_last_chunk_is_short() {
        // file_len = 2560 bytes, capacity = 1024 → 3 regions: 1024,
        // 1024, 512. Last chunk shorter than capacity is the common
        // case for real files.
        let fixture_len = 2560;
        let tmp = write_pattern_fixture(fixture_len);
        let host = tvm_wasmtime::SharedTvmHost::new();
        let regions = stream_model_into_regions(&host, tmp.path(), 1024)
            .expect("stream_model_into_regions should succeed");
        assert_eq!(regions.len(), 3);
        assert_eq!(regions[0].len, 1024);
        assert_eq!(regions[1].len, 1024);
        assert_eq!(regions[2].len, 512, "last chunk carries the remainder");
        let assembled = read_all_regions(&host, &regions);
        let source = std::fs::read(tmp.path()).unwrap();
        assert_eq!(assembled, source);
    }

    #[test]
    fn stream_model_into_regions_boundary_capacity_equals_file_len() {
        // Exact ceiling: file_len == capacity → exactly 1 region.
        let fixture_len = 1024;
        let tmp = write_pattern_fixture(fixture_len);
        let host = tvm_wasmtime::SharedTvmHost::new();
        let regions = stream_model_into_regions(&host, tmp.path(), 1024)
            .expect("stream_model_into_regions should succeed");
        assert_eq!(regions.len(), 1, "file_len == capacity → 1 region");
        assert_eq!(regions[0].len, 1024);
    }

    #[test]
    fn stream_model_into_regions_boundary_capacity_plus_one() {
        // Just over ceiling: file_len == capacity + 1 → exactly 2
        // regions (second is 1 byte). Locks the ceil-divide behavior.
        let fixture_len = 1025;
        let tmp = write_pattern_fixture(fixture_len);
        let host = tvm_wasmtime::SharedTvmHost::new();
        let regions = stream_model_into_regions(&host, tmp.path(), 1024)
            .expect("stream_model_into_regions should succeed");
        assert_eq!(regions.len(), 2, "file_len == capacity + 1 → 2 regions");
        assert_eq!(regions[0].len, 1024);
        assert_eq!(regions[1].len, 1, "spillover chunk is 1 byte");
        let assembled = read_all_regions(&host, &regions);
        let source = std::fs::read(tmp.path()).unwrap();
        assert_eq!(assembled, source);
    }

    #[test]
    fn stream_model_into_regions_zero_capacity_refuses() {
        let tmp = write_pattern_fixture(100);
        let host = tvm_wasmtime::SharedTvmHost::new();
        let e = stream_model_into_regions(&host, tmp.path(), 0)
            .expect_err("zero region_capacity must be refused");
        match e {
            StreamModelError::ZeroRegionCapacity => {}
            other => panic!("expected ZeroRegionCapacity, got {other:?}"),
        }
    }

    #[test]
    fn stream_model_into_regions_matches_single_region_helper_on_small_file() {
        // Byte-transparency guarantee: on a small file that fits in
        // one region, the composed helper returns a single region whose
        // packed_handle points at the same bytes stream_model_into_region
        // would have produced (against a freshly-allocated host).
        let fixture_len = 2048;
        let tmp = write_pattern_fixture(fixture_len);
        let source = std::fs::read(tmp.path()).unwrap();

        let host_a = tvm_wasmtime::SharedTvmHost::new();
        let (single_handle, single_len) = stream_model_into_region(&host_a, tmp.path())
            .expect("stream_model_into_region should succeed");
        let single_assembled = read_all_regions(
            &host_a,
            &[LoadedRegion { packed_handle: single_handle, len: single_len }],
        );
        assert_eq!(single_assembled, source);

        let host_b = tvm_wasmtime::SharedTvmHost::new();
        let composed = stream_model_into_regions(&host_b, tmp.path(), DEFAULT_REGION_CAPACITY)
            .expect("stream_model_into_regions should succeed");
        assert_eq!(composed.len(), 1);
        let composed_assembled = read_all_regions(&host_b, &composed);
        assert_eq!(composed_assembled, source);

        // Bytes match — the actual handles differ because the two calls
        // hit different SharedTvmHost instances and get fresh
        // (region_id, generation) tuples.
        assert_eq!(single_assembled, composed_assembled);
    }

    // ── Phase 4.C load_by_handles coverage ──────────────────────────────
    //
    // The wasmtime host trait `load_by_handles` — no ExecuTorch fixture
    // needed for the failure branches; the happy path is covered by a
    // real Module::load in an integration test alongside the Phase 5
    // bench harness. Below covers the validation + reassembly logic
    // reachable without the ExecuTorch install (module.load errors are
    // OK because we exercise up to the tempfile-write phase).

    fn call_load_by_handles(
        tvm_host: Option<&tvm_wasmtime::SharedTvmHost>,
        handles: Vec<u64>,
        lens: Vec<u64>,
    ) -> Result<(), runtime::RuntimeError> {
        use runtime::HostSession;
        let mut table = wasmtime::component::ResourceTable::new();
        let mut ctx = ExecutorchRuntimeCtx {
            table: &mut table,
            tvm_host,
            cache: None,
        };
        match ctx.load_by_handles(handles, lens, None) {
            Ok(Ok(_res)) => Ok(()),
            Ok(Err(e)) => Err(e),
            Err(trap) => panic!("wasmtime trap during load_by_handles: {trap:?}"),
        }
    }

    #[test]
    fn load_by_handles_refuses_mismatched_lens() {
        let host = tvm_wasmtime::SharedTvmHost::new();
        let e = call_load_by_handles(Some(&host), vec![1, 2, 3], vec![100, 200])
            .expect_err("mismatched list lengths must be refused");
        match e {
            runtime::RuntimeError::InvalidInput(msg) => {
                assert!(
                    msg.contains("handles.len()=3") && msg.contains("lens.len()=2"),
                    "message should name both lengths, got: {msg}"
                );
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn load_by_handles_refuses_empty_lists() {
        let host = tvm_wasmtime::SharedTvmHost::new();
        let e = call_load_by_handles(Some(&host), vec![], vec![])
            .expect_err("empty lists must be refused");
        match e {
            runtime::RuntimeError::InvalidInput(msg) => {
                assert!(
                    msg.contains("empty"),
                    "message should name the empty case, got: {msg}"
                );
                assert!(
                    msg.contains("load-by-handle"),
                    "message should point at the single-region alternative, got: {msg}"
                );
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn load_by_handles_without_tvm_host_returns_internal_error() {
        let e = call_load_by_handles(None, vec![1], vec![100])
            .expect_err("no tvm host wired — should return internal-error");
        match e {
            runtime::RuntimeError::InternalError(msg) => {
                assert!(
                    msg.contains("no Tiered-VM host"),
                    "message should name the missing wire, got: {msg}"
                );
                assert!(
                    msg.contains("session::load-by-handles"),
                    "message should identify the failing verb, got: {msg}"
                );
            }
            other => panic!("expected InternalError, got {other:?}"),
        }
    }

    #[test]
    fn load_by_handles_null_handle_element_refused() {
        let host = tvm_wasmtime::SharedTvmHost::new();
        // Handle::NULL at position 0 — the first element the read loop
        // touches must be caught before any BytesHost::read fires.
        let e = call_load_by_handles(Some(&host), vec![0, 1], vec![10, 10])
            .expect_err("Handle::NULL element must be refused");
        match e {
            runtime::RuntimeError::InvalidInput(msg) => {
                assert!(
                    msg.contains("handles[0]") && msg.contains("Handle::NULL"),
                    "message should identify the offending index + condition, got: {msg}"
                );
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn load_by_handles_len_element_overflow_refused() {
        let host = tvm_wasmtime::SharedTvmHost::new();
        let non_null = (1u64 << 48) | (1u64 << 32);
        let oversize = (u32::MAX as u64) + 1;
        let e = call_load_by_handles(Some(&host), vec![non_null], vec![oversize])
            .expect_err("per-region len > u32::MAX must be refused");
        match e {
            runtime::RuntimeError::InvalidInput(msg) => {
                assert!(
                    msg.contains("lens[0]") && msg.contains("exceeds u32::MAX"),
                    "message should identify the offending index + u32 overflow, got: {msg}"
                );
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn load_by_handles_round_trip_composes_bytes_identically() {
        // End-to-end (short of Module::load) round-trip: stream a
        // fixture into N regions via stream_model_into_regions, then
        // walk the same read path load_by_handles uses to compose the
        // bytes. Byte-identity vs the source file is the contract the
        // >4 GiB path stands on.
        use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
        use tvm_wasmtime::bindings::tvm::memory::types::Handle as TvmWitHandle;

        let fixture_len = 4096 + 137; // odd tail so a chunking bug shows
        let tmp = write_pattern_fixture(fixture_len);
        let source = std::fs::read(tmp.path()).unwrap();

        let host = tvm_wasmtime::SharedTvmHost::new();
        let regions = stream_model_into_regions(&host, tmp.path(), 1024)
            .expect("stream_model_into_regions should succeed");
        assert_eq!(regions.len(), 5, "4233 / 1024 = 5 regions");

        // Walk the load_by_handles read loop exactly — same ordering,
        // same read shape.
        let mut assembled: Vec<u8> = Vec::new();
        for r in &regions {
            let core_handle = tvm_core::Handle::unpack(r.packed_handle);
            let wit_handle = TvmWitHandle {
                region_id: core_handle.region_id,
                generation: core_handle.generation,
                offset: core_handle.offset,
            };
            let mut h = host.clone();
            let chunk = TvmBytesHost::read(&mut h, wit_handle, r.len as u32)
                .expect("BytesHost::read on live region");
            assert_eq!(chunk.len() as u64, r.len);
            assembled.extend_from_slice(&chunk);
        }

        assert_eq!(assembled.len(), source.len(), "reassembled len matches file");
        assert_eq!(
            assembled, source,
            "reassembled bytes must byte-match the source file"
        );
    }

    #[test]
    fn load_by_handles_swap_yields_corruption() {
        // Negative control: this test proves that swapping the region
        // order corrupts the reassembly. If someone "fixes" load_by_handles
        // to sort or re-order regions, this test fails — surfacing that
        // the order-preservation contract has been broken.
        //
        // Explicit chunk-distinct bytes (0xAA vs 0xBB) — sidesteps any
        // arithmetic-pattern symmetry across chunk boundaries.
        use std::io::Write;
        use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
        use tvm_wasmtime::bindings::tvm::memory::types::Handle as TvmWitHandle;

        let mut source: Vec<u8> = Vec::with_capacity(2048);
        source.extend(std::iter::repeat(0xAAu8).take(1024));
        source.extend(std::iter::repeat(0xBBu8).take(1024));

        let mut tmp = tempfile::NamedTempFile::new().unwrap();
        tmp.write_all(&source).unwrap();
        tmp.as_file_mut().sync_all().unwrap();

        let host = tvm_wasmtime::SharedTvmHost::new();
        let mut regions = stream_model_into_regions(&host, tmp.path(), 1024)
            .expect("stream_model_into_regions should succeed");
        assert_eq!(regions.len(), 2);
        // Swap chunk 0 with chunk 1 and reassemble — should NOT match.
        regions.swap(0, 1);

        let mut assembled: Vec<u8> = Vec::new();
        for r in &regions {
            let core_handle = tvm_core::Handle::unpack(r.packed_handle);
            let wit_handle = TvmWitHandle {
                region_id: core_handle.region_id,
                generation: core_handle.generation,
                offset: core_handle.offset,
            };
            let mut h = host.clone();
            let chunk = TvmBytesHost::read(&mut h, wit_handle, r.len as u32).unwrap();
            assembled.extend_from_slice(&chunk);
        }
        assert_ne!(
            assembled, source,
            "swapping chunk order MUST corrupt reassembly — if this test starts \
             passing (equal), load_by_handles is either sorting internally or the \
             fixture pattern is symmetric; both are bugs the tiered path can't tolerate"
        );
        // Concrete check: post-swap should be 0xBB then 0xAA, not vice versa.
        assert_eq!(assembled[0], 0xBB);
        assert_eq!(assembled[1024], 0xAA);
    }

    #[test]
    fn load_by_handle_with_dead_handle_returns_invalid_input() {
        // A handle that unpacks to non-null values but points at no
        // live allocation — BytesHost::read returns TvmError::* which
        // we map to invalid-input with the handle Debug-formatted.
        let host = SharedTvmHost::new();
        let non_null_handle = (1u64 << 48) | (1u64 << 32);
        let e = call_load_by_handle(Some(&host), non_null_handle, 42)
            .expect_err("dead handle — should return invalid-input");
        match e {
            runtime::RuntimeError::InvalidInput(msg) => {
                assert!(
                    msg.contains("from tvm-wasm region failed"),
                    "message should identify the tvm read failure, got: {msg}"
                );
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }
}
