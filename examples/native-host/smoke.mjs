// Phase 4.3 smoke — drive @wasmos/native-primitives routers under Node.
//
// Verifies each wasmos:native-* router round-trips cleanly through
// the byte-frame codec in a plain Node runtime (no wasm host, no
// wasmtime; this exercises the JS seam only).  The Rust
// wasi-native-* components in components/wasi-native-* are what
// actually compose with real wasm; this script proves the JS seam
// half of Phase 4.3.

import { createNativePrimitivesRegistrations } from '@wasmos/native-primitives'
import { encodeFrame, decodeFrame } from '@wasmos/codec'

async function callRouter(reg, funcIdx, args) {
  const router = reg.makeRouter()
  const result = await router(funcIdx, encodeFrame(args))
  return decodeFrame(result)
}

const regs = createNativePrimitivesRegistrations({
  env: { env: { FOO: 'bar', HOST: 'node' }, args: ['smoke'] },
  console: {},
  file: undefined,
  includeFetch: true,
})

const byIface = Object.fromEntries(regs.map(r => [r.interfaceName, r]))

async function main() {
  // env.get-env
  const envReg = byIface['wasmos:native/env@0.1.0']
  const envOut = await callRouter(envReg, 0, [])
  const envItems = envOut[0].items
  console.log(`env: ${envItems.length} pairs (expected 2)`)
  if (envItems.length !== 2) throw new Error('env pair count mismatch')

  // env.get-args
  const argsOut = await callRouter(envReg, 1, [])
  const argItems = argsOut[0].items
  console.log(`args: ${argItems.length} entries (expected 1)`)
  if (argItems.length !== 1 || argItems[0].val !== 'smoke') {
    throw new Error('args mismatch')
  }

  // clock.wall-now-ns
  const clockReg = byIface['wasmos:native/clock@0.1.0']
  const wallOut = await callRouter(clockReg, 0, [])
  const wallNs = wallOut[0].val
  console.log(`clock.wall-now-ns: ${wallNs}`)
  if (typeof wallNs !== 'bigint' || wallNs <= 0n) {
    throw new Error('wall-now-ns not a positive bigint')
  }

  // clock.monotonic-now-ns
  const monoOut = await callRouter(clockReg, 1, [])
  console.log(`clock.monotonic-now-ns: ${monoOut[0].val}`)

  // crypto.random-bytes
  const cryptoReg = byIface['wasmos:native/crypto@0.1.0']
  const rndOut = await callRouter(cryptoReg, 0, [{ tag: 'u64', val: 32n }])
  const rndBytes = rndOut[0].items
  console.log(`crypto.random-bytes(32): ${rndBytes.length} bytes`)
  if (rndBytes.length !== 32) throw new Error('random-bytes length mismatch')

  // console.write-stdout (routes to process.stdout.write by default)
  const consoleReg = byIface['wasmos:native/console@0.1.0']
  const hello = Array.from(new TextEncoder().encode('(from wasmos:native-console)\n'),
      b => ({ tag: 'u8', val: b }))
  await callRouter(consoleReg, 0, [{ tag: 'list', items: hello }])

  // file.list-preopens
  const fileReg = byIface['wasmos:native/file@0.1.0']
  const preopensOut = await callRouter(fileReg, 0, [])
  console.log(`file.list-preopens: ${preopensOut[0].items.length} (empty backend)`)

  // fetch — construct is enough to prove it's wired; we don't make a request
  const fetchReg = byIface['wasmos:native/fetch@0.1.0']
  console.log(`fetch: ${fetchReg.numFuncs}-slot router registered`)

  console.log('\nall six wasmos:native-* routers OK under Node')
}

await main()
