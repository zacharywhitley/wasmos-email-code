//! Shared types for the `wasmos:crdt@0.1.0` capability.
//!
//! Mirrors the WIT interface `wasmos:crdt/types` — [`Value`],
//! [`ContainerRef`], [`ContainerKind`], [`CrdtError`], and
//! [`DocConfig`] — plus the framing helpers ([`FramedDelta`],
//! [`CRDT_MAGIC`]) that make provider identity a runtime-checkable
//! property of every byte payload the interface accepts.
//!
//! Provider crates depend on this crate and the
//! [`wasmos-crdt-provider`] crate; the WIT-binding layer maps these
//! types to their WIT equivalents.
//!
//! [`wasmos-crdt-provider`]: https://github.com/tegmentum/wasmos-crdt

#![forbid(unsafe_code)]

use thiserror::Error;

/// A path from the document root to a container, expressed as a
/// sequence of keys. An empty path denotes the document root.
///
/// Mirrors `type path = list<string>` from the WIT `types` interface.
/// The design (§12.2) explicitly chose a component list over a
/// `/`-separated string so keys containing separators or escape
/// characters do not become ambiguous.
pub type Path = Vec<String>;

/// Universal value type crossing the typed sub-interfaces. Kept to
/// the JSON-shape lowest common denominator of the four candidate
/// backends (design §5.4). Nested containers are addressed by
/// [`ContainerRef`] rather than embedded so providers keep their own
/// object identity.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "kind", rename_all = "kebab-case"))]
pub enum Value {
    Null,
    Bool(bool),
    S64(i64),
    F64(f64),
    String(String),
    Bytes(Vec<u8>),
    Container(ContainerRef),
}

/// A pointer to a nested container, resolved by (path, kind) rather
/// than a live handle so [`Value`] stays serialisable.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ContainerRef {
    pub path: Path,
    pub kind: ContainerKind,
}

/// Kinds of container the interface can address. Mirrors the WIT
/// `container-kind` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum ContainerKind {
    Map,
    Array,
    Text,
    Counter,
    Set,
    Tree,
    MovableList,
}

impl ContainerKind {
    /// Interface-suffix form for the wasmos-capability grammar
    /// (`map-ops`, `array-ops`, …). Used by the resolver to translate
    /// a required container kind into the sub-cap it needs granted.
    #[must_use]
    pub fn ops_iface(self) -> &'static str {
        match self {
            Self::Map => "map-ops",
            Self::Array => "array-ops",
            Self::Text => "text-ops",
            Self::Counter => "counter-ops",
            Self::Set => "set-ops",
            Self::Tree => "tree-ops",
            Self::MovableList => "movable-list-ops",
        }
    }
}

/// Uniform error type across every sub-interface. Mirrors the WIT
/// `crdt-error` variant. Provider-mismatch and already-open are the
/// two typed errors documented in the design; the rest surface
/// caller-supplied argument problems.
#[derive(Debug, Clone, PartialEq, Error)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "kind", rename_all = "kebab-case"))]
pub enum CrdtError {
    /// Delta or restored state came from a different provider than
    /// this document was opened with (design §7).
    #[error("provider mismatch: expected {expected:?}, observed {observed:?}")]
    ProviderMismatch { expected: String, observed: String },

    /// The document-id is already open in this instance (design
    /// §12.5). Providers must return this on the second open.
    #[error("document {0:?} is already open in this instance")]
    AlreadyOpen(String),

    /// The requested handle path falls outside the caller's granted
    /// path-prefix scope (design §8).
    #[error("path out of granted scope: {0}")]
    PathOutOfScope(String),

    /// Attempt to mutate through a read-only handle.
    #[error("read-only violation: {0}")]
    ReadOnlyViolation(String),

    /// Sub-cap needed for this operation was not granted.
    #[error("missing grant: {0}")]
    MissingGrant(String),

    /// Path syntactically valid but not present, or references a
    /// container of the wrong kind.
    #[error("invalid path: {0}")]
    InvalidPath(String),

