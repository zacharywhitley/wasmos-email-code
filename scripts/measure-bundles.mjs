#!/usr/bin/env node
/**
 * Bundle-size regression guard for the `./browser` vs
 * `./browser/continuity-only` split.
 *
 * The full `./browser` entry re-exports `ComponentLinker` and friends
 * through `host-js.ts`. `host-js.ts` transitively imports `caps.ts`
 * (for `ComponentLinker.grantCap`), and `caps.ts` statically imports
 * from `@tegmentum/wasi-polyfill/*`. Embedders that only need the
 * continuity + KV surface can reach for `./browser/continuity-only`
 * instead and skip the wasi-polyfill chunk entirely.
 *
 * ## What "size" this script measures
 *
 * Two numbers per entry:
 *
 *  - **Bundled output.** The `.js` size esbuild emits when it walks
 *    the entry with the polyfill package inlined. Post-tree-shaking,
 *    post-dead-code-elimination. Models what a browser bundler
 *    actually ships to the browser after aggressive stripping.
 *  - **Raw inputs.** The total size of every source file esbuild had
 *    to LOAD to produce that output. Pre-tree-shaking. Models the
 *    parse + compile pressure the bundler puts on cold start, and
 *    the ceiling of the download+parse work a naive bundler would
 *    do. The browser demo agent's ~700 KB dead-surface report was
 *    a raw-input measurement (source maps + minification widen the
 *    fixture's downstream number further).
 *
 * The threshold is enforced against RAW INPUTS because the narrow
 * subpath's job is to keep the wasi-polyfill package OUT of the
 * import graph — that's the number-of-bytes-loaded-into-memory
 * property, which a tree-shaker can't undo. If a regression adds
 * back the wasi-polyfill imports, the raw-inputs number jumps by
 * ~365 KiB immediately, well above the floor.
 *
 * Fails with exit-1 if the narrow entry's raw-input footprint is
 * not at least MIN_DELTA_BYTES smaller than the full entry's.
 */

import { dirname, join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'
import * as esbuild from 'esbuild'

const REPO_DIR = join(dirname(fileURLToPath(import.meta.url)), '..')
const DIST_DIR = join(REPO_DIR, 'dist')

// Minimum raw-input bytes the narrow entry must save vs. the full
// entry. Measured against the metafile's `inputs` map, which counts
// every source file esbuild had to LOAD before tree-shaking.
//
// The full entry pulls in ~365 KiB of `@tegmentum/wasi-polyfill`
// sources through the `caps.ts → wasi-polyfill/wasip2/*` static
// import chain; the narrow entry drops all of that. 200 KiB is a
// conservative floor because plugin content in wasi-polyfill's
// filesystem index alone weighs 107 KiB — any regression that
// re-adds even a partial slice of the polyfill surface would
// obviously push the delta below the floor.
const MIN_DELTA_BYTES = 200 * 1024

// esbuild plugin that treats Node-only imports (`node:*`,
// `fs/promises`, `@bytecodealliance/jco`, ...) as external. The
// polyfill package reaches for those from paths a browser bundle
// never runs (the introspect helpers). Downstream browser bundlers
// do the same thing via `resolve.fallback` shims.
const stubNodeOnly = {
  name: 'stub-node-only',
  setup(build) {
    const nodeOnly = [
      /^node:/,
      /^fs\/promises$/,
      /^fs$/,
      /^path$/,
      /^url$/,
      /^os$/,
      /^stream$/,
      /^worker_threads$/,
      /^@bytecodealliance\/jco/,
    ]
    for (const filter of nodeOnly) {
      build.onResolve({ filter }, (args) => ({ path: args.path, external: true }))
    }
  },
}

async function measure(entryFile) {
  const entryPath = join(DIST_DIR, entryFile)
  const result = await esbuild.build({
    entryPoints: [entryPath],
    bundle: true,
    write: false,
    format: 'esm',
    platform: 'browser',
    target: 'es2022',
    metafile: true,
    plugins: [stubNodeOnly],
    logLevel: 'silent',
    absWorkingDir: REPO_DIR,
  })
  const outputBytes = result.outputFiles[0].contents.byteLength
  let inputBytes = 0
  const inputs = []
  for (const [file, info] of Object.entries(result.metafile.inputs)) {
    inputBytes += info.bytes
    inputs.push({ file, bytes: info.bytes })
  }
  inputs.sort((a, b) => b.bytes - a.bytes)
  return { entryFile, outputBytes, inputBytes, inputs }
}

function formatBytes(n) {
  if (n < 1024) return `${n} B`
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KiB`
  return `${(n / (1024 * 1024)).toFixed(2)} MiB`
}

function reportInputs(entry) {
  console.log(`\n${entry.entryFile} — top raw-input sources:`)
  for (const { file, bytes } of entry.inputs.slice(0, 6)) {
    console.log(`  ${formatBytes(bytes).padStart(10)}  ${file}`)
  }
  if (entry.inputs.length > 6) {
    const remaining = entry.inputs
      .slice(6)
      .reduce((acc, { bytes }) => acc + bytes, 0)
    console.log(`  ${formatBytes(remaining).padStart(10)}  (${entry.inputs.length - 6} more files)`)
  }
}

const full = await measure('browser.js')
const narrow = await measure('browser-continuity-only.js')

console.log('\nBundle-size summary (esbuild, browser platform):\n')
const header = 'entry'.padEnd(38) + 'raw inputs'.padStart(12) + 'bundled'.padStart(14)
console.log(`  ${header}`)
console.log(`  ${'-'.repeat(header.length)}`)
console.log(
  `  ${'FULL   /browser'.padEnd(38)}${formatBytes(full.inputBytes).padStart(12)}${formatBytes(full.outputBytes).padStart(14)}`,
)
console.log(
  `  ${'NARROW /browser/continuity-only'.padEnd(38)}${formatBytes(narrow.inputBytes).padStart(12)}${formatBytes(narrow.outputBytes).padStart(14)}`,
)

reportInputs(full)
reportInputs(narrow)

const inputDelta = full.inputBytes - narrow.inputBytes
const outputDelta = full.outputBytes - narrow.outputBytes
const inputPct = full.inputBytes === 0 ? 0 : (inputDelta / full.inputBytes) * 100
const outputPct = full.outputBytes === 0 ? 0 : (outputDelta / full.outputBytes) * 100

console.log(
  `\nRaw-input delta:  ${formatBytes(inputDelta)} saved (${inputPct.toFixed(1)}%)`,
)
console.log(
  `Bundled   delta:  ${formatBytes(outputDelta)} saved (${outputPct.toFixed(1)}%)`,
)

if (inputDelta < MIN_DELTA_BYTES) {
  console.error(
    `\nFAIL: expected /browser/continuity-only to save at least ` +
      `${formatBytes(MIN_DELTA_BYTES)} of raw inputs vs /browser, got ${formatBytes(inputDelta)}.`,
  )
  console.error(
    'A regression here usually means the narrow entry started ' +
      'importing from `host-js.ts` or `caps.ts` (either directly ' +
      'or transitively). Both pull in the `@tegmentum/wasi-polyfill` ' +
      'chunk the narrow subpath is meant to skip.',
  )
  process.exit(1)
}

console.log('\nOK: narrow subpath raw-input savings meet the threshold.')
