#!/usr/bin/env node
// End-to-end smoke test for @wasmos/feature-creature-browser.
//
// Reads the two wasm artifacts from disk, registers the browser:webgpu
// probe, calls detectBrowser(), and prints the report as JSON. Runs in
// plain Node (no DOM / browser globals) — every probe that inspects
// browser-only globals will return `browser-missing` in this
// environment, which is the honest answer for the platform.
//
// Prereqs:
//   1. `pnpm --filter @wasmos/feature-creature-browser build` in vela.
//   2. `cargo build --release --target wasm32-unknown-unknown \
//         -p feature-creature-browser-detector-component` +
//      `wasm-tools component new` in the feature-creature repo, output
//      at `~/git/feature-creature/dist/browser-detector.component.wasm`.
//
// Path overrides:
//   COMPONENT_WASM         override the browser-detector component path
//   RUNTIME_GUEST_WASM     override the wasmcm_runtime_guest.wasm path

import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { homedir } from "node:os";

import {
  ProbeRegistry,
  detectBrowser,
  registerBuiltinProbes,
  runAsyncSubfeatureProbes,
} from "../dist/index.js";
import { probe as webgpuProbe } from "@tegmentum/browser-webgpu-js";
import { probe as fetchProbe } from "@tegmentum/browser-fetch-js";
import { probe as cryptoProbe } from "@tegmentum/browser-crypto-js";
import { probe as storageProbe } from "@tegmentum/browser-storage-js";
import { probe as serviceWorkerProbe } from "@tegmentum/browser-service-worker-js";

const scriptDir = dirname(fileURLToPath(import.meta.url));
const packageRoot = resolve(scriptDir, "..");
const home = homedir();

const componentPath =
  process.env.COMPONENT_WASM ??
  resolve(home, "git/feature-creature/dist/browser-detector.component.wasm");
const runtimeGuestPath =
  process.env.RUNTIME_GUEST_WASM ??
  resolve(
    packageRoot,
    "..",
    "..",
    "..",
    "wit-js-bindgen/examples/wasmos-browser/runtime-guest/wasmcm_runtime_guest.wasm",
  );

const [componentBytes, runtimeGuestBytes] = await Promise.all([
  readFile(componentPath),
  readFile(runtimeGuestPath),
]);

// Pre-compute the async sub-feature signals (Ed25519 in SubtleCrypto
// today) so the sync WIT probes can answer honestly.
const asyncCache = await runAsyncSubfeatureProbes();

// Register built-in presence + sub-feature probes first, then real
// shim probes on top — the shim probe overwrites the built-in for
// that package. Every `@tegmentum/browser-<name>-js` package that
// ships a `probe(env)` export goes here.
const registry = registerBuiltinProbes(new ProbeRegistry(), asyncCache)
  .register("browser:webgpu@0.9.0", webgpuProbe)
  .register("browser:fetch", fetchProbe)
  .register("browser:crypto", cryptoProbe)
  .register("browser:storage", storageProbe)
  .register("browser:service-worker", serviceWorkerProbe);

// In Node, `navigator` and `document` are absent; every probe that
// looks for them will return `browser-missing`, which is the correct
// answer for this environment. Pass an empty env so the probe fallback
// to `typeof navigator !== 'undefined'` still works when it does exist
// (Node 21+ has a partial `navigator`).
const env = {
  navigator: typeof navigator !== "undefined" ? navigator : undefined,
  document: typeof document !== "undefined" ? document : undefined,
};

const { browser: results, environment } = await detectBrowser({
  componentBytes,
  runtimeGuestBytes,
  registry,
  env,
});

console.log(`browser-detector ran ${results.length} probes`);
for (const r of results) {
  const subs = r.subfeatures.length
    ? ` [${r.subfeatures.map((s) => `${s.name}=${s.state}`).join(", ")}]`
    : "";
  console.log(`  ${r.package_.padEnd(38)} ${r.state}${subs}`);
}
console.log("\nenvironment snapshot:");
for (const [name, value] of Object.entries(environment)) {
  console.log(`  ${name.padEnd(30)} ${value}`);
}
