// esbuild pipeline for the WasmOS deployment-boot loader.
//
// Produces two shippable ES modules under dist/:
//
//   dist/wasmos-deployment-boot-<hash>.js   — page-scope entry (src/index.ts).
//                                             Loaded by the top-level HTML via
//                                             <script src=... integrity="sha256-...">.
//   dist/wasmos-sw-<hash>.js                 — Service Worker script (src/sw.ts) with
//                                             the digest.ts pure functions inlined
//                                             (a SW is a separate execution context
//                                             and cannot share modules with the
//                                             page scope — see ADR-0017 §7.1).
//
// Plain-named copies (dist/wasmos-deployment-boot.js, dist/wasmos-sw.js) are
// also written for local development where a stable path is more convenient
// than chasing digests. The content-addressed variants are byte-identical
// copies — a deployer serves either and points <script integrity="..."> at
// the digest recorded in build-info.json.
//
// dist/build-info.json is the manifest a deployer consumes to populate
// the SRI attribute:
//
//   {
//     "boot": {
//       "filename": "wasmos-deployment-boot-<hash>.js",
//       "sha256":   "<full 64-hex>",
//       "sri":      "sha256-<base64>",
//       "bytes":    <int>
//     },
//     "sw":   { ... same shape ... },
//     "builtAt": "<ISO-8601>"
//   }

import { build } from "esbuild";
import { createHash } from "node:crypto";
import { mkdir, rm, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { brotliCompressSync, constants as zlibConstants } from "node:zlib";

const HERE = dirname(fileURLToPath(import.meta.url));
const DIST = resolve(HERE, "dist");

const SHORT_HASH_LEN = 12;

/**
 * Bundle a single entry into an ES module. Returns the JS bytes and the
 * sourcemap bytes; nothing is written to disk here.
 */
async function bundleEntry(entryFile, outBaseName) {
  const result = await build({
    entryPoints: [resolve(HERE, entryFile)],
    bundle: true,
    format: "esm",
    platform: "browser",
    target: "es2022",
    minify: true,
    sourcemap: "external",
    // outfile controls the sourceMappingURL comment esbuild appends to
    // the JS output. Pointing at `<base>.js` keeps the map lookup
    // sibling-relative regardless of which filename variant is served
    // (plain or content-addressed) — both live in the same dir.
    outfile: `${outBaseName}.js`,
    write: false,
    logLevel: "warning",
    legalComments: "none",
  });

  const jsFile = result.outputFiles.find((f) => f.path.endsWith(".js"));
  const mapFile = result.outputFiles.find((f) => f.path.endsWith(".js.map"));
  if (!jsFile || !mapFile) {
    throw new Error(
      `esbuild did not emit both .js and .js.map for ${entryFile}`,
    );
  }
  return { js: jsFile.contents, map: mapFile.contents };
}

/**
 * Hash-and-write. Emits two byte-identical `.js` files (plain +
 * content-addressed) and one `.js.map` under `<baseName>.js.map` — the
 * sourceMappingURL comment esbuild embedded points there, so both `.js`
 * variants resolve their map to the same sibling file.
 */
async function writeArtifact(baseName, js, map) {
  const sha256 = createHash("sha256").update(js).digest();
  const hex = sha256.toString("hex");
  const b64 = sha256.toString("base64");
  const shortHash = hex.slice(0, SHORT_HASH_LEN);
  const hashedName = `${baseName}-${shortHash}.js`;

  await writeFile(resolve(DIST, `${baseName}.js`), js);
  await writeFile(resolve(DIST, hashedName), js);
  await writeFile(resolve(DIST, `${baseName}.js.map`), map);

  // Brotli-precompressed variants. Serving `.br` alongside the plain
  // file is what nginx / most CDNs will pick up via
  // `Vary: Accept-Encoding`. Compressed at maximum quality — this is
  // a build-time cost paid once, not a serving-time cost.
  const brotli = brotliCompressSync(js, {
    params: {
      [zlibConstants.BROTLI_PARAM_QUALITY]: zlibConstants.BROTLI_MAX_QUALITY,
      [zlibConstants.BROTLI_PARAM_MODE]: zlibConstants.BROTLI_MODE_TEXT,
    },
  });
  await writeFile(resolve(DIST, `${baseName}.js.br`), brotli);
  await writeFile(resolve(DIST, `${hashedName}.br`), brotli);

  return {
    filename: hashedName,
    sha256: hex,
    sri: `sha256-${b64}`,
    bytes: js.length,
    brotliBytes: brotli.length,
  };
}

await rm(DIST, { recursive: true, force: true });
await mkdir(DIST, { recursive: true });

const [bootBundle, swBundle] = await Promise.all([
  bundleEntry("src/index.ts", "wasmos-deployment-boot"),
  bundleEntry("src/sw.ts", "wasmos-sw"),
]);

const boot = await writeArtifact("wasmos-deployment-boot", bootBundle.js, bootBundle.map);
const sw = await writeArtifact("wasmos-sw", swBundle.js, swBundle.map);

const buildInfo = {
  boot,
  sw,
  builtAt: new Date().toISOString(),
};
await writeFile(
  resolve(DIST, "build-info.json"),
  JSON.stringify(buildInfo, null, 2) + "\n",
);

// eslint-disable-next-line no-console
console.log(
  [
    `[build] wrote dist/${boot.filename} (${boot.bytes} bytes, ${boot.brotliBytes} br, ${boot.sri})`,
    `[build] wrote dist/${sw.filename} (${sw.bytes} bytes, ${sw.brotliBytes} br, ${sw.sri})`,
    `[build] build-info.json recorded both digests`,
  ].join("\n"),
);
