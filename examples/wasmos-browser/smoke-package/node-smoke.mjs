// Node-runnable subset of the acceptance test: resolve the package
// via its public export map, confirm the exported functions are
// callable, and boot the runtime-guest through the raw-bytes entry.
// Skipping only the `?url` asset import (which is Vite-specific).
//
// Run:
//   npm install
//   npm run smoke:node
//
// Green = the package can be `import`-ed from a sibling repo via a
// plain npm dep. That's the whole point of publishing.

import { readFile } from 'node:fs/promises'
import { createRequire } from 'node:module'

// Resolve the package's exports the same way any downstream consumer
// would.
const { bootRuntimeGuest, bootRuntimeGuestFromUrl, RuntimeGuestError } =
  await import('@tegmentum/wasmos-browser')

if (typeof bootRuntimeGuest !== 'function') {
  throw new Error('bootRuntimeGuest is not a function — barrel export broken')
}
if (typeof bootRuntimeGuestFromUrl !== 'function') {
  throw new Error('bootRuntimeGuestFromUrl is not a function — barrel export broken')
}
if (typeof RuntimeGuestError !== 'function') {
  throw new Error('RuntimeGuestError not exported — barrel export broken')
}
console.log('OK  barrel exports resolve')

// Resolve the wasm asset via the export map — this proves the
// `./runtime-guest.wasm` subpath is discoverable at the file-system
// layer even without Vite's `?url` transform on top.
const require = createRequire(import.meta.url)
const wasmPath = require.resolve('@tegmentum/wasmos-browser/runtime-guest.wasm')
console.log(`OK  runtime-guest.wasm resolves at ${wasmPath}`)

const bytes = new Uint8Array(await readFile(wasmPath))
const boot = await bootRuntimeGuest(bytes)

const rawExports = [
  'wasmcm_alloc',
  'wasmcm_free',
  'wasmcm_parse_v2',
  'wasmcm_register_host_provider',
  'wasmcm_instantiate_with_imports_v2',
  'wasmcm_call_export_v2',
  'cabi_realloc',
  'memory',
]
for (const name of rawExports) {
  const kind = typeof boot.ex[name]
  const ok = name === 'memory'
    ? boot.ex[name] instanceof WebAssembly.Memory
    : kind === 'function'
  console.log(`${ok ? 'OK ' : 'MISS'} export ${name}`)
  if (!ok) process.exit(1)
}

for (const name of ['registerHostProvider', 'parseComponent', 'instantiateWithImports', 'callExport']) {
  const ok = typeof boot.driver[name] === 'function'
  console.log(`${ok ? 'OK ' : 'MISS'} driver.${name}`)
  if (!ok) process.exit(1)
}

console.log(`\nOK  runtime-guest booted through the published export map`)
console.log(`    memory pages: ${boot.memory.buffer.byteLength / 65536}`)
