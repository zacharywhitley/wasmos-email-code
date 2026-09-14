import type { WasmosExtensionManifest } from "./types.js";

/**
 * D-019 Phase-1 `wasmos-extension.json` schema — JSON Schema draft
 * 2020-12 shape for downstream tooling (a VSCode extension, a
 * marketplace validator, a `vela pack --lint` step) to consume
 * without redeclaring field names. `additionalProperties: false`
 * is intentional — a typo in the manifest should surface at load
 * time, not silently degrade to a default.
 *
 * The schema accepts all three `isolation` values in Phase-1 so
 * Phase-2 + Phase-3 landings do not have to reshape it — the
 * loader (not the schema) is the layer that rejects modes it does
 * not yet support.
 */
export const WASMOS_EXTENSION_MANIFEST_SCHEMA = {
  $schema: "https://json-schema.org/draft/2020-12/schema",
  $id: "https://wasmos.dev/schemas/wasmos-extension.json",
  title: "wasmos-extension.json",
  description:
    "D-019 Phase-1 manifest describing a JavaScript host component that implements a WIT world.",
  type: "object",
  required: [
    "name",
    "world",
    "entrypoint",
    "target",
    "isolation",
    "capabilities",
  ],
  additionalProperties: false,
  properties: {
    name: {
      type: "string",
      minLength: 1,
      description: "Human-readable extension name.",
    },
    world: {
      type: "string",
      minLength: 1,
      description:
        "Fully-qualified WIT world, e.g. wasmos:log/log-implementer@0.1.0.",
    },
    entrypoint: {
      type: "string",
      minLength: 1,
      description:
        "Path (relative to the manifest) to the ES module entrypoint.",
    },
    target: {
      enum: ["browser-js", "wasm"],
      description:
        "Deployment target — browser-js (ambient engine) or wasm (componentize-js output).",
    },
    isolation: {
      enum: ["trusted-realm", "worker", "portable-wasm"],
      description:
        "Isolation policy per D-019 §Decision property 3.",
    },
    capabilities: {
      type: "object",
      required: ["required"],
      additionalProperties: false,
      properties: {
        required: {
          type: "array",
          items: { type: "string", minLength: 1 },
          description:
            "WIT interfaces the extension requires granted at load time.",
        },
      },
    },
    portable: {
      type: "object",
      required: ["wit"],
      additionalProperties: false,
      description:
        "D-019 Phase-3 portable-wasm build metadata. Present when the manifest declares isolation: portable-wasm.",
      properties: {
        wit: {
          type: "string",
          minLength: 1,
          description:
            "Path (relative to the manifest) to the WIT source componentize-js binds against.",
        },
        output: {
          type: "string",
          minLength: 1,
          description:
            "Path (relative to the manifest) the pack script writes the produced .wasm component to.",
        },
        artifact: {
          type: "string",
          minLength: 1,
          description:
            "URL / relative path pointing at the produced .wasm artifact — populated by the pack script.",
        },
        bindings: {
          type: "string",
          minLength: 1,
          description:
            "Path (relative to the manifest) to the runtime-guest bindings module — populated by the pack script alongside the artifact.",
        },
        browserFallback: {
          enum: ["trusted-realm", "worker"],
          description:
            "Which isolation the browser realm should fall back to when loading a portable-wasm manifest that lacks the artifact+bindings pair.",
        },
      },
    },
  },
} as const;

/**
 * Structured failure for `parseManifest`. `field` names the manifest
 * field the check failed on (dotted path — `capabilities.required`)
 * so a downstream tool (a marketplace linter, an IDE quickfix) can
 * point at the exact JSON pointer that broke.
 */
export class ManifestError extends Error {
  public override readonly name = "ManifestError";
  public readonly field: string;

  public constructor(field: string, message: string) {
    super(`wasmos-extension.json: ${field}: ${message}`);
    this.field = field;
  }
}

const VALID_TARGETS = new Set(["browser-js", "wasm"]);
const VALID_ISOLATIONS = new Set([
  "trusted-realm",
  "worker",
  "portable-wasm",
]);

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function requireString(
  container: Record<string, unknown>,
  field: string,
  path: string,
): string {
  const raw = container[field];
  if (typeof raw !== "string") {
    throw new ManifestError(path, `expected string, got ${typeof raw}`);
  }
  if (raw.length === 0) {
    throw new ManifestError(path, "must not be empty");
  }
  return raw;
}

/**
 * Validate a parsed JSON value against the wasmos-extension.json
 * schema and return a typed `WasmosExtensionManifest`. Throws
 * `ManifestError` (with `.field` populated) on any structural
 * failure. The function is total — either it returns a fully-typed
 * manifest, or it throws; no `undefined` normalisation, no
 * "best-effort" partial output.
 *
 * The Phase-1 caller is `loadHostComponent` (see `loader.ts`);
 * `parseManifest` is exported directly so a tooling script (a
 * `vela pack` lint step, a marketplace validator) can reuse the
 * same validator without pulling in the loader's `fetch`/`import`
 * plumbing.
 */
