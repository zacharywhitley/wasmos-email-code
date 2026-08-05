// ResumeDescriptor — the JSON envelope the SSR server emits and the
// browser hydrator consumes. Wire shape per D-008 §1.
//
// The Rust side of this contract lives in
// `crates/wasmos-ui-ssr/src/descriptor.rs` (`ResumeDescriptor`); the
// two MUST stay in lockstep. If you change either, change both, and
// bump the envelope version.
//
// The validator `isResumeDescriptor` is deliberately conservative:
// unknown fields are allowed on the outer envelope (forward-compat)
// but the required fields MUST be present and typed correctly. Unknown
// majors of the `envelope` tag are refused — a page rendered against
// an incompatible schema should not silently render broken.

/// One entry in the node-id table.
export interface NodeIdEntry {
    id: string;
    kind: "element" | "text";
}

/// View-metadata fields the browser needs. Mirrors
/// wasmos:ui/reactive-view.view-metadata but represents `version` as
/// a decimal string so the JSON stays u64-safe. The hydrator parses
/// back to bigint.
export interface ViewDescriptor {
    id: string;
    applicationInstance: string;
    /// u64 as decimal string. Parse via `BigInt(v)`; the numeric
    /// version fields on `PatchSet` / `ViewSnapshot` are bigint.
    version: string;
    placement: string;
}

export type CapsuleAddress =
    | { kind: "in-page" }
    | { kind: "remote"; url: string; auth: string };

export interface ResumeDescriptorParameter {
    name: string;
    value: string;
}

/// The JSON envelope embedded in the SSR'd HTML page under
/// `<script type="application/json" id="wasmos-resume">…</script>`.
export interface ResumeDescriptor {
    envelope: "wasmos-ssr/1";
    /// WIT component ident (matches MountRequest.component).
    component: string;
    /// Projection name from the mount request.
    projection: string;
    /// Ordered mount parameters. Empty when the mount used defaults.
    parameters: ResumeDescriptorParameter[];
    /// D-006 logical instance name — always populated; server
    /// generates one if the caller didn't supply. The browser passes
    /// this in `MountRequest.instanceName` on hydrate so the capsule
    /// resolves to the same instance the server used.
    instanceName: string;
    view: ViewDescriptor;
    /// Node-id table in document order matching the emitted HTML.
    nodes: NodeIdEntry[];
    /// How the browser reaches the capsule that owns `instanceName`.
    /// Phase 2 default is `{ kind: "in-page" }`; Phase 3 introduces
    /// the `remote` variant.
    capsule: CapsuleAddress;
    /// Optional SHA-256 of the canonicalized snapshot the server
    /// rendered from — for divergence detection in dev mode.
    snapshotHash?: string;
}

/// The current envelope tag. Consumers compare against this by
/// prefix — a `wasmos-ssr/2` descriptor from a future server MUST be
/// refused by a `wasmos-ssr/1` hydrator.
export const ENVELOPE_CURRENT = "wasmos-ssr/1" as const;

/// Runtime validator. Returns `true` iff `x` is a well-formed
/// `ResumeDescriptor` of a schema version this build supports.
///
/// Deliberately not a class instance check — the descriptor arrives
/// as JSON and gets consumed by both the sdk and any adapter that
/// wants to sanity-check the pre-render output.
export function isResumeDescriptor(x: unknown): x is ResumeDescriptor {
    if (!x || typeof x !== "object") return false;
    const o = x as Record<string, unknown>;
    if (o["envelope"] !== ENVELOPE_CURRENT) return false;
    if (typeof o["component"] !== "string") return false;
    if (typeof o["projection"] !== "string") return false;
    if (typeof o["instanceName"] !== "string") return false;
    if (!Array.isArray(o["parameters"])) return false;
    for (const p of o["parameters"] as unknown[]) {
        if (!p || typeof p !== "object") return false;
        const pp = p as Record<string, unknown>;
        if (typeof pp["name"] !== "string") return false;
        if (typeof pp["value"] !== "string") return false;
    }
    const view = o["view"];
    if (!view || typeof view !== "object") return false;
    const vo = view as Record<string, unknown>;
    if (typeof vo["id"] !== "string") return false;
    if (typeof vo["applicationInstance"] !== "string") return false;
    if (typeof vo["version"] !== "string") return false;
    if (typeof vo["placement"] !== "string") return false;
    if (!Array.isArray(o["nodes"])) return false;
    for (const n of o["nodes"] as unknown[]) {
        if (!n || typeof n !== "object") return false;
        const nn = n as Record<string, unknown>;
        if (typeof nn["id"] !== "string") return false;
        if (nn["kind"] !== "element" && nn["kind"] !== "text") return false;
    }
    const cap = o["capsule"];
    if (!cap || typeof cap !== "object") return false;
    const co = cap as Record<string, unknown>;
    if (co["kind"] === "in-page") {
        // ok
    } else if (co["kind"] === "remote") {
        if (typeof co["url"] !== "string") return false;
        if (typeof co["auth"] !== "string") return false;
    } else {
        return false;
    }
    if ("snapshotHash" in o && typeof o["snapshotHash"] !== "string") {
        return false;
    }
    return true;
}

