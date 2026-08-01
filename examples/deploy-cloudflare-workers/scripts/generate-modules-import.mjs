#!/usr/bin/env node
// Codegen for `src/generated/modules.ts`.
//
// # Why this exists
//
// The Cloudflare Workers demo pre-registers every core module a
// workload embeds by SHA-256 hash so the runtime-guest's
// `host-compile` primitive can short-circuit to a pre-supplied
// `WebAssembly.Module` handle (workerd bans dynamic Wasm compile).
// Each hash needs three lines of hand-written boilerplate:
//
//   * a `.wasm` import (CompiledWasm rule → WebAssembly.Module)
//   * a `.wasmbin` import (Data rule → ArrayBuffer)
//   * an entry in `modulesByHash` and `bytesByHash`
//
// Adding a core module to a workload therefore meant hand-editing
// `src/index.ts` — easy to forget, easy to typo. This script reads
// the decomposer's manifest.json (schema v2, per Task-97) and emits
// `src/generated/modules.ts` with all three pieces generated. Run
// after `wasmcm-decompose` and before `wrangler dev` / `wrangler
// deploy`.
//
// # Usage
//
//   node scripts/generate-modules-import.mjs
//   # or
//   npm run generate:modules
//
// The script is idempotent: re-running with the same manifest yields
// a byte-identical `src/generated/modules.ts` (module entries are
// emitted in manifest order, which is deterministic).
//
// # Dependencies
//
// Node ≥ 18 built-ins only (`node:fs`, `node:path`, `node:url`). No
// npm deps added to the Workers demo package.json.

import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { dirname, join, resolve, relative, posix } from 'node:path';
import { fileURLToPath } from 'node:url';

const scriptDir = dirname(fileURLToPath(import.meta.url));
const demoDir = resolve(scriptDir, '..');
// v3 decomposer output directory. The v2 dir
// (`form-recovery-decomposed/`) is still around for a rollback if
// needed; production consumes v3 for the compressed-sidecar size win.
const manifestPath = join(demoDir, 'wasm', 'form-recovery-decomposed-v3', 'manifest.json');
const generatedDir = join(demoDir, 'src', 'generated');
const outputPath = join(generatedDir, 'modules.ts');

const manifest = JSON.parse(readFileSync(manifestPath, 'utf8'));

if (typeof manifest.version !== 'number') {
  throw new Error(`manifest at ${manifestPath} is missing 'version' — is it a wasmcm-decompose output?`);
}
if (!Array.isArray(manifest.core_modules)) {
  throw new Error(`manifest at ${manifestPath} is missing 'core_modules' array`);
}
if (manifest.version < 2) {
  throw new Error(
    `manifest.version=${manifest.version} is not supported — this codegen expects the v2 ` +
      `schema (bytes_path per core module) or newer. Re-run wasmcm-decompose against wasm-cm's ` +
      `post-Task-95 branch.`,
  );
}
// v3-specific detection. When manifest.compression is set, we
// prefer to inline the `.wasmbin.<ext>` (compressed) mirror rather
// than the `.wasmbin` raw mirror — that's the size win. The loader
// decompresses at boot via DecompressionStream.
const compression = typeof manifest.compression === 'string' ? manifest.compression : null;
const useCompressed = compression !== null;

// Each hash gets a stable JS identifier for its two imports. First 8
// hex chars of the SHA-256 is far more than enough entropy for a
// per-workload manifest (a workload with 2^32 distinct core modules
// is not a thing), but we still detect collisions and bail loudly
// rather than silently emitting duplicate identifiers.
const identifierByHash = new Map();
const usedIdentifiers = new Set();
for (const entry of manifest.core_modules) {
  if (typeof entry.hash !== 'string' || entry.hash.length !== 64) {
    throw new Error(
      `manifest core_modules entry has invalid hash '${entry.hash}' (expected 64-char hex-encoded SHA-256)`,
    );
  }
  const identifier = `core_${entry.hash.slice(0, 8)}`;
  if (usedIdentifiers.has(identifier)) {
    throw new Error(
      `hash prefix collision on '${identifier}' — two entries share the same first 8 hex ` +
        `chars. Widen the identifier slice in scripts/generate-modules-import.mjs.`,
    );
  }
  usedIdentifiers.add(identifier);
  identifierByHash.set(entry.hash, identifier);
}

