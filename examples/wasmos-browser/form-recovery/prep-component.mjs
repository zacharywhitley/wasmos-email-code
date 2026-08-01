#!/usr/bin/env node
// Rebuild the form-recovery component and copy it into this demo's
// publicDir. Run from anywhere:
//
//   node examples/wasmos-browser/form-recovery/prep-component.mjs
//
// The component builds against the target `wasm32-unknown-unknown` —
// see `.cargo/config.toml` in the workload crate for the rationale
// (no WASI imports, no wasm-bindgen, self-contained for the wasm-cm
// runtime-guest).

import { spawnSync } from 'node:child_process'
import { existsSync, copyFileSync, statSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const HERE = dirname(fileURLToPath(import.meta.url))
const BROWSER_DEMO = resolve(HERE, '..')
const WORKLOAD_CRATE = resolve(
  HERE,
  '..',
  '..',
  '..',
  '..',
  '..',
  'wasm-continuity',
  'crates',
  'wasm-continuity-example-form-recovery',
)

if (!existsSync(WORKLOAD_CRATE)) {
  console.error(
    `prep-component: expected workload crate at ${WORKLOAD_CRATE} — ` +
      'clone wasm-continuity next to wit-js-bindgen or edit the path in this script.',
  )
  process.exit(1)
}

console.log(`prep-component: cargo component build --release in ${WORKLOAD_CRATE}`)
const build = spawnSync(
  'cargo',
  ['component', 'build', '--release', '-p', 'wasm-continuity-example-form-recovery'],
  { cwd: WORKLOAD_CRATE, stdio: 'inherit' },
)
if (build.status !== 0) {
  console.error(`prep-component: cargo component build failed with exit code ${build.status}`)
  process.exit(build.status ?? 1)
}

// cargo-component drops the componentized `.wasm` under the workspace's
// target dir. `.cargo/config.toml` in the workload crate pins the
// target to `wasm32-unknown-unknown`.
const WASM_SRC = resolve(
  WORKLOAD_CRATE,
  '..',
  '..',
  'target',
  'wasm32-unknown-unknown',
  'release',
  'wasm_continuity_example_form_recovery.wasm',
)
if (!existsSync(WASM_SRC)) {
  console.error(`prep-component: expected component output at ${WASM_SRC} but it does not exist`)
  process.exit(1)
}

const WASM_DST = join(BROWSER_DEMO, 'runtime-guest', 'form-recovery.wasm')
copyFileSync(WASM_SRC, WASM_DST)
const dstStat = statSync(WASM_DST)
console.log(`prep-component: copied ${WASM_SRC}\n           → ${WASM_DST} (${dstStat.size} B)`)
