//! Container-trait implementations backed by rust-crdt primitives.
//!
//! Each adapter borrows the underlying CRDT out of the parent
//! [`crate::DocState`] for its lifetime. The trait signatures on
//! [`wasmos_crdt_provider::CrdtDocument`] hand us `&mut self`, and
//! the returned `Box<dyn … + '_>` inherits that borrow, so a plain
//! `&mut PNCounter<u64>` / `&mut Orswot<String, u64>` fits under the
//! lifetime without needing an `Arc<Mutex<…>>` shared-mutability
//! shape.
//!
//! # Path handling
//!
//! rust-crdt has no nested-container model — the only address form
//! is a name at the document root. Path length validation lives in
//! [`crate::root_slot`] and runs before we touch the state.
//!
//! # Value / element types
//!
//! * Counter primitives are integer-typed at the trait level
//!   (`increment: i64`, `decrement: i64`, `value: i64`). rust-crdt's
//!   `PNCounter::inc_many` / `dec_many` want `u64` step counts, so
//!   negative deltas are folded into the opposite direction (same
//!   normalisation the yrs PN-counter adapter uses).
//! * Set elements are `String` at the trait level; the underlying
//!   `Orswot<String, u64>` matches exactly.

use crdts::{CmRDT, Orswot, PNCounter};
use num_bigint::BigInt;

use wasmos_crdt_provider::{CrdtCounter, CrdtSet};
use wasmos_crdt_types::CrdtError;

// --- Counter --------------------------------------------------------

/// `PNCounter<u64>` adapter. Increments and decrements produce ops
/// via `inc_many` / `dec_many` and apply them locally; convergence
/// across peers happens through `merge` on the parent document's
/// `apply_delta` path.
pub(crate) struct CrdtsCounterAdapter<'a> {
    pnc: &'a mut PNCounter<u64>,
    actor: u64,
}

impl<'a> CrdtsCounterAdapter<'a> {
    pub(crate) fn new(pnc: &'a mut PNCounter<u64>, actor: u64) -> Self {
        Self { pnc, actor }
    }
}

impl CrdtCounter for CrdtsCounterAdapter<'_> {
    fn increment(&mut self, by: i64) -> Result<(), CrdtError> {
        // Fold a negative delta into decrement so we never hand a
        // negative step count to `inc_many` (which takes u64).
        if by < 0 {
            return self.decrement(by.saturating_neg());
        }
        // `by >= 0` here — the cast to u64 cannot lose information.
        #[allow(clippy::cast_sign_loss)]
        let steps = by as u64;
        let op = self.pnc.inc_many(self.actor, steps);
        self.pnc.apply(op);
        Ok(())
    }

    fn decrement(&mut self, by: i64) -> Result<(), CrdtError> {
        if by < 0 {
            return self.increment(by.saturating_neg());
        }
        #[allow(clippy::cast_sign_loss)]
        let steps = by as u64;
        let op = self.pnc.dec_many(self.actor, steps);
        self.pnc.apply(op);
        Ok(())
    }

    fn value(&self) -> i64 {
        let big = self.pnc.read();
        bigint_to_i64_saturating(&big)
    }
}

/// Convert a `BigInt` to `i64`, saturating on overflow rather than
/// panicking. rust-crdt's `PNCounter::read` returns `BigInt` because
/// summing per-peer `u64` positive and negative accumulators can
/// exceed `i64::MAX` in adversarial cases; the trait's `i64` return
/// clamps that at the interface boundary.
fn bigint_to_i64_saturating(big: &BigInt) -> i64 {
    i64::try_from(big).unwrap_or_else(|_| {
        if *big < BigInt::from(0i64) {
            i64::MIN
        } else {
            i64::MAX
        }
    })
}

// --- Set ------------------------------------------------------------

/// `Orswot<String, u64>` adapter. `add` and `rm` need a per-op
/// context derived from the current set clock; we build one inline
/// on each call rather than caching it (the cache would go stale on
/// the very next mutation anyway).
pub(crate) struct CrdtsSetAdapter<'a> {
    orswot: &'a mut Orswot<String, u64>,
    actor: u64,
}

impl<'a> CrdtsSetAdapter<'a> {
    pub(crate) fn new(orswot: &'a mut Orswot<String, u64>, actor: u64) -> Self {
        Self { orswot, actor }
    }
}

impl CrdtSet for CrdtsSetAdapter<'_> {
    fn add(&mut self, element: &str) -> Result<(), CrdtError> {
        let ctx = self.orswot.read_ctx().derive_add_ctx(self.actor);
        let op = self.orswot.add(element.to_string(), ctx);
        self.orswot.apply(op);
        Ok(())
    }

    fn remove(&mut self, element: &str) -> Result<(), CrdtError> {
        // Grab the member's causal history via `contains` — that
        // gives us the per-member rm_clock. Removing an absent
        // member is a no-op (rm_clock is empty, apply_rm does
        // nothing observable).
        let read = self.orswot.contains(&element.to_string());
        let rm_ctx = read.derive_rm_ctx();
        let op = self.orswot.rm(element.to_string(), rm_ctx);
        self.orswot.apply(op);
        Ok(())
    }

    fn contains(&self, element: &str) -> bool {
        self.orswot.contains(&element.to_string()).val
    }

    fn len(&self) -> u32 {
        // `orswot.entries` is `pub(crate)` — no public `.len()`.
        // `iter()` yields one `ReadCtx` per member and its Item is
        // cheap (a couple of clones for the enclosing clocks); the
        // trait contract does not require O(1) `len`, so paying an
        // iteration walk is acceptable at v0.1.
        u32::try_from(self.orswot.iter().count()).unwrap_or(u32::MAX)
    }

    fn elements(&self) -> Vec<String> {
        // `read().val` is a `HashSet<String>` cloned out of the
        // adapter — the trait wants `Vec<String>`, so we materialise
        // and collect. Order is not specified by the trait.
        self.orswot.read().val.into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bigint_saturates_positive_overflow() {
        let big = BigInt::from(i128::MAX);
        assert_eq!(bigint_to_i64_saturating(&big), i64::MAX);
    }

    #[test]
    fn bigint_saturates_negative_overflow() {
        let big = BigInt::from(i128::MIN);
        assert_eq!(bigint_to_i64_saturating(&big), i64::MIN);
    }

    #[test]
    fn bigint_in_range_is_exact() {
        let big = BigInt::from(-42i64);
        assert_eq!(bigint_to_i64_saturating(&big), -42i64);
        let big = BigInt::from(i64::MAX);
        assert_eq!(bigint_to_i64_saturating(&big), i64::MAX);
    }
}