// Relative path from the generated file to the manifest directory.
// Manifest entry paths are relative to the manifest itself, so we
// compose them onto this base.
const manifestDir = dirname(manifestPath);
const relFromGeneratedToManifestDir = relative(generatedDir, manifestDir);
// Force POSIX separators for the emitted TS (Windows would otherwise
// produce backslashes that TS/wrangler don't like in specifiers).
const baseSpecifier = relFromGeneratedToManifestDir.split(/[\\/]/).join(posix.sep);

const importLines = [];
const moduleEntries = [];
const bytesEntries = [];
for (const entry of manifest.core_modules) {
  const identifier = identifierByHash.get(entry.hash);
  if (typeof entry.path !== 'string' || !entry.path.endsWith('.wasm')) {
    throw new Error(`manifest entry for hash ${entry.hash} has non-.wasm 'path': ${entry.path}`);
  }
  // v3: prefer the compressed sidecar when the manifest says one
  // exists. Falls back to the raw `.wasmbin` for v2 manifests (or v3
  // manifests emitted with `--compress none`).
  let bytesField;
  let bytesFieldName;
  if (useCompressed) {
    if (typeof entry.compressed_bytes_path !== 'string') {
      throw new Error(
        `manifest entry for hash ${entry.hash} declares compression='${compression}' but has no ` +
          `'compressed_bytes_path' — re-run wasmcm-decompose --compress ${compression}.`,
      );
    }
    bytesField = entry.compressed_bytes_path;
    bytesFieldName = 'compressed_bytes_path';
  } else {
    if (typeof entry.bytes_path !== 'string' || !entry.bytes_path.endsWith('.wasmbin')) {
      throw new Error(
        `manifest entry for hash ${entry.hash} has missing / non-.wasmbin 'bytes_path': ${entry.bytes_path}. ` +
          `Manifest schema v2+ requires bytes_path — re-run wasmcm-decompose.`,
      );
    }
    bytesField = entry.bytes_path;
    bytesFieldName = 'bytes_path';
  }
  const wasmSpecifier = posix.join(baseSpecifier, entry.path);
  const bytesSpecifier = posix.join(baseSpecifier, bytesField);
  importLines.push(`import ${identifier}_module from '${wasmSpecifier}';`);
  // Suffix the `_bytes` binding with `_compressed` when we picked the
  // compressed mirror so a reader of the generated file can tell at a
  // glance which flavor the demo is loading.
  const bytesBinding = useCompressed ? `${identifier}_bytes_compressed` : `${identifier}_bytes`;
  importLines.push(`import ${bytesBinding} from '${bytesSpecifier}';  // ${bytesFieldName}`);
  moduleEntries.push(`  '${entry.hash}': ${identifier}_module,`);
  bytesEntries.push(`  '${entry.hash}': ${bytesBinding},`);
}

// The stripped-component payload — emit either the raw or the
// compressed variant to match the sidecar choice. Adding both would
// bloat the deploy for a marginal win; if a consumer really wants
// both, they can maintain a hand-edit.
let strippedRelPath;
let strippedFieldName;
if (useCompressed) {
  if (typeof manifest.stripped_compressed_path !== 'string') {
    throw new Error(
      `manifest declares compression='${compression}' but has no 'stripped_compressed_path' — ` +
        `re-run wasmcm-decompose --compress ${compression}.`,
    );
  }
  strippedRelPath = manifest.stripped_compressed_path;
  strippedFieldName = 'stripped_compressed_path';
} else {
  strippedRelPath = 'component-stripped.wasmbin';
  strippedFieldName = '(raw, implied path)';
}
const strippedBinding = useCompressed
  ? 'strippedComponent_compressedBytes'
  : 'strippedComponent_rawBytes';