    /// Delta bytes could not be decoded by the provider.
    #[error("invalid delta: {0}")]
    InvalidDelta(String),

    /// Storage / continuity substrate error carrying the substrate's
    /// own message.
    #[error("io: {0}")]
    Io(String),
}

/// Open-time configuration. Mirrors the WIT `doc-config` record.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DocConfig {
    /// Logical document identity. Free-form; providers may intern as
    /// UUIDv5 under the `wasmos:crdt:document` namespace but that is
    /// not observable at the WIT layer (design §12.3).
    pub document_id: String,
    /// Pin a specific provider by id (`"loro"`, `"yrs"`, …). When
    /// absent the resolver's pick is stamped in at open time.
    pub provider_id: Option<String>,
    /// Persistent peer identity. When absent the provider mints one
    /// on first open (design §12.4).
    pub peer_id: Option<Vec<u8>>,
    /// Caller's declared bootstrap posture (design §7.1). Advisory —
    /// providers where root-container identity depends on op order
    /// (Automerge today) warn when a peer opens a fresh document
    /// with [`BootstrapMode::Join`]; providers whose root-container
    /// identity is name-derived (Loro, yrs, crdts) accept the field
    /// and ignore it. Defaults to [`BootstrapMode::Auto`] (no
    /// advice, no warning) so existing callers see no behaviour
    /// change.
    pub bootstrap: BootstrapMode,
}

/// Caller's declared bootstrap posture. Mirrors the WIT
/// `bootstrap-mode` enum. See [`DocConfig::bootstrap`] and design
/// §7.1 for the concurrent-plant hazard this addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum BootstrapMode {
    /// Default: no advice supplied. Providers behave exactly as they
    /// did before the flag existed.
    #[default]
    Auto,
    /// This peer is planting the initial document shape. No
    /// concurrent-plant warning fires — the caller has committed to
    /// being the seeder.
    Seed,
    /// This peer is joining an existing document and expects to sync
    /// in before making local edits. Providers where concurrent-plant
    /// creates real trouble (Automerge) warn when this posture is
    /// combined with a fresh document.
    Join,
}

// --- Framing ---------------------------------------------------------

/// Magic prefix on every delta / snapshot the interface accepts.
/// Fixed-length so the mismatch check is a single memcmp; version
/// digit tail (`01`) reserves room for a wire-format bump without
/// breaking existing consumers (design §7).
pub const CRDT_MAGIC: &[u8; 8] = b"WMCRDT01";

/// Framed delta: `MAGIC(8) || provider-id-len(u16 LE) || provider-id
/// || payload`.
///
/// Framing lives in this crate rather than in any provider so the
/// mismatch check is uniform across backends. Overhead is
/// `10 + provider-id.len()` bytes — negligible relative to real delta
/// payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FramedDelta<'a> {
    pub provider_id: &'a str,
    pub payload: &'a [u8],
}

impl<'a> FramedDelta<'a> {
    /// Encode a framed delta into a fresh `Vec<u8>`.
    #[must_use]
    pub fn encode(provider_id: &str, payload: &[u8]) -> Vec<u8> {
        let id_bytes = provider_id.as_bytes();
        let len_u16 = u16::try_from(id_bytes.len()).expect(
            "provider ids are short identifiers; a >65535-byte id \
             indicates a programming error, not a runtime condition",
        );
        let mut out = Vec::with_capacity(CRDT_MAGIC.len() + 2 + id_bytes.len() + payload.len());
        out.extend_from_slice(CRDT_MAGIC);
        out.extend_from_slice(&len_u16.to_le_bytes());
        out.extend_from_slice(id_bytes);
        out.extend_from_slice(payload);
        out
    }

