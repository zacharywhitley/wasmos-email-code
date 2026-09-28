//! No-op `compression-dispatcher` provider. Arrow IPC decoding never invokes
//! compression, so this declares no algorithms available; `store` (pass-through)
//! is honored and every real codec declines. Exists only to satisfy arrow-wasm's
//! sole non-WASI import so it `wac`-composes into a WASI-only graph.

mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "stub",
        generate_all,
    });
}

use bindings::exports::tegmentum::compression_multiplexer::compression_dispatcher::{
    Algorithm, Guest, GuestCompressor, GuestDecompressor,
};

struct Component;

pub struct Compressor {
    algo: Algorithm,
}
pub struct Decompressor {
    algo: Algorithm,
}

impl Guest for Component {
    type Compressor = Compressor;
    type Decompressor = Decompressor;

    fn supported_algorithms() -> Vec<Algorithm> {
        Vec::new()
    }
    fn algorithm_info(_algo: Algorithm) -> Option<String> {
        None
    }
}

impl GuestCompressor for Compressor {
    fn new(algo: Algorithm, _level: u8) -> Self {
        Compressor { algo }
    }
    fn compress(&self, input: Vec<u8>) -> Result<Vec<u8>, String> {
        match self.algo {
            Algorithm::Store => Ok(input),
            _ => Err("compression algorithm unavailable in stub".to_string()),
        }
    }
}

impl GuestDecompressor for Decompressor {
    fn new(algo: Algorithm) -> Self {
        Decompressor { algo }
    }
    fn decompress(&self, input: Vec<u8>) -> Result<Vec<u8>, String> {
        match self.algo {
            Algorithm::Store => Ok(input),
            _ => Err("decompression algorithm unavailable in stub".to_string()),
        }
    }
}

bindings::export!(Component with_types_in bindings);