const strippedSpecifier = posix.join(baseSpecifier, strippedRelPath);
importLines.push(`import ${strippedBinding} from '${strippedSpecifier}';  // ${strippedFieldName}`);

const output = `// @generated by scripts/generate-modules-import.mjs — DO NOT EDIT.
//
// Regenerate with:
//   npm run generate:modules
//
// Source: wasm/form-recovery-decomposed-v3/manifest.json
//         (schema v${manifest.version}, ${manifest.core_modules.length} core module${manifest.core_modules.length === 1 ? '' : 's'})
// Component hash: ${manifest.component_hash}
// Compression: ${compression ?? 'none'}
//
// Adding a new core module to the workload: re-run wasmcm-decompose
// (or \`npm run prep\`) and this file will be regenerated to match.

import manifestJson from '${posix.join(baseSpecifier, 'manifest.json')}';
${importLines.join('\n')}

/**
 * Subset of the wasmcm-decompose manifest schema the Workers demo
 * consumes at runtime. Kept as a local interface so the demo has no
 * cross-repo type dep on wasmcm-decompose.
 */
export interface DecomposeManifest {
  version: number;
  component_hash: string;
  /** v3 field — "brotli" | "gzip" | null. */
  compression?: string | null;
  /** v3 field — path to the compressed stripped component. */
  stripped_compressed_path?: string;
  /** v3 field — size of the compressed stripped component. */
  stripped_compressed_size?: number;
  /** v3 field — size of the raw stripped component. */
  stripped_size?: number;
  core_modules: Array<{
    hash: string;
    path: string;
    /** v2 field — relative path to the raw-bytes mirror of the sidecar. */
    bytes_path?: string;
    size: number;
    /** v3 field — relative path to the COMPRESSED-bytes mirror. */
    compressed_bytes_path?: string;
    /** v3 field — size of the compressed sidecar. */
    compressed_bytes_size?: number;
  }>;
}

/** Parsed manifest, typed. */
export const manifest: DecomposeManifest = manifestJson as DecomposeManifest;

/**
 * Pre-compiled \`WebAssembly.Module\` per hash — one entry per unique
 * core module the workload embeds. The runtime-guest's
 * \`host-compile\` primitive short-circuits against this map (via
 * \`preRegisterPrecompiledModules\`) so workerd's dynamic-compile ban
 * never triggers.
 */
export const modulesByHash: Record<string, WebAssembly.Module> = {
${moduleEntries.join('\n')}
};

/**
 * Bytes per hash — the runtime-guest splices these back into the
 * stripped component at parse time (v2 \`wasmcm_parse_v2\` flow).
 *
 * When the manifest declares \`compression\`, these values are the
 * COMPRESSED sidecar bytes; the runtime loader
 * (\`preRegisterPrecompiledModules\`) detects that via the manifest
 * and decompresses via \`DecompressionStream(...)\` before handing
 * raw bytes to the runtime-guest.
 */
export const bytesByHash: Record<string, ArrayBuffer> = {
${bytesEntries.join('\n')}
};

/**
 * The stripped-component payload — either raw or compressed to
 * match \`manifest.compression\`. When compressed, callers pipe this
 * through \`decompressStrippedWithManifest(strippedComponentBytes, manifest)\`
 * before handing it to \`driver.parseComponent\`.
 */
export const strippedComponentBytes: ArrayBuffer = ${strippedBinding};
`;

mkdirSync(generatedDir, { recursive: true });
writeFileSync(outputPath, output);

console.log(
  `generate:modules → ${relative(demoDir, outputPath)} ` +
    `(${manifest.core_modules.length} core module${manifest.core_modules.length === 1 ? '' : 's'}, schema v${manifest.version})`,
);
