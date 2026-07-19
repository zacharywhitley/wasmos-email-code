//! Category-byte assignments used to seed every fixture generator's
//! deterministic Ed25519 seed and to name every fixture's on-disk
//! subdirectory.
//!
//! Adding a new category is a one-liner here; removing one requires the
//! runner + generators to stop consuming the old slug.

/// Verify-decision fixtures (`verify/`).
pub const VERIFY: u8 = 0x01;
/// Signature-algorithm fixtures (`signatures/`).
pub const SIGNATURES: u8 = 0x02;
/// Multi-signer fixtures (`multi_signer/`).
pub const MULTI_SIGNER: u8 = 0x03;
/// Delegation-shape fixtures (`delegation/`).
pub const DELEGATION: u8 = 0x04;
/// Timing / lifetime fixtures (`timing/`).
pub const TIMING: u8 = 0x05;
/// Phase 6 produce-guest fixtures (`phase6_produce/`).
pub const PHASE6_PRODUCE: u8 = 0x06;
/// Phase 6 explain-guest fixtures (`phase6_explain/`).
pub const PHASE6_EXPLAIN: u8 = 0x07;
/// Phase 6 delegate-guest fixtures (`phase6_delegate/`).
pub const PHASE6_DELEGATE: u8 = 0x08;
/// Phase 6 authorize-guest fixtures (`phase6_authorize/`).
pub const PHASE6_AUTHORIZE: u8 = 0x09;
/// Grant-shape fixtures (`grants/`).
pub const GRANTS: u8 = 0x0a;
/// Constraint-shape fixtures (`constraints/`).
pub const CONSTRAINTS: u8 = 0x0b;
/// Attribute-shape fixtures (`attributes/`).
pub const ATTRIBUTES: u8 = 0x0c;
/// Cross-executor parity fixtures (`parity/`).
pub const PARITY: u8 = 0x0d;

/// The 32-byte Ed25519 seed for the primary signer in `category`.
/// Layout: `[0xFC, category, 0, ...]`. Padding zeros keep the seed
/// byte-stable as fixture generators grow.
pub const fn ed25519_seed(category: u8) -> [u8; 32] {
    let mut seed = [0u8; 32];
    seed[0] = 0xFC;
    seed[1] = category;
    seed
}
