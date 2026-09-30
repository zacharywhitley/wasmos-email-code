/**
 * JSON codec for the `wasmos:manifest@0.1.0` deployment-manifest
 * record (`wit/deps/wasmos-manifest/types.wit:153-201`).
 *
 * Field names use kebab-case in JSON to match the WIT. Every type
 * here mirrors a WIT record shape; when in doubt the WIT is
 * authoritative.
 *
 * Symmetric with the Rust `wasmos-manifest-codec` crate — the two
 * codecs must accept the same wire form, and they share the same
 * digest-walk order.
 */
import { ShimError } from "./errors.js";
function isObject(v) {
    return typeof v === "object" && v !== null && !Array.isArray(v);
}
function requireComponentRef(field, v) {
    if (!isObject(v)) {
        throw new ShimError("configuration-invalid", `manifest field ${field} must be an object`);
    }
    const digest = v["digest"];
    if (typeof digest !== "string") {
        throw new ShimError("configuration-invalid", `manifest field ${field}.digest must be a string`);
    }
    const name = typeof v["name"] === "string" ? v["name"] : undefined;
    const satisfies = typeof v["satisfies"] === "string"
        ? v["satisfies"]
        : undefined;
    const out = { digest };
    if (name !== undefined)
        out.name = name;
    if (satisfies !== undefined)
        out.satisfies = satisfies;
    return out;
}
/**
 * Parse a JSON byte array or string into a {@link DeploymentManifest}.
 * Verifies the three required fields exist and are `ComponentRef`
 * shaped; other fields are trusted to match their declared types
 * because a signed manifest (D2) has already been vetted upstream.
 *
 * @throws {@link ShimError} with tag `configuration-invalid` on any
 *   shape violation the required-field check catches.
 */
export function parseManifest(input) {
    let text;
    if (typeof input === "string") {
        text = input;
    }
    else if (input instanceof ArrayBuffer) {
        text = new TextDecoder("utf-8").decode(input);
    }
    else {
        text = new TextDecoder("utf-8").decode(input);
    }
    let parsed;
    try {
        parsed = JSON.parse(text);
    }
    catch (err) {
        throw new ShimError("configuration-invalid", `manifest JSON parse failed: ${err.message}`);
    }
    if (!isObject(parsed)) {
        throw new ShimError("configuration-invalid", "manifest root must be a JSON object");
    }
    // Validate the three required refs; leave everything else as the
    // JSON object shape and trust the type surface. A future
    // schema-validation pass (Ajv, Zod, or a hand-rolled walker) can
    // land here without changing the public parse() signature.
    requireComponentRef("control-plane", parsed["control-plane"]);
    requireComponentRef("controller", parsed["controller"]);
    requireComponentRef("target", parsed["target"]);
    return parsed;
}
/**
 * Enumerate every content-addressed digest the manifest references,
 * in the order a resolver should fetch them, deduplicated by first
 * occurrence.
 *
 * Order matches the Rust `walk_digests` helper:
 * control-plane, controller, target, components, composition
 * (plug/socket/output per step), workloads.
 */
export function walkDigests(manifest) {
    const seen = new Set();
    const out = [];
    const push = (digest) => {
        if (!seen.has(digest)) {
            seen.add(digest);
            out.push(digest);
        }
    };
    push(manifest["control-plane"].digest);
    push(manifest["controller"].digest);
    push(manifest["target"].digest);
    for (const c of manifest.components ?? [])
        push(c.digest);
    for (const step of manifest.composition ?? []) {
        push(step.plug["plug-digest"]);
        push(step.plug["socket-digest"]);
        push(step.plug["output-digest"]);
    }
    for (const w of manifest.workloads ?? [])
        push(w.digest);
    return out;
}
//# sourceMappingURL=manifest.js.map