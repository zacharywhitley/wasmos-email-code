//! Native host impl of the WIT
//! `tegmentum:compression-algorithm/compression-provider` import (Track 2).
//!
//! Uses `lz4_flex::compress_prepend_size` / `decompress_size_prepended` —
//! the exact format ZeroFS's historical wasm branch has been writing.
//! Serving the WIT import with lz4_flex on the host side means an already-
//! populated store keeps roundtripping without a format migration.
//!
//! Migrated 2026-09-28 from wasmtime `ResourceTable`-backed state to
//! wasmos consumer-state indexed by resource handle. Per-instance state
//! (compressor level, decompressor cursor placeholder) lives in
//! `HostState::compressors` / `HostState::decompressors`.

use wasmos_runtime_api::{HostCallContext, Resource, RuntimeError, RuntimeResult};

use crate::bindings::{
    AlgorithmInfo, Capabilities, CompressionProviderErrorCode as ErrorCode, Compressor, DataType,
    Decompressor, PerformanceProfile, UseCase,
};
use crate::bindings::tegmentum::compression_algorithm::compression_provider::Host;
use crate::state::{CompressorHandleState, DecompressorHandleState, HostState};
use crate::stats::ObjectStoreObserver;

/// Compression provider bound to a specific consumer-state type. `O` picks
/// the observer variant (`NoopObserver` for demo/host, `AtomicStatsObserver`
/// for bench).
pub struct CompressionProvider<O: ObjectStoreObserver> {
    _marker: std::marker::PhantomData<fn() -> O>,
}

impl<O: ObjectStoreObserver> CompressionProvider<O> {
    pub fn new() -> Self {
        Self { _marker: std::marker::PhantomData }
    }
}

impl<O: ObjectStoreObserver> Default for CompressionProvider<O> {
    fn default() -> Self {
        Self::new()
    }
}

fn state<'a, O: ObjectStoreObserver + 'static>(
    ctx: &'a mut HostCallContext<'_>,
) -> RuntimeResult<&'a mut HostState<O>> {
    ctx.consumer_state::<HostState<O>>()
        .ok_or_else(|| RuntimeError::msg("compression: consumer_state missing HostState<O>"))
}

#[wasmos_runtime_api::async_trait]
impl<O: ObjectStoreObserver + 'static> Host for CompressionProvider<O> {
    async fn compressor_new(
        &self,
        ctx: &mut HostCallContext<'_>,
        level: u8,
    ) -> RuntimeResult<Resource<Compressor>> {
        let st = state::<O>(ctx)?;
        let id = st.alloc_handle();
        st.compressors.insert(id, CompressorHandleState { level });
        Ok(Resource::<Compressor>::from_raw(id, true))
    }

    async fn compressor_compress(
        &self,
        ctx: &mut HostCallContext<'_>,
        handle: Resource<Compressor>,
        input: Vec<u8>,
    ) -> RuntimeResult<Result<Vec<u8>, ErrorCode>> {
        let handle_id = handle.handle();
        let st = state::<O>(ctx)?;
        if st.compressors.contains_key(&handle_id) {
            Ok(Ok(lz4_flex::compress_prepend_size(&input)))
        } else {
            Ok(Err(ErrorCode::CompressionFailed))
        }
    }

    async fn compressor_compress_chunk(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Compressor>,
        _input: Vec<u8>,
        _is_final: bool,
    ) -> RuntimeResult<Result<Vec<u8>, ErrorCode>> {
        Ok(Err(ErrorCode::CompressionFailed))
    }

    async fn compressor_reset(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Compressor>,
    ) -> RuntimeResult<()> {
        Ok(())
    }

    async fn decompressor_new(
        &self,
        ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Resource<Decompressor>> {
        let st = state::<O>(ctx)?;
        let id = st.alloc_handle();
        st.decompressors.insert(id, DecompressorHandleState);
        Ok(Resource::<Decompressor>::from_raw(id, true))
    }

    async fn decompressor_decompress(
        &self,
        ctx: &mut HostCallContext<'_>,
        handle: Resource<Decompressor>,
        input: Vec<u8>,
    ) -> RuntimeResult<Result<Vec<u8>, ErrorCode>> {
        let handle_id = handle.handle();
        let st = state::<O>(ctx)?;
        if st.decompressors.contains_key(&handle_id) {
            Ok(lz4_flex::decompress_size_prepended(&input).map_err(|_| ErrorCode::CorruptedData))
        } else {
            Ok(Err(ErrorCode::DecompressionFailed))
        }
    }

    async fn decompressor_decompress_chunk(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Decompressor>,
        _input: Vec<u8>,
        _is_final: bool,
    ) -> RuntimeResult<Result<Vec<u8>, ErrorCode>> {
        Ok(Err(ErrorCode::DecompressionFailed))
    }

    async fn decompressor_reset(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Decompressor>,
    ) -> RuntimeResult<()> {
        Ok(())
    }

    async fn get_info(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<AlgorithmInfo> {
        Ok(AlgorithmInfo {
            name: "lz4".to_string(),
            version: "0.11".to_string(),
            min_level: 0,
            max_level: 9,
            default_level: 3,
            supports_streaming: false,
        })
    }

    async fn get_performance_profile(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<PerformanceProfile> {
        Ok(PerformanceProfile {
            compression_speed: 10,
            decompression_speed: 10,
            compression_ratio: 3,
            compression_memory_kb: 64,
            decompression_memory_kb: 16,
        })
    }

    async fn get_capabilities(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Capabilities> {
        Ok(Capabilities {
            supports_dictionary: false,
            supports_parallel: false,
            optimal_block_size: 65_536,
            use_cases: vec![UseCase::RealTimeStreaming, UseCase::GeneralPurpose],
            best_for_data_types: vec![DataType::Executable, DataType::Repetitive],
        })
    }
}