export function parseManifest(json: unknown): WasmosExtensionManifest {
  if (!isRecord(json)) {
    throw new ManifestError("$", "manifest root must be a JSON object");
  }

  // Reject unknown top-level fields so a typo (`entrypont`) surfaces
  // now, not as a mysterious "entrypoint missing" downstream. Mirrors
  // the schema's `additionalProperties: false`.
  for (const key of Object.keys(json)) {
    if (
      key !== "name" &&
      key !== "world" &&
      key !== "entrypoint" &&
      key !== "target" &&
      key !== "isolation" &&
      key !== "capabilities" &&
      key !== "portable"
    ) {
      throw new ManifestError(key, "unknown top-level field");
    }
  }

  const name = requireString(json, "name", "name");
  const world = requireString(json, "world", "world");
  const entrypoint = requireString(json, "entrypoint", "entrypoint");

  const target = json["target"];
  if (typeof target !== "string" || !VALID_TARGETS.has(target)) {
    throw new ManifestError(
      "target",
      `must be one of ${[...VALID_TARGETS].join(", ")}`,
    );
  }

  const isolation = json["isolation"];
  if (typeof isolation !== "string" || !VALID_ISOLATIONS.has(isolation)) {
    throw new ManifestError(
      "isolation",
      `must be one of ${[...VALID_ISOLATIONS].join(", ")}`,
    );
  }

  const capabilities = json["capabilities"];
  if (!isRecord(capabilities)) {
    throw new ManifestError("capabilities", "must be an object");
  }
  for (const key of Object.keys(capabilities)) {
    if (key !== "required") {
      throw new ManifestError(
        `capabilities.${key}`,
        "unknown capabilities field",
      );
    }
  }
  const required = capabilities["required"];
  if (!Array.isArray(required)) {
    throw new ManifestError(
      "capabilities.required",
      "must be an array of interface identifiers",
    );
  }
  const requiredStrings: string[] = [];
  for (let i = 0; i < required.length; i++) {
    const entry = required[i];
    if (typeof entry !== "string" || entry.length === 0) {
      throw new ManifestError(
        `capabilities.required[${i}]`,
        "must be a non-empty string",
      );
    }
    requiredStrings.push(entry);
  }

  const portableRaw = json["portable"];
  let portable: WasmosExtensionManifest["portable"] | undefined;
  if (portableRaw !== undefined) {
    if (!isRecord(portableRaw)) {
      throw new ManifestError("portable", "must be an object when present");
    }
    for (const key of Object.keys(portableRaw)) {
      if (
        key !== "wit" &&
        key !== "output" &&
        key !== "artifact" &&
        key !== "bindings" &&
        key !== "browserFallback"
      ) {
        throw new ManifestError(`portable.${key}`, "unknown portable field");
      }
    }
    const wit = requireString(portableRaw, "wit", "portable.wit");
    const output =
      "output" in portableRaw
        ? requireString(portableRaw, "output", "portable.output")
        : undefined;
    const artifact =
      "artifact" in portableRaw
        ? requireString(portableRaw, "artifact", "portable.artifact")
        : undefined;
    const bindings =
      "bindings" in portableRaw
        ? requireString(portableRaw, "bindings", "portable.bindings")
        : undefined;
    let browserFallback: "trusted-realm" | "worker" | undefined;
    if ("browserFallback" in portableRaw) {
      const raw = portableRaw["browserFallback"];
      if (raw !== "trusted-realm" && raw !== "worker") {
        throw new ManifestError(
          "portable.browserFallback",
          `must be one of "trusted-realm" | "worker"`,
        );
      }
      browserFallback = raw;
    }
    // Only include optional keys that were actually provided so
    // downstream `in` / hasOwnProperty checks match author intent.
    const built: {
      wit: string;
      output?: string;
      artifact?: string;
      bindings?: string;
      browserFallback?: "trusted-realm" | "worker";
    } = { wit };
    if (output !== undefined) built.output = output;
    if (artifact !== undefined) built.artifact = artifact;
    if (bindings !== undefined) built.bindings = bindings;
    if (browserFallback !== undefined) built.browserFallback = browserFallback;
    portable = built;
  }

  const built: WasmosExtensionManifest = {
    name,
    world,
    entrypoint,
    target: target as "browser-js" | "wasm",
    isolation: isolation as "trusted-realm" | "worker" | "portable-wasm",
    capabilities: {
      required: requiredStrings,
    },
    ...(portable !== undefined ? { portable } : {}),
  };
  return built;
}
