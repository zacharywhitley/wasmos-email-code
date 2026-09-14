//! `ResumeDescriptor` — the JSON envelope the browser hydrator
//! consumes.
//!
//! Shape follows [D-008 §1][d-008] verbatim. The TS side of this
//! contract lives in `@wasmos/protocol` (`ResumeDescriptor`) plus a
//! runtime validator; the two shapes MUST stay in lockstep. Wire
//! schema version is `wasmos-ssr/1`; the hydrator refuses unknown
//! majors.
//!
//! ## Snapshot hash
//!
//! `snapshot_hash` carries a SHA-256 digest of a canonicalized JSON
//! serialization of the `ViewSnapshot` the server rendered from. The
//! canonical form uses a fixed field order (mirrored by the TS-side
//! canonicalizer in `@wasmos/protocol`) so the browser can verify
//! the hash by re-computing it over a fresh `snapshot()` when the
//! consumer opts into divergence detection. Default is off — a
//! divergence check requires the very snapshot round-trip hydrate
//! exists to skip, so it's dev-mode-only.
//!
//! [d-008]: ../../docs/decisions.md#d-008

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use wasmos_ui_runtime_core::{Attribute, ElementNode, TextNode, ViewNode, ViewSnapshot};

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

// ---------------------------------------------------------------------
// Snapshot hash — canonical JSON serialization of a `ViewSnapshot`,
// SHA-256 hashed and hex-encoded for the `snapshot_hash` field.
//
// The canonical form uses `serde_json` with fixed struct field order.
// The TS-side canonicalizer must construct JSON with the same key
// order (see `packages/protocol/src/resume.ts::canonicalizeSnapshot`).
// A field-order or field-set change is a wire-breaking change and
// requires bumping the envelope tag.
// ---------------------------------------------------------------------

/// Canonical proxy for `ViewSnapshot`. Serialized JSON is the pre-image
/// of the SHA-256 that populates `ResumeDescriptor.snapshot_hash`.
#[derive(Serialize)]
struct CanonicalSnapshot<'a> {
    view: &'a str,
    /// u64 as decimal string — matches the wire representation the TS
    /// side sees (JSON numbers can't safely carry u64).
    version: String,
    tree: CanonicalSubtree<'a>,
}

#[derive(Serialize)]
struct CanonicalSubtree<'a> {
    root: &'a str,
    nodes: Vec<CanonicalNode<'a>>,
}

/// Node variants. The `kind` tag is `"element" | "text"` to match the
/// `NodeIdEntry.kind` wire shape.
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum CanonicalNode<'a> {
    Element {
        id: &'a str,
        namespace: Option<&'a str>,
        tag: &'a str,
        attributes: Vec<CanonicalAttr<'a>>,
        children: Vec<&'a str>,
    },
    Text {
        id: &'a str,
        value: &'a str,
    },
}

#[derive(Serialize)]
struct CanonicalAttr<'a> {
    name: &'a str,
    value: &'a str,
}

fn canonical_node<'a>(node: &'a ViewNode) -> CanonicalNode<'a> {
    match node {
        ViewNode::Element(ElementNode {
            id,
            namespace,
            tag,
            attributes,
            children,
        }) => CanonicalNode::Element {
            id: id.as_str(),
            namespace: namespace.as_deref(),
            tag: tag.as_str(),
            attributes: attributes
                .iter()
                .map(|Attribute { name, value }| CanonicalAttr {
                    name: name.as_str(),
                    value: value.as_str(),
                })
                .collect(),
            children: children.iter().map(String::as_str).collect(),
        },
        ViewNode::Text(TextNode { id, value }) => CanonicalNode::Text {
            id: id.as_str(),
            value: value.as_str(),
        },
    }
}

