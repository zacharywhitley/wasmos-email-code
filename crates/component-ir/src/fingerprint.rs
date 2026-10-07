//! Program fingerprint (Phase 17.1).
//!
//! A stable textual fingerprint over a `Program` so caches, convergence
//! detection, and incremental analysis can key off a single value.
//!
//! The fingerprint is the deterministic printer output. Phase 11
//! replaces this with a true content-addressed hash once a solver cache
//! actually ships.

use crate::program::Program;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint(String);

impl Fingerprint {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn hex(&self) -> String {
        let mut sum: u64 = 1469598103934665603;
        for b in self.0.as_bytes() {
            sum ^= *b as u64;
            sum = sum.wrapping_mul(1099511628211);
        }
        format!("{:016x}", sum)
    }
}

pub fn fingerprint(program: &Program) -> Fingerprint {
    let text = crate::print::Printer::new(program).render();
    Fingerprint(text)
}
