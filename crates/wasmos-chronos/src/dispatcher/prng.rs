//! SplitMix64 PRNG (dep-free) used for retry-backoff jitter.
//!
//! The dispatcher seeds one of these once at construction, then draws
//! from it under a mutex on every retry-delay computation. Chosen
//! because it needs no crate deps, is deterministic per instance
//! (good for tests), and is more than adequate to break up
//! retry-storm thundering herds; production-grade randomness is a
//! follow-up when the workspace picks a `rand` dep.

#[derive(Debug)]
pub(super) struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub(super) fn new(seed: u64) -> Self {
        Self { state: seed }
    }
    pub(super) fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    #[allow(clippy::cast_precision_loss)]
    pub(super) fn next_f64(&mut self) -> f64 {
        (self.next_u64() as f64) / (u64::MAX as f64)
    }
}
