//! Shared helpers for the criterion benchmarks in `benches/`.
//!
//! # Scope
//!
//! Nothing in this crate ships to production. The library surface
//! exists so the benchmark files can share:
//!
//! * A stable **workload generator** for map keys, values, and text
//!   payloads — no benchmark should be paying setup-time
//!   randomness costs and no two benchmarks should be measuring
//!   different string distributions by accident.
//! * A **document-id generator** — every provider enforces the
//!   design §12.5 "one handle per (instance, document-id)" rule via
//!   an internal registry, so two consecutive iterations on the
//!   same provider must not reuse the same id.
//!
//! Provider construction lives inside each benchmark file — every
//! provider crate has its own `new()` and its own set of
//! sub-caps, and abstracting over that in one place would force a
//! lossy lowest-common-denominator layer the benches then have to
//! work around anyway.
//!
//! # Fairness notes
//!
//! Where two providers disagree on what "the same op" means, the
//! per-benchmark file documents the choice at the point of use so
//! the criterion report and the source stay side-by-side. Two
//! notable cases:
//!
//! * **Automerge's counter is `i64`; Loro's is `f64`.** The
//!   `counter_increment` group increments both by `1` — the
//!   integer/float distinction never surfaces below `2^53`, the
//!   range the bench sits in.
//! * **crdts is state-based.** Its `export_state` / `apply_delta`
//!   pair transfers the whole document on every sync; the other
//!   three send op-based deltas. This is documented in the
//!   `sync` benchmark file and shows up as a large constant-factor
//!   gap in the reports, not as a bug.

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicU64, Ordering};

use wasmos_crdt_types::Value;

/// Monotonic counter feeding [`fresh_document_id`]. `AtomicU64` so
/// concurrent criterion iterations (measurement + warmup phases run
/// on the same thread today, but the pattern is safe if that
/// changes) never collide.
static NEXT_DOC_SEQ: AtomicU64 = AtomicU64::new(0);

/// A doc-id no other iteration in this process has used. The
/// provider crates all key their open-doc registry by string, so a
/// monotonic suffix is enough to keep every `open` call independent
/// even inside a tight criterion sample loop.
#[must_use]
pub fn fresh_document_id(tag: &str) -> String {
    let n = NEXT_DOC_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("bench-{tag}-{n}")
}

/// Deterministic key for the `i`-th map entry. Fixed-width so every
/// key sorts and hashes predictably across runs and no benchmark
/// ends up measuring `String::push_str` reallocation noise instead
/// of the CRDT op.
#[must_use]
pub fn map_key(i: usize) -> String {
    format!("k-{i:08}")
}

/// Deterministic value for the `i`-th map entry. Boxed into a
/// [`Value::S64`] so the payload path is identical across every
/// provider (map-of-strings would exercise slightly different
/// interior alloc patterns per provider — a scalar keeps the
/// comparison honest).
#[must_use]
pub fn map_value(i: usize) -> Value {
    // `as i64` is intentional; the bench range never overflows.
    #[allow(clippy::cast_possible_wrap)]
    Value::S64(i as i64)
}

/// A fixed 10-character ASCII chunk to splice into a text document.
/// Kept ASCII so every provider's internal byte / char accounting
/// (see the yrs `OffsetKind` note in that crate's docs) collapses
/// to the same length in every reasonable unit.
pub const TEXT_CHUNK: &str = "abcdefghij";

/// A cheap linear-congruential-style pseudo-random `usize` in
/// `[0, bound)`. Uses [`std::hash`] over the seed rather than
/// pulling in `rand` for what is a one-line convenience — the
/// map-read benchmark just needs *some* stable non-sequential
/// probe order.
#[must_use]
pub fn pseudo_random_index(seed: u64, bound: usize) -> usize {
    // Splitmix64 finaliser — cheap, well-distributed, no external
    // dep. `bound` cannot be zero (map-read benches populate first).
    let mut x = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    // `usize` is at least 32 bits on every platform we care about;
    // truncating a u64 is fine, and the modulo bias at bench
    // populations (10k) is far below the noise floor.
    #[allow(clippy::cast_possible_truncation)]
    let v = x as usize;
    v % bound
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_document_id_is_monotonic() {
        let a = fresh_document_id("t");
        let b = fresh_document_id("t");
        assert_ne!(a, b);
    }

    #[test]
    fn map_key_is_deterministic_and_ordered() {
        assert_eq!(map_key(0), "k-00000000");
        assert_eq!(map_key(1), "k-00000001");
        assert!(map_key(0) < map_key(1));
    }

    #[test]
    fn pseudo_random_index_stays_in_bounds() {
        for seed in 0..100 {
            assert!(pseudo_random_index(seed, 10) < 10);
        }
    }
}