/// Parse the `<script type="application/json" id="wasmos-resume">…</script>`
/// block embedded by the SSR pipeline. Returns `null` if the script
/// is absent, malformed, or a schema version this build refuses.
export function readResumeDescriptorFromDocument(
    doc: Document = typeof document !== "undefined"
        ? document
        : (undefined as unknown as Document),
): ResumeDescriptor | null {
    if (!doc) return null;
    const el = doc.getElementById("wasmos-resume");
    if (!el) return null;
    try {
        const parsed: unknown = JSON.parse(el.textContent ?? "");
        return isResumeDescriptor(parsed) ? parsed : null;
    } catch {
        return null;
    }
}

// ---------------------------------------------------------------------
// Snapshot canonicalization + SHA-256 hash.
//
// Mirrors `crates/wasmos-ui-ssr/src/descriptor.rs::canonicalize_snapshot`
// / `snapshot_hash`. The canonical form is a JSON string with fixed
// key order — the Rust side uses `serde_json` on a proxy struct whose
// field declaration order is [view, version, tree] for the outer
// snapshot, [root, nodes] for the subtree, [kind, id, namespace, tag,
// attributes, children] for element nodes, and [kind, id, value] for
// text nodes. Reproducing that order here byte-for-byte is what
// makes the hydrator's opt-in verify work.
//
// A field-order or field-set change is a wire-breaking change; bump
// the envelope tag if you touch this.
// ---------------------------------------------------------------------

/// Lightweight local mirror of the WIT `ViewSnapshot` shape. Kept
/// separate from the generated bindings so this module doesn't have
/// to import them (they live in `./generated`, which isn't part of
/// this file's dependency graph).
interface CanonicalizableSnapshot {
    view: string;
    version: bigint | string | number;
    tree: {
        root: string;
        nodes: readonly CanonicalizableNode[];
    };
}

type CanonicalizableNode =
    | {
          tag: "element";
          val: {
              id: string;
              namespace: string | undefined;
              tag: string;
              attributes: readonly { name: string; value: string }[];
              children: readonly string[];
          };
      }
    | {
          tag: "text";
          val: { id: string; value: string };
      };

/// Produce the canonical JSON string for `snapshot`. Consumers who
/// want to compute the hash themselves (with a non-SubtleCrypto
/// implementation) should reach for this + their own SHA-256.
export function canonicalizeSnapshot(
    snapshot: CanonicalizableSnapshot,
): string {
    const canonicalNodes = snapshot.tree.nodes.map(canonicalizeNode);
    // Object literals in modern JS engines preserve insertion order,
    // which is what makes `JSON.stringify` produce a deterministic key
    // ordering here. Do NOT reorder the keys below without also
    // updating the Rust side.
    const canonical = {
        view: snapshot.view,
        version: String(snapshot.version),
        tree: {
            root: snapshot.tree.root,
            nodes: canonicalNodes,
        },
    };
    return JSON.stringify(canonical);
}

function canonicalizeNode(node: CanonicalizableNode): object {
    if (node.tag === "text") {
        return {
            kind: "text",
            id: node.val.id,
            value: node.val.value,
        };
    }
    const el = node.val;
    return {
        kind: "element",
        id: el.id,
        namespace: el.namespace ?? null,
        tag: el.tag,
        attributes: el.attributes.map((a) => ({
            name: a.name,
            value: a.value,
        })),
        children: [...el.children],
    };
}

/// SHA-256 of `canonicalizeSnapshot(snapshot)`, hex-encoded to match
/// the Rust side's `snapshot_hash` output. Uses
/// `crypto.subtle.digest`, which is available in all evergreen
/// browsers and Node ≥ 15. Rejects if SubtleCrypto is unavailable.
export async function hashSnapshot(
    snapshot: CanonicalizableSnapshot,
): Promise<string> {
    const canonical = canonicalizeSnapshot(snapshot);
    const cryptoObj: Crypto | undefined =
        typeof globalThis !== "undefined" && "crypto" in globalThis
            ? (globalThis as { crypto?: Crypto }).crypto
            : undefined;
    if (!cryptoObj || !cryptoObj.subtle) {
        throw new Error(
            "@wasmos/protocol: hashSnapshot requires SubtleCrypto (crypto.subtle.digest)",
        );
    }
    const bytes = new TextEncoder().encode(canonical);
    const digest = await cryptoObj.subtle.digest("SHA-256", bytes);
    return bufferToHex(digest);
}

function bufferToHex(buf: ArrayBuffer): string {
    const view = new Uint8Array(buf);
    let out = "";
    for (let i = 0; i < view.length; i++) {
        const byte = view[i] as number;
        out += byte.toString(16).padStart(2, "0");
    }
    return out;
}
