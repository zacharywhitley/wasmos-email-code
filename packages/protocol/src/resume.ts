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
