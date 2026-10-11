//! Deterministic PRNG conformance surface — closes open
//! question #1 from `docs/spec/cognition-inference-continuity.md` §15.
//!
//! The design flagged PRNG portability as needing an assertion
//! under CI on both wasm targets (V8 wasm + wasmtime wasm)
//! before Phase 0 could ship confident cross-host determinism.
//! Same-seed handoff is only sound if the destination's PRNG
//! produces byte-identical output for the same seed + same
//! draw count as the source.
//!
//! This module ships the reference implementation of the PRNG
//! the seeded conformance engine uses, plus a hardcoded
//! reference vector for a known seed. A destination host that
//! passes the reference test is confirmed to produce
//! bit-identical PRNG output for at least this seed — a real
//! adapter's own PRNG is checked separately via its own
//! conformance suite.
//!
//! # Why splitmix64
//!
//! - Simple: ~5 arithmetic ops per draw, no lookup tables, no
//!   floating point. `u64::wrapping_*` and `>>` are exact-value
//!   operations under the WebAssembly spec, so V8's wasm and
//!   wasmtime's wasm produce identical bit patterns for the
//!   same input.
//! - Public domain reference — the constants are the
//!   Vigna splitmix64 primes.
//! - Not cryptographic — sampling doesn't need that.
//!
//! Real engines (llama.cpp's PRNG, TVM's PRNG, ...) implement
//! their own algorithm; each ships its own conformance test
//! alongside its Session::snapshot / restore path. This module
//! provides the substrate-owned baseline that the seeded mock
//! engine in `tests/determinism.rs` relies on.

/// The splitmix64 step — pure `u64` arithmetic, exact under
/// the WebAssembly spec.
///
/// Reference: Sebastiano Vigna, "Further scramblings of Marsaglia's
/// xorshift generators" (2014). This is the mixing function used
/// as the terminal step of splitmix64.
#[inline]
pub fn splitmix64_step(state: u64) -> u64 {
    let mut x = state;
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58476D1CE4E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D049BB133111EB);
    x ^= x >> 31;
    x
}

/// The seeded engine's per-token derivation — same as
/// `next_tok` in `tests/determinism.rs` and
/// `tests/http_handoff.rs`, lifted here so the reference
/// vector can be computed against the same code path.
///
/// Draws one 16-bit token id from `(seed, position, prompt_hash)`.
#[inline]
pub fn seeded_next_token(seed: u64, position: u64, prompt_hash: u64) -> u32 {
    let x = seed
        .wrapping_add(position.wrapping_mul(0x9E3779B97F4A7C15))
        .wrapping_add(prompt_hash.wrapping_mul(0xBF58476D1CE4E5B9));
    let scrambled = splitmix64_step(x);
    (scrambled & 0xFFFF) as u32
}

/// FNV-1a 64-bit — same shape as the seeded engine uses for
/// prompt-hash derivation. Pure `u8` XOR + `u64::wrapping_mul`
/// so it's WebAssembly-exact too.
#[inline]
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF29CE484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001B3);
    }
    h
}

/// The seed / prompt-hash / draw-count triple the reference
/// vector below was computed against. Kept public so
/// conformance tests in other crates can reference it.
pub const REFERENCE_SEED: u64 = 0xC0DE_CAFE_1234_5678;
pub const REFERENCE_PROMPT_HASH: u64 = 0xDEAD_BEEF_F00D_FACE;
pub const REFERENCE_DRAW_COUNT: usize = 16;

/// Hardcoded byte-identical output of
/// `seeded_next_token(REFERENCE_SEED, 0..REFERENCE_DRAW_COUNT,
/// REFERENCE_PROMPT_HASH)`.
///
/// A host that produces this exact sequence from the code above
/// is confirmed portable for at least the substrate-owned PRNG.
/// A real engine adapter's own PRNG is checked separately via
/// its own conformance suite.
///
/// The reference values are computed via
/// `seeded_next_token(REFERENCE_SEED, i, REFERENCE_PROMPT_HASH)`
/// for `i in 0..REFERENCE_DRAW_COUNT` and pinned here. The
/// `regenerate_reference_vector` helper below prints them so a
/// future edit that intentionally changes the PRNG can refresh
/// this table.
///
/// Frozen 2026-09-07.
pub const REFERENCE_TOKENS: [u32; REFERENCE_DRAW_COUNT] = [
    0x91ED, 0x8747, 0xA0BD, 0x1352, 0xFCC7, 0x78D3, 0x675C, 0xD506,
    0x22B6, 0x5FB8, 0xCACE, 0x8FB8, 0xAAE8, 0xDC87, 0xEA94, 0x7840,
];

