//! Workload identity independent of execution substrate.
//!
//! A [`WorkloadId`] names a logical workload. A [`Generation`] counts how many
//! times that workload has been frozen and restored. A [`ComponentIdentity`]
//! names the WebAssembly component code the workload is running.
//!
//! Identity survives migration; generation increments on every successful
//! restore so fencing decisions can distinguish source from destination.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Opaque, portable identity of a logical workload.
///
/// Independent of the runtime, host, or physical machine currently executing
/// the workload. Assigned once at first activation and preserved across every
/// freeze/restore cycle.
#[derive(
    Clone,
    Copy,
    Debug,
    Eq,
    Hash,
    Ord,
    PartialEq,
    PartialOrd,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
)]
#[serde(transparent)]
pub struct WorkloadId(Uuid);

impl WorkloadId {
    /// Mint a new workload identity. Uses UUID v7 so ids sort by creation
    /// time — useful for audit logs and debugging without leaking wall-clock
    /// dependence into the semantic model.
    ///
    /// On `wasm32-unknown-unknown` (bare wasm — no WASI), `std::time` is
    /// not implemented and `Uuid::now_v7` panics with "time not implemented
    /// on this platform." Fall back to UUID v4 there — pure randomness, no
    /// creation-time ordering, but the identity guarantees are unchanged.
    /// Callers that need creation-time ordering in a browser build should
    /// construct a v7 from `js_sys::Date::now()` themselves and pass it via
    /// [`Self::from_uuid`].
    #[must_use]
    pub fn new() -> Self {
        #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
        {
            Self(Uuid::new_v4())
        }
        #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
        {
            Self(Uuid::now_v7())
        }
    }

    /// Wrap an existing UUID, e.g. one carried in from an external identity
    /// system.
    #[must_use]
    pub const fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    /// Borrow the wrapped UUID. Useful when interoperating with external
    /// systems that key on `Uuid` directly.
    #[must_use]
    pub const fn as_uuid(&self) -> &Uuid {
        &self.0
    }
}

impl Default for WorkloadId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for WorkloadId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Monotonic freeze/restore counter for a given [`WorkloadId`].
///
/// The source is at generation `n`; a successful restore on the destination
/// activates generation `n + 1`. Fencing rejects any operation originating
/// from a generation older than the current active one.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Eq,
    Hash,
    Ord,
    PartialEq,
    PartialOrd,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
)]
#[serde(transparent)]
pub struct Generation(u64);

impl Generation {
    /// The genesis generation, held by a workload that has never been
    /// frozen. Equivalent to [`Generation::default`].
    #[must_use]
    pub const fn zero() -> Self {
        Self(0)
    }

    /// Construct a [`Generation`] at an explicit value — typically only
    /// used by transport code reconstructing state from the wire.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// The raw counter value. Prefer [`Display`](std::fmt::Display) for
    /// logs; use this only when the numeric value is needed.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The generation that a successful restore of this envelope should
    /// activate. Returns `None` on overflow — practically unreachable, but
    /// the semantic model must not silently wrap.
    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }
}

impl std::fmt::Display for Generation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "gen-{}", self.0)
    }
}

/// Identity of the WebAssembly component code the workload is running.
///
/// Two components with the same [`name`](Self::name) and
/// [`version`](Self::version) but different [`digest`](Self::digest) are not
/// interchangeable — the digest is what pins the actual code. The
/// name/version pair exists so restoration policy can reason about upgrades
/// even before the first cross-version restore is supported.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ComponentIdentity {
    /// Human-readable component name, e.g. `"counter"`.
    pub name: String,
    /// Component version tag, typically semver. Advisory — the [`digest`](Self::digest)
    /// is what pins the actual code.
    pub version: String,
    /// Content-address of the component binary; the destination compares this
    /// against its own component store.
    pub digest: ComponentDigest,
}

/// Content hash of the component binary. Blake3 today; the algorithm is
/// carried explicitly so a future replacement can coexist with historical
/// envelopes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "algorithm", content = "digest", rename_all = "kebab-case")]
pub enum ComponentDigest {
    /// BLAKE3 hash of the component bytes.
    Blake3(
        // Wire form is a hex string via hex_bytes32; JSON
        // Schema represents it as a string rather than an
        // array of 32 integers.
        #[serde(with = "crate::hex_bytes32")]
        #[schemars(with = "String")]
        [u8; 32],
    ),
}

impl ComponentDigest {
    /// Compute a BLAKE3 digest of `bytes`. `bytes` is the raw component
    /// binary — pass whatever the destination will hash back to compare.
    #[must_use]
    pub fn blake3_of(bytes: &[u8]) -> Self {
        Self::Blake3(*blake3::hash(bytes).as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workload_ids_are_unique() {
        let a = WorkloadId::new();
        let b = WorkloadId::new();
        assert_ne!(a, b);
    }

    #[test]
    fn generation_advances_and_saturates() {
        let g = Generation::new(1);
        assert_eq!(g.next().map(Generation::get), Some(2));
        assert!(Generation::new(u64::MAX).next().is_none());
    }

    #[test]
    fn component_digest_serializes_as_hex() {
        let d = ComponentDigest::blake3_of(b"hello");
        let json = serde_json::to_string(&d).unwrap();
        let back: ComponentDigest = serde_json::from_str(&json).unwrap();
        assert_eq!(d, back);
        assert!(json.contains("blake3"));
    }
}
