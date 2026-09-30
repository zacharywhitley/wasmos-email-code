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
export type CompositionStep = { readonly plug: PlugStep };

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

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function requireComponentRef(field: string, v: unknown): ComponentRef {
  if (!isObject(v)) {
    throw new ShimError(
      "configuration-invalid",
      `manifest field ${field} must be an object`,
    );
  }
  const digest = v["digest"];
  if (typeof digest !== "string") {
    throw new ShimError(
      "configuration-invalid",
      `manifest field ${field}.digest must be a string`,
    );
  }
  const name = typeof v["name"] === "string" ? (v["name"] as string) : undefined;
  const satisfies = typeof v["satisfies"] === "string"
    ? (v["satisfies"] as string)
    : undefined;
  const out: { -readonly [K in keyof ComponentRef]: ComponentRef[K] } = { digest };
  if (name !== undefined) out.name = name;
  if (satisfies !== undefined) out.satisfies = satisfies;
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
export function parseManifest(input: string | ArrayBuffer | Uint8Array): DeploymentManifest {
  let text: string;
  if (typeof input === "string") {
    text = input;
  } else if (input instanceof ArrayBuffer) {
    text = new TextDecoder("utf-8").decode(input);
  } else {
    text = new TextDecoder("utf-8").decode(input);
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch (err) {
    throw new ShimError(
      "configuration-invalid",
      `manifest JSON parse failed: ${(err as Error).message}`,
    );
  }
  if (!isObject(parsed)) {
    throw new ShimError(
      "configuration-invalid",
      "manifest root must be a JSON object",
    );
  }
  // Validate the three required refs; leave everything else as the
  // JSON object shape and trust the type surface. A future
  // schema-validation pass (Ajv, Zod, or a hand-rolled walker) can
  // land here without changing the public parse() signature.
  requireComponentRef("control-plane", parsed["control-plane"]);
  requireComponentRef("controller", parsed["controller"]);
  requireComponentRef("target", parsed["target"]);

  return parsed as unknown as DeploymentManifest;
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
export function walkDigests(manifest: DeploymentManifest): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  const push = (digest: string) => {
    if (!seen.has(digest)) {
      seen.add(digest);
      out.push(digest);
    }
  };

  push(manifest["control-plane"].digest);
  push(manifest["controller"].digest);
  push(manifest["target"].digest);

  for (const c of manifest.components ?? []) push(c.digest);
  for (const step of manifest.composition ?? []) {
    push(step.plug["plug-digest"]);
    push(step.plug["socket-digest"]);
    push(step.plug["output-digest"]);
  }
  for (const w of manifest.workloads ?? []) push(w.digest);

  return out;
}