/// Serialize `snapshot` to its canonical JSON representation. Public
/// so consumers can drive the same hash pipeline for their own
/// divergence detection.
#[must_use]
pub fn canonicalize_snapshot(snapshot: &ViewSnapshot) -> String {
    let canonical = CanonicalSnapshot {
        view: snapshot.view.as_str(),
        version: snapshot.version.to_string(),
        tree: CanonicalSubtree {
            root: snapshot.tree.root.as_str(),
            nodes: snapshot.tree.nodes.iter().map(canonical_node).collect(),
        },
    };
    serde_json::to_string(&canonical).expect("canonical snapshot serializes")
}

/// SHA-256 hash of `canonicalize_snapshot(snapshot)`, hex-encoded.
/// This is the value stamped into `ResumeDescriptor.snapshot_hash`.
#[must_use]
pub fn snapshot_hash(snapshot: &ViewSnapshot) -> String {
    let canonical = canonicalize_snapshot(snapshot);
    let digest = Sha256::digest(canonical.as_bytes());
    hex::encode(digest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_ui_runtime_core::Subtree;

    fn sample_snapshot() -> ViewSnapshot {
        ViewSnapshot {
            view: "v-1".to_string(),
            version: 7,
            tree: Subtree {
                root: "r".to_string(),
                nodes: vec![
                    ViewNode::Element(ElementNode {
                        id: "r".to_string(),
                        namespace: None,
                        tag: "div".to_string(),
                        attributes: vec![Attribute {
                            name: "class".to_string(),
                            value: "root".to_string(),
                        }],
                        children: vec!["t".to_string()],
                    }),
                    ViewNode::Text(TextNode {
                        id: "t".to_string(),
                        value: "hi".to_string(),
                    }),
                ],
            },
        }
    }

    #[test]
    fn snapshot_hash_is_stable_across_calls() {
        let s = sample_snapshot();
        let h1 = snapshot_hash(&s);
        let h2 = snapshot_hash(&s);
        assert_eq!(h1, h2, "same snapshot must produce identical hash");
        // Hex-encoded SHA-256 is 64 chars.
        assert_eq!(h1.len(), 64, "SHA-256 hex is 64 chars, got: {h1}");
        assert!(
            h1.chars().all(|c| c.is_ascii_hexdigit()),
            "hash must be lowercase hex, got: {h1}",
        );
    }

    #[test]
    fn snapshot_hash_differs_on_mutation() {
        let s = sample_snapshot();
        let base = snapshot_hash(&s);

        // Mutation 1: version bump.
        let mut m1 = sample_snapshot();
        m1.version = 8;
        assert_ne!(base, snapshot_hash(&m1), "version bump must change hash");

        // Mutation 2: text-node value change.
        let mut m2 = sample_snapshot();
        if let ViewNode::Text(t) = &mut m2.tree.nodes[1] {
            t.value = "bye".to_string();
        }
        assert_ne!(base, snapshot_hash(&m2), "text change must change hash");

        // Mutation 3: attribute change.
        let mut m3 = sample_snapshot();
        if let ViewNode::Element(e) = &mut m3.tree.nodes[0] {
            e.attributes[0].value = "other".to_string();
        }
        assert_ne!(base, snapshot_hash(&m3), "attribute change must change hash");

        // Mutation 4: added attribute.
        let mut m4 = sample_snapshot();
        if let ViewNode::Element(e) = &mut m4.tree.nodes[0] {
            e.attributes.push(Attribute {
                name: "id".to_string(),
                value: "x".to_string(),
            });
        }
        assert_ne!(base, snapshot_hash(&m4), "added attribute must change hash");
    }

    #[test]
    fn canonical_json_is_deterministic_key_order() {
        // A brittle-but-load-bearing assertion: the canonical JSON's
        // top-level key order is view, version, tree. The TS-side
        // canonicalizer must produce the same string byte-for-byte.
        let s = sample_snapshot();
        let json = canonicalize_snapshot(&s);
        let view_pos = json.find("\"view\"").expect("has view");
        let version_pos = json.find("\"version\"").expect("has version");
        let tree_pos = json.find("\"tree\"").expect("has tree");
        assert!(
            view_pos < version_pos && version_pos < tree_pos,
            "expected view < version < tree in {json}",
        );
    }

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
