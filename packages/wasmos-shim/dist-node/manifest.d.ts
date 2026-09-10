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
/** `record component-ref` (types.wit:25-40). */
export interface ComponentRef {
    readonly digest: string;
    readonly name?: string;
    readonly satisfies?: string;
}
/** `record capability` (wasmos:runtime/types.wit:43-46). */
export interface Capability {
    readonly name: string;
    readonly scope?: string;
}
/** `record workload-ref` (types.wit:42-59). */
export interface WorkloadRef {
    readonly digest: string;
    readonly "artifact-name": string;
    readonly "requested-caps"?: readonly Capability[];
}
/** `record preopen` (types.wit:62-83). */
export interface Preopen {
    readonly "host-path": string;
    readonly "guest-path": string;
}
/** `record plug-step` (types.wit:86-99). */
export interface PlugStep {
    readonly "plug-digest": string;
    readonly "socket-digest": string;
    readonly "output-digest": string;
}
/** `variant composition-step` (types.wit:105-107). External tag. */
export type CompositionStep = {
    readonly plug: PlugStep;
};
/** `record deployment-manifest` (types.wit:153-201). */
export interface DeploymentManifest {
    readonly "control-plane": ComponentRef;
    readonly controller: ComponentRef;
    readonly target: ComponentRef;
    readonly name?: string;
    readonly "schema-version"?: string;
    readonly components?: readonly ComponentRef[];
    readonly composition?: readonly CompositionStep[];
    readonly workloads?: readonly WorkloadRef[];
    readonly "caps-granted"?: readonly Capability[];
    readonly preopens?: readonly Preopen[];
    readonly "required-features"?: readonly string[];
    readonly metadata?: readonly (readonly [string, string])[];
    readonly "manifest-digest"?: string;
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
export declare function parseManifest(input: string | ArrayBuffer | Uint8Array): DeploymentManifest;
/**
 * Enumerate every content-addressed digest the manifest references,
 * in the order a resolver should fetch them, deduplicated by first
 * occurrence.
 *
 * Order matches the Rust `walk_digests` helper:
 * control-plane, controller, target, components, composition
 * (plug/socket/output per step), workloads.
 */
export declare function walkDigests(manifest: DeploymentManifest): string[];
