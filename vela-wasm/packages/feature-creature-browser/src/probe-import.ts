// Bridges a ProbeRegistry to the shape the wit-js-bindgen-generated
// `feature-creature:engine/browser-probe` implementer expects: a single
// `probe(pkg: string) -> capability-result` function. The wasm guest calls
// this once per catalog entry at load time; the loader returns
// `shim-missing` for any package the registry hasn't seen.
//
// Subfeature policy mirrors the guest-side rule (`crates/browser-detector-component`):
// probes return only the subfeatures they cover. Anything the catalog expects
// but this response omits is upgraded to `shim-missing` on the guest side,
// so the loader doesn't need its own copy of the subfeature taxonomy.

import type { ProbeEnv, ProbeRegistry } from "./probe-registry.js";

/**
 * The `feature-creature:engine/browser-types` types shaped as the wire
 * representation the wit-js-bindgen implementer for `browser-probe` will
 * hand out. These are hand-declared here so this package doesn't need to
 * hard-code the generated path, and they match the WIT record exactly.
 *
 * `package` is escaped as `%package` in WIT because it is a WIT keyword;
 * wit-js-bindgen strips the `%` and reads the wire tag as `"package"`.
 */
// Types re-exported from the generated bindings so consumers don't need
// to know the generated-file path. wit-js-bindgen renders WIT's `%package`
// keyword-escape as JS field name `package_` (trailing underscore) because
// `package` is a reserved word in JS class bodies; the wire discriminant
// on the WIT side stays `"package"` — the rename is JS-only.
export type {
  CapabilityResult,
  CapabilityState,
  SubfeatureResult,
} from "./generated/browser-detector.impl.mjs";

import type {
  CapabilityResult,
  SubfeatureResult,
} from "./generated/browser-detector.impl.mjs";

/**
 * Build the implementer object the wit-js-bindgen `createImportBag` for
 * `browser-probe` consumes. `env` is threaded through to every registered
 * probe so shims run under injected globals rather than pulling
 * `navigator` / `document` from the ambient scope.
 */
export function makeBrowserProbeImpls(
  registry: ProbeRegistry,
  env: ProbeEnv,
) {
  return {
    probe(pkg: string): CapabilityResult {
      const fn = registry.lookup(pkg);
      if (!fn) {
        return { package_: pkg, state: "shim-missing", subfeatures: [] };
      }
      const raw = fn(env);
      const subfeatures: SubfeatureResult[] = raw.subfeatures
        ? Object.entries(raw.subfeatures).map(([name, state]) => ({
            name,
            state,
          }))
        : [];
      return { package_: pkg, state: raw.state, subfeatures };
    },
  };
}
