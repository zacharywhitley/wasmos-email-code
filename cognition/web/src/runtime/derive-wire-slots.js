// Derive per-interface wire-slot NAMES tables from a composed
// component's binary — used by adopt-mode bench drivers to avoid
// hand-maintaining slot arrays that drift every time the composed
// artefact is rebuilt.
//
// The wire slots are the func indices the wasmcm canon-lower
// trampoline uses when dispatching guest imports through the JS
// router. Slot 0 in interface X is the first `export "..."(func ...)`
// in the guest's instance-type declaration for X; ordering is stable
// per-artefact but reshuffles freely between rebuilds (see the twin
// debug arcs at ExecuTorch Layer-3 and TVM primitives, both tracked
// in bench-driver commit history 2026-09-21).
//
// Runs `wasm-tools component wit <path> --json` and reads the
// interfaces[].functions map. `functions` is a JSON object whose key
// insertion order preserves the guest's actual wire slot order —
// JSON.parse honours that in every ES2020+ runtime.
//
// Returns a map keyed by fully-qualified interface name (matching
// the string the guest uses in `import "..."`):
//
//     { 'wasip2:host/primitives@0.1.0':  ['fs-open', 'fs-close', ...],
//       'browser:webgpu/gpu@0.9.0':      ['[method]adapter.request-device', ...],
//       ... }
//
// Callers pass the relevant entries into `configureRuntimePipeline`'s
// `primitivesNames` / `webgpuNames` overrides.

import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';

/**
 * Run `wasm-tools component wit --json <path>` and return the
 * ordered function-name list per interface, keyed by
 * `<package-name>/<interface-name>` (e.g., `wasip2:host/primitives@0.1.0`).
 *
 * @param {string} composedWasmPath  Absolute path to the composed component's .wasm.
 * @returns {Record<string, string[]>}
 */
export function deriveWireSlots(composedWasmPath) {
  if (!existsSync(composedWasmPath)) {
    throw new Error(`derive-wire-slots: composed .wasm missing: ${composedWasmPath}`);
  }
  const proc = spawnSync('wasm-tools', ['component', 'wit', composedWasmPath, '--json'], {
    encoding: 'utf8',
    maxBuffer: 128 * 1024 * 1024,
  });
  if (proc.status !== 0) {
    throw new Error(
      `derive-wire-slots: wasm-tools failed (status ${proc.status}): ${proc.stderr || '(no stderr)'}`,
    );
  }
  const parsed = JSON.parse(proc.stdout);
  const packages = parsed.packages || [];
  const interfaces = parsed.interfaces || [];
  const out = {};
  for (const iface of interfaces) {
    const pkgIdx = iface.package;
    const pkg = packages[pkgIdx];
    if (!pkg || !pkg.name || !iface.name) continue;
    // pkg.name is `<ns>:<name>@<ver>`; concat with `/<iface-name>` to
    // match the guest's `import "..."` full string form.
    const key = `${pkg.name.replace(/@/, `/${iface.name}@`)}`;
    // Above splits `wasip2:host@0.1.0` into `wasip2:host` + `@0.1.0`,
    // then inserts `/primitives` between them → `wasip2:host/primitives@0.1.0`.
    // (JS `String.replace` with regex `/@/` only replaces the first `@`.)
    const funcs = iface.functions || {};
    // JSON object key order is guest wire order (wasm-tools emits in
    // the type-declaration order it reads out of the component-model
    // binary).
    out[key] = Object.keys(funcs);
  }
  return out;
}

/**
 * Given a wire-slot map from `deriveWireSlots` and a fully-qualified
 * interface name, return the NAMES array for that interface (or
 * throws with a legible message listing what WAS present).
 *
 * @param {Record<string, string[]>} slots
 * @param {string} ifaceFullName  e.g., `wasip2:host/primitives@0.1.0`
 * @returns {string[]}
 */
export function slotsFor(slots, ifaceFullName) {
  const hit = slots[ifaceFullName];
  if (hit) return hit;
  const available = Object.keys(slots).sort();
  throw new Error(
    `derive-wire-slots: interface '${ifaceFullName}' not imported by this composed artefact. `
      + `Available: ${available.join(', ')}`,
  );
}