/// Print the reference-vector table so a maintainer can refresh
/// `REFERENCE_TOKENS` after a deliberate PRNG change. Not called
/// from any test — run manually via `cargo run --example
/// regenerate_prng_reference` when the mock engine's PRNG
/// changes.
///
/// The function itself is portable — it emits the same bytes
/// on any host that implements `u64::wrapping_mul` correctly.
pub fn regenerate_reference_vector() -> Vec<u32> {
    (0..REFERENCE_DRAW_COUNT as u64)
        .map(|i| seeded_next_token(REFERENCE_SEED, i, REFERENCE_PROMPT_HASH))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_vector_matches_pinned_bytes() {
        // The load-bearing test — closes design open question #1.
        //
        // Every host that runs this test asserts the substrate's
        // splitmix64 + seeded_next_token compose the same 16
        // token ids for the pinned (seed, prompt_hash) tuple.
        //
        // If this test ever fails on a specific wasm target
        // that native passes on, the ContinuityEnvelope for
        // that host is NOT safe to hand off across the target
        // boundary — the substrate has to escalate to
        // engine-independent sample-material projection (an
        // open follow-up on top of Phase 3).
        let actual = regenerate_reference_vector();
        assert_eq!(
            actual, REFERENCE_TOKENS,
            "PRNG reference-vector drift — either the substrate PRNG changed \
             (refresh REFERENCE_TOKENS) or the host's u64 arithmetic diverges \
             from the WebAssembly spec"
        );
    }

    #[test]
    fn splitmix64_is_bijective_for_pinned_inputs() {
        // Sanity — the mixing step should never map two
        // adjacent inputs to the same output. Not a hard
        // portability check; catches gross transcription
        // errors in the constants above.
        for i in 0u64..1024 {
            let a = splitmix64_step(i);
            let b = splitmix64_step(i + 1);
            assert_ne!(a, b, "splitmix64 collision at {i}");
        }
    }

    #[test]
    fn seeded_next_token_is_position_sensitive() {
        // Different positions produce different tokens under
        // the same seed + prompt_hash. Not a portability
        // check per se — a broken PRNG that always returned
        // 42 would still be "portable" but useless.
        let a = seeded_next_token(REFERENCE_SEED, 0, REFERENCE_PROMPT_HASH);
        let b = seeded_next_token(REFERENCE_SEED, 1, REFERENCE_PROMPT_HASH);
        assert_ne!(a, b);
    }

    #[test]
    fn fnv1a64_matches_reference_vector() {
        // Well-known FNV-1a vector: hash of the empty string
        // is the offset basis; hash of "a" is a known constant.
        assert_eq!(fnv1a64(b""), 0xCBF29CE484222325);
        assert_eq!(fnv1a64(b"a"), 0xAF63DC4C8601EC8C);
        assert_eq!(fnv1a64(b"foobar"), 0x85944171F73967E8);
    }

    #[test]
    fn seed_variation_produces_distinct_streams() {
        // Two different seeds MUST produce a different first
        // token — sanity that seed actually threads through
        // to the output.
        let a = seeded_next_token(1, 0, REFERENCE_PROMPT_HASH);
        let b = seeded_next_token(2, 0, REFERENCE_PROMPT_HASH);
        assert_ne!(a, b);
    }

    #[test]
    fn prompt_hash_variation_produces_distinct_streams() {
        // Different prompts, same seed + position → different
        // first token.
        let a = seeded_next_token(REFERENCE_SEED, 0, 1);
        let b = seeded_next_token(REFERENCE_SEED, 0, 2);
        assert_ne!(a, b);
    }
}
