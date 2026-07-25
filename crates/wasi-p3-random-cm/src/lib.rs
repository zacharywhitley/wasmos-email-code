//! Componentized `wasi:random@0.3` implemented on top of
//! `wasip2:host/primitives`.
//!
//! Three interfaces exported (random, insecure, insecure-seed). All
//! sync — wasip3 preserves sync for the random surface. Insecure
//! bounces to CSPRNG the same way wasi-p3-random does; when a
//! PRNG-derivation impl lands, only the impl bodies change here.

// See wasi-p2-random-cm/src/lib.rs for the rationale on this
// crate-level allow set — silences wit-bindgen's generated tree.
#![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "adapter",
        path: "wit",
        generate_all,
    });

    use exports::wasi::random::insecure::Guest as InsecureGuest;
    use exports::wasi::random::insecure_seed::Guest as InsecureSeedGuest;
    use exports::wasi::random::random::Guest as RandomGuest;
    use wasip2::host::primitives as host;

    pub(super) struct Component;

    fn fill_random(len: u64) -> Vec<u8> {
        // Clamp per chunk to u32 — the host primitive takes u32.
        let mut remaining = len;
        let mut out: Vec<u8> = Vec::new();
        while remaining > 0 {
            let chunk_u32 = remaining.min(u32::MAX as u64) as u32;
            let mut chunk = host::random_get_bytes(chunk_u32);
            out.append(&mut chunk);
            remaining -= chunk_u32 as u64;
        }
        out
    }

    fn random_u64() -> u64 {
        let buf = host::random_get_bytes(8);
        let mut out = [0u8; 8];
        for (i, b) in buf.iter().take(8).enumerate() {
            out[i] = *b;
        }
        u64::from_le_bytes(out)
    }

    impl RandomGuest for Component {
        fn get_random_bytes(len: u64) -> Vec<u8> {
            fill_random(len)
        }

        fn get_random_u64() -> u64 {
            random_u64()
        }
    }

    impl InsecureGuest for Component {
        fn get_insecure_random_bytes(len: u64) -> Vec<u8> {
            // Bounces to CSPRNG for now; when a PRNG derivation lands,
            // swap the body without changing the export shape.
            fill_random(len)
        }

        fn get_insecure_random_u64() -> u64 {
            random_u64()
        }
    }

    impl InsecureSeedGuest for Component {
        fn get_insecure_seed() -> (u64, u64) {
            (random_u64(), random_u64())
        }
    }

    export!(Component);
}
