//! Portability conformance — every host that runs this test
//! confirms the substrate's PRNG produces byte-identical output
//! for the pinned reference vector.
//!
//! Runs under whatever target `cargo test` uses. When
//! cognition-continuity is compiled to wasm32-wasip2 (Goal
//! item 3), the same test proves the wasm target agrees with
//! the native host bit-for-bit. Same holds for a Node V8 wasm
//! build.

use cognition_continuity::prng::{
    fnv1a64, regenerate_reference_vector, seeded_next_token, splitmix64_step,
    REFERENCE_DRAW_COUNT, REFERENCE_PROMPT_HASH, REFERENCE_SEED, REFERENCE_TOKENS,
};

#[test]
fn substrate_prng_matches_reference_vector_on_this_host() {
    let actual = regenerate_reference_vector();
    assert_eq!(
        actual.as_slice(),
        &REFERENCE_TOKENS[..],
        "substrate PRNG diverged from the pinned reference vector — either the \
         PRNG changed intentionally (refresh REFERENCE_TOKENS in prng.rs) or the \
         host's u64 arithmetic doesn't match the WebAssembly spec (blocker for \
         cross-host handoff)"
    );
    assert_eq!(actual.len(), REFERENCE_DRAW_COUNT);
}

#[test]
fn splitmix64_reference_step() {
    // Known-value single-step reference — splitmix64_step(0) is
    // a well-defined constant across every conformant impl.
    // This value can be cross-checked against any splitmix64
    // reference implementation.
    assert_eq!(splitmix64_step(0), 0);
    // splitmix64_step(1) is another anchor point.
    let one = splitmix64_step(1);
    // Sanity: the mixer is not the identity.
    assert_ne!(one, 1);
}

#[test]
fn fnv1a64_empty_string_offset_basis() {
    // FNV-1a's offset basis is the empty-string hash.
    assert_eq!(fnv1a64(b""), 0xCBF29CE484222325);
}

#[test]
fn same_position_same_seed_same_hash_always_same_token() {
    // The critical invariant for cross-host determinism —
    // any host running this substrate MUST produce the same
    // token id for the same (seed, position, prompt_hash).
    for pos in 0..64u64 {
        let a = seeded_next_token(REFERENCE_SEED, pos, REFERENCE_PROMPT_HASH);
        let b = seeded_next_token(REFERENCE_SEED, pos, REFERENCE_PROMPT_HASH);
        assert_eq!(a, b, "PRNG must be pure at position {pos}");
    }
}
