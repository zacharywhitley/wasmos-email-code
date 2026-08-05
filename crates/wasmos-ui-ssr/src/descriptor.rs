//! `ResumeDescriptor` — the JSON envelope the browser hydrator
//! consumes.
//!
//! Shape follows [D-008 §1][d-008] verbatim. The TS side of this
//! contract lives in `@wasmos/protocol` (`ResumeDescriptor`) plus a
//! runtime validator; the two shapes MUST stay in lockstep. Wire
//! schema version is `wasmos-ssr/1`; the hydrator refuses unknown
//! majors.
//!
//! [d-008]: ../../docs/decisions.md#d-008

use serde::{Deserialize, Serialize};

/// Envelope schema version. Bump on any backward-incompatible field
/// change. The hydrator refuses unknown majors — see
/// `packages/protocol/src/resume.ts::isResumeDescriptor`.
pub const ENVELOPE: &str = "wasmos-ssr/1";

/// One entry in the node-id table.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NodeIdEntry {
    pub id: String,
    pub kind: NodeKind,
}

/// Whether the node is a DOM element or a text node. Elements carry
/// `data-wnid` in the HTML; text nodes are bracketed by comment
/// markers `<!--wnid:X-->…<!--/wnid:X-->`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NodeKind {
    Element,
    Text,
}

/// View-metadata fields the browser needs. Mirrors
/// `wasmos:ui/reactive-view.view-metadata` but represents `version`
/// as a decimal string so the JSON stays u64-safe. The hydrator
/// parses back to `bigint`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ViewDescriptor {
    pub id: String,
    #[serde(rename = "applicationInstance")]
    pub application_instance: String,
    /// u64 as decimal string. JSON numbers can't safely represent
    /// values above 2^53; the hydrator's validator round-trips this
    /// through BigInt.
    pub version: String,
    pub placement: String,
}

/// How the browser reaches the capsule that owns `instanceName`.
///
/// Phase 2 default is `in-page` — the runtime-guest the browser
/// already boots doubles as the capsule host (per PLAN.md §14.1's
/// pre-out-of-tab story). Phase 3+ swaps to `remote` when the
/// SharedWorker / server-hosted capsule transport lands.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CapsuleAddress {
    /// Same runtime-guest the browser already boots. No extra
    /// transport plumbing; the SDK's existing `WasmOSHandle` reaches
    /// it via the normal in-page mount path.
    InPage,
    /// Phase 3: capsule lives elsewhere, browser reaches it via
    /// `url` (WebTransport, HTTPS+SSE, MessagePort proxy, …).
    Remote { url: String, auth: String },
}

/// The JSON envelope the SSR renderer returns alongside the HTML
/// fragment. Serialized shape per [D-008 §1][d-008].
///
/// [d-008]: ../../docs/decisions.md#d-008
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResumeDescriptor {
    /// Always `"wasmos-ssr/1"` at the current schema. Bumps on
    /// wire-incompatible changes.
    pub envelope: String,

    // ---- mount identity: what the browser will attach to -----
    /// WIT component ident (matches `MountRequest.component`).
    pub component: String,
    /// Projection name from the mount request.
    pub projection: String,
    /// Ordered mount parameters. Empty when the mount used defaults.
    pub parameters: Vec<Parameter>,
    /// D-006 logical instance name. REQUIRED — server-generated when
    /// the caller doesn't supply one. Hydration is structurally a
    /// second attach and needs a stable name to resolve.
    #[serde(rename = "instanceName")]
    pub instance_name: String,

    // ---- view: what the SSR pass observed ----
    pub view: ViewDescriptor,

    // ---- node-id table: matches document order of the emitted HTML
    pub nodes: Vec<NodeIdEntry>,

    // ---- capsule address: how the browser reaches the capsule
    pub capsule: CapsuleAddress,

    /// Optional integrity check — SHA-256 of the canonicalized
    /// snapshot the server rendered from. Hydrator compares against
    /// a fresh snapshot on divergence-detection paths (dev-mode only).
    /// Absent in the Phase-2 implementation; reserved for a follow-up.
    #[serde(rename = "snapshotHash", skip_serializing_if = "Option::is_none")]
    pub snapshot_hash: Option<String>,
}

/// One mount parameter, mirroring `MountRequest.parameters[i]`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Parameter {
    pub name: String,
    pub value: String,
}

impl ResumeDescriptor {
    /// Serialize to a compact JSON string suitable for embedding in
    /// `<script type="application/json">…</script>`.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("ResumeDescriptor serializes")
    }

    /// Serialize to a pretty JSON string. Useful for tests and
    /// debugging; production embeds the compact form.
    #[must_use]
    pub fn to_json_pretty(&self) -> String {
        serde_json::to_string_pretty(self).expect("ResumeDescriptor serializes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_json() {
        let d = ResumeDescriptor {
            envelope: ENVELOPE.to_string(),
            component: "counter@0.1.0".to_string(),
            projection: "counter".to_string(),
            parameters: vec![Parameter {
                name: "initial".to_string(),
                value: "0".to_string(),
            }],
            instance_name: "counter-1".to_string(),
            view: ViewDescriptor {
                id: "v-1".to_string(),
                application_instance: "counter#counter-1".to_string(),
                version: "0".to_string(),
                placement: "server".to_string(),
            },
            nodes: vec![
                NodeIdEntry {
                    id: "root".to_string(),
                    kind: NodeKind::Element,
                },
                NodeIdEntry {
                    id: "t1".to_string(),
                    kind: NodeKind::Text,
                },
            ],
            capsule: CapsuleAddress::InPage,
            snapshot_hash: None,
        };
        let s = d.to_json();
        let back: ResumeDescriptor = serde_json::from_str(&s).unwrap();
        assert_eq!(d, back);
    }
}