    /// Decode framing off the head of `bytes`, returning provider-id
    /// and unwrapped payload. Rejects wrong magic or truncated header
    /// with [`CrdtError::InvalidDelta`].
    pub fn decode(bytes: &'a [u8]) -> Result<Self, CrdtError> {
        if bytes.len() < CRDT_MAGIC.len() + 2 {
            return Err(CrdtError::InvalidDelta(
                "framed delta truncated in header".into(),
            ));
        }
        let (magic, rest) = bytes.split_at(CRDT_MAGIC.len());
        if magic != CRDT_MAGIC {
            return Err(CrdtError::InvalidDelta(format!(
                "wrong magic: expected {CRDT_MAGIC:?}, got {magic:?}"
            )));
        }
        let (len_bytes, rest) = rest.split_at(2);
        // `try_into` on a 2-byte slice cannot fail — split_at above
        // guarantees the length.
        let len =
            u16::from_le_bytes(len_bytes.try_into().expect("split_at guarantees 2 bytes")) as usize;
        if rest.len() < len {
            return Err(CrdtError::InvalidDelta("provider-id truncated".into()));
        }
        let (id_bytes, payload) = rest.split_at(len);
        let provider_id = core::str::from_utf8(id_bytes)
            .map_err(|_| CrdtError::InvalidDelta("provider-id not valid utf-8".into()))?;
        Ok(Self {
            provider_id,
            payload,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framed_delta_roundtrip() {
        let payload = b"opaque provider-native bytes";
        let framed = FramedDelta::encode("loro", payload);
        let decoded = FramedDelta::decode(&framed).unwrap();
        assert_eq!(decoded.provider_id, "loro");
        assert_eq!(decoded.payload, payload);
    }

    #[test]
    fn framed_delta_empty_payload_roundtrips() {
        let framed = FramedDelta::encode("yrs", &[]);
        let decoded = FramedDelta::decode(&framed).unwrap();
        assert_eq!(decoded.provider_id, "yrs");
        assert!(decoded.payload.is_empty());
    }

    #[test]
    fn wrong_magic_rejected() {
        let mut framed = FramedDelta::encode("loro", b"x");
        framed[0] = b'X';
        let err = FramedDelta::decode(&framed).unwrap_err();
        assert!(matches!(err, CrdtError::InvalidDelta(_)));
    }

    #[test]
    fn truncated_header_rejected() {
        // 8 bytes magic + 2 bytes len = 10-byte minimum header.
        let err = FramedDelta::decode(&CRDT_MAGIC[..7]).unwrap_err();
        assert!(matches!(err, CrdtError::InvalidDelta(_)));
    }

    #[test]
    fn truncated_id_rejected() {
        // Claim 10-byte id but only supply 3 bytes.
        let mut buf = Vec::new();
        buf.extend_from_slice(CRDT_MAGIC);
        buf.extend_from_slice(&10u16.to_le_bytes());
        buf.extend_from_slice(b"abc");
        let err = FramedDelta::decode(&buf).unwrap_err();
        assert!(matches!(err, CrdtError::InvalidDelta(_)));
    }

    #[test]
    fn non_utf8_id_rejected() {
        let mut buf = Vec::new();
        buf.extend_from_slice(CRDT_MAGIC);
        buf.extend_from_slice(&2u16.to_le_bytes());
        buf.extend_from_slice(&[0xFF, 0xFE]);
        let err = FramedDelta::decode(&buf).unwrap_err();
        assert!(matches!(err, CrdtError::InvalidDelta(_)));
    }

    #[test]
    fn bootstrap_mode_default_is_auto() {
        // `Auto` is the "no behaviour change" mode; `Default` on
        // `DocConfig` must select it so callers upgrading through
        // `..Default::default()` see no new warnings.
        assert_eq!(BootstrapMode::default(), BootstrapMode::Auto);
        assert_eq!(DocConfig::default().bootstrap, BootstrapMode::Auto);
    }

    #[test]
    fn container_kind_ops_iface_covers_every_variant() {
        // Discipline check: adding a variant without an ops-iface
        // string is a resolver-time hazard; keep this test aligned
        // with the enum.
        for k in [
            ContainerKind::Map,
            ContainerKind::Array,
            ContainerKind::Text,
            ContainerKind::Counter,
            ContainerKind::Set,
            ContainerKind::Tree,
            ContainerKind::MovableList,
        ] {
            assert!(k.ops_iface().ends_with("-ops"));
        }
    }
}
