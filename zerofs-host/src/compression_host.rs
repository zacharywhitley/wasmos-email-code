//! Native host impl of the WIT
//! `tegmentum:compression-algorithm/compression-provider` import (Track 2).
//!
//! Uses `lz4_flex::compress_prepend_size` / `decompress_size_prepended` --
//! the exact format ZeroFS's historical wasm branch has been writing (it
//! silently falls back to lz4 when zstd is requested on wasm). Serving the
//! WIT import with lz4_flex on the host side means an already-populated
//! store keeps roundtripping without a format migration.
//!
//! The `compressor` / `decompressor` WIT resources are mapped (via the
//! `bindgen!` `with:` clause in `bindings.rs`) to the state types declared
//! below, which land directly in the `wasmtime::component::ResourceTable`.

use wasmtime::component::Resource;

use crate::bindings::tegmentum::compression_algorithm::compression_provider::{
    AlgorithmInfo, DataType, ErrorCode, Host as CompressionProviderHost, HostCompressor,
    HostDecompressor, OptionDescriptor, OptionValue, PerformanceProfile, UseCase,
};
use crate::state::HostState;
use crate::stats::ObjectStoreObserver;

pub struct HostCompressorState {
    #[allow(dead_code)] // reserved for level-aware backends
    pub level: u8,
}
pub struct HostDecompressorState;

impl<O: ObjectStoreObserver> CompressionProviderHost for HostState<O> {
    async fn get_info(&mut self) -> AlgorithmInfo {
        AlgorithmInfo {
            name: "lz4".to_string(),
            version: "0.11".to_string(),
            min_level: 0,
            max_level: 9,
            default_level: 3,
            supports_streaming: false,
        }
    }

    async fn get_performance_profile(&mut self) -> PerformanceProfile {
        PerformanceProfile {
            compression_speed: 10,
            decompression_speed: 10,
            compression_ratio: 3,
            compression_memory_kb: 64,
            decompression_memory_kb: 16,
            use_cases: vec![UseCase::RealTime, UseCase::GeneralPurpose],
            best_for_data_types: vec![DataType::Binary],
        }
    }
}

impl<O: ObjectStoreObserver> HostCompressor for HostState<O> {
    async fn new(&mut self, level: u8) -> Resource<HostCompressorState> {
        self.table
            .push(HostCompressorState { level })
            .expect("resource-table push")
    }

    async fn compress(
        &mut self,
        self_: Resource<HostCompressorState>,
        input: Vec<u8>,
    ) -> Result<Vec<u8>, ErrorCode> {
        let _state = self
            .table
            .get(&self_)
            .map_err(|_| ErrorCode::CompressionFailed)?;
        Ok(lz4_flex::compress_prepend_size(&input))
    }

    async fn compress_chunk(
        &mut self,
        _self_: Resource<HostCompressorState>,
        _input: Vec<u8>,
        _is_final: bool,
    ) -> Result<Vec<u8>, ErrorCode> {
        // Streaming not used by the current FrameCodec path (one-shot).
        Err(ErrorCode::CompressionFailed)
    }

    async fn reset(&mut self, _self_: Resource<HostCompressorState>) {}

    async fn set_option(
        &mut self,
        _self_: Resource<HostCompressorState>,
        _key: String,
        _value: OptionValue,
    ) -> Result<(), ErrorCode> {
        Err(ErrorCode::UnsupportedOption)
    }

    async fn get_option(
        &mut self,
        _self_: Resource<HostCompressorState>,
        _key: String,
    ) -> Result<OptionValue, ErrorCode> {
        Err(ErrorCode::UnsupportedOption)
    }

    async fn list_options(
        &mut self,
        _self_: Resource<HostCompressorState>,
    ) -> Vec<OptionDescriptor> {
        Vec::new()
    }

    async fn drop(&mut self, rep: Resource<HostCompressorState>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(Into::into)
    }
}

impl<O: ObjectStoreObserver> HostDecompressor for HostState<O> {
    async fn new(&mut self) -> Resource<HostDecompressorState> {
        self.table
            .push(HostDecompressorState)
            .expect("resource-table push")
    }

    async fn decompress(
        &mut self,
        self_: Resource<HostDecompressorState>,
        input: Vec<u8>,
    ) -> Result<Vec<u8>, ErrorCode> {
        let _state = self
            .table
            .get(&self_)
            .map_err(|_| ErrorCode::DecompressionFailed)?;
        lz4_flex::decompress_size_prepended(&input).map_err(|_| ErrorCode::CorruptedData)
    }

    async fn decompress_chunk(
        &mut self,
        _self_: Resource<HostDecompressorState>,
        _input: Vec<u8>,
        _is_final: bool,
    ) -> Result<Vec<u8>, ErrorCode> {
        Err(ErrorCode::DecompressionFailed)
    }

    async fn reset(&mut self, _self_: Resource<HostDecompressorState>) {}

    async fn set_option(
        &mut self,
        _self_: Resource<HostDecompressorState>,
        _key: String,
        _value: OptionValue,
    ) -> Result<(), ErrorCode> {
        Err(ErrorCode::UnsupportedOption)
    }

    async fn get_option(
        &mut self,
        _self_: Resource<HostDecompressorState>,
        _key: String,
    ) -> Result<OptionValue, ErrorCode> {
        Err(ErrorCode::UnsupportedOption)
    }

    async fn list_options(
        &mut self,
        _self_: Resource<HostDecompressorState>,
    ) -> Vec<OptionDescriptor> {
        Vec::new()
    }

    async fn drop(&mut self, rep: Resource<HostDecompressorState>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(Into::into)
    }
}
