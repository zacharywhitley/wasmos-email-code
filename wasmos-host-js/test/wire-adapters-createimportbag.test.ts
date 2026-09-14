/**
 * End-to-end shape compat check for the browser:fetch-async /
 * browser:websocket-async wire adapters against real wit-js-bindgen
 * output.
 *
 * Runs `wit-js-bindgen --role implementer` at test-setup time on the
 * browser-wit sources, imports the generated `createImportBag`, and
 * verifies our `makeFetchAsyncWireImpl` / `makeWebsocketAsyncWireImpl`
 * factories produce impl bags the generator accepts — the missing
 * end-to-end guard that catches shape drift (kebab/camelCase mismatch,
 * method-name changes, resource shape changes) before it reaches
 * consumers.
 *
 * Skips cleanly if:
 *   - `wit-js-bindgen` isn't on PATH
 *   - `../browser-wit/` isn't checked out next to this repo
 *
 * Not part of the default suite's guarantees on freshly-cloned CI
 * runners, but hard-fails on drift when the toolchain is present.
 */
import { execFileSync } from 'node:child_process'
import { existsSync, mkdirSync, mkdtempSync, cpSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { describe, expect, test } from 'vitest'

import {
  makeFetchAsyncWireImpl,
} from '../src/fetch-async-wire.js'
import {
  makeWebsocketAsyncWireImpl,
} from '../src/websocket-async-wire.js'

const BROWSER_WIT = resolve(process.cwd(), '..', 'browser-wit')

function haveGenerator(): boolean {
  try {
    execFileSync('wit-js-bindgen', ['--help'], { stdio: 'ignore' })
    return true
  } catch {
    return false
  }
}

function haveBrowserWit(): boolean {
  return existsSync(join(BROWSER_WIT, 'fetch-async.wit')) &&
    existsSync(join(BROWSER_WIT, 'websocket-async.wit')) &&
    existsSync(join(BROWSER_WIT, 'web-stream.wit'))
}

// Package-with-deps layout that wit-parser accepts: <root>/<wit>.wit
// for the main package, deps/<name>/<wit>.wit for each dep package.
function stageDep(root: string, depName: string, witFiles: string[]): void {
  const depDir = join(root, 'deps', depName)
  mkdirSync(depDir, { recursive: true })
  for (const f of witFiles) cpSync(join(BROWSER_WIT, f), join(depDir, f))
}

function stageFetch(): { root: string; out: string } {
  const root = mkdtempSync(join(tmpdir(), 'wire-adapter-fabind-'))
  cpSync(join(BROWSER_WIT, 'fetch-async.wit'), join(root, 'fetch-async.wit'))
  stageDep(root, 'web-stream', ['web-stream.wit'])
  const out = join(root, 'out')
  execFileSync(
    'wit-js-bindgen',
    ['--world', 'fetch-async-host', '--role', 'implementer', '--out', out, '.'],
    { cwd: root, stdio: 'ignore' },
  )
  return { root, out }
}

function stageWebsocket(): { root: string; out: string } {
  const root = mkdtempSync(join(tmpdir(), 'wire-adapter-wsbind-'))
  cpSync(join(BROWSER_WIT, 'websocket-async.wit'), join(root, 'websocket-async.wit'))
  stageDep(root, 'web-stream', ['web-stream.wit'])
  const out = join(root, 'out')
  execFileSync(
    'wit-js-bindgen',
    ['--world', 'websocket-async-host', '--role', 'implementer', '--out', out, '.'],
    { cwd: root, stdio: 'ignore' },
  )
  return { root, out }
}

// Mock memory provider — createImportBag only needs the two methods
// to be present at construction; the returned import functions call
// them lazily on invoke.
function makeMockMemoryProvider(): { memory: () => WebAssembly.Memory; realloc: (o: number, os: number, a: number, ns: number) => number } {
  const mem = new WebAssembly.Memory({ initial: 1 })
  return {
    memory: () => mem,
    realloc: (_o, _os, _a, _ns) => 0,
  }
}

const SUITE_ENABLED = haveGenerator() && haveBrowserWit()

describe.skipIf(!SUITE_ENABLED)('wire-adapter × createImportBag shape compat', () => {
  test('makeFetchAsyncWireImpl feeds createImportBag without missing-import errors', async () => {
    const { out } = stageFetch()
    const mod = await import(join(out, 'fetch-async-host.impl.mjs'))
    const bag = mod.createImportBag(
      {
        'browser:fetch-async/fetch-async@0.3.0': makeFetchAsyncWireImpl(),
      },
      makeMockMemoryProvider(),
    )
    // The wire adapter exposes these 5 imports the runtime lowers to.
    const iface = bag['browser:fetch-async/fetch-async@0.3.0']
    expect(iface).toBeDefined()
    expect(typeof iface['send-open']).toBe('function')
    expect(typeof iface['[method]in-flight.error']).toBe('function')
    expect(typeof iface['[method]in-flight.head']).toBe('function')
    expect(typeof iface['[method]in-flight.inbound']).toBe('function')
    expect(typeof iface['[method]in-flight.outbound']).toBe('function')
    expect(typeof iface['[resource-drop]in-flight']).toBe('function')
  })

  test('makeWebsocketAsyncWireImpl feeds createImportBag without missing-import errors', async () => {
    const { out } = stageWebsocket()
    const mod = await import(join(out, 'websocket-async-host.impl.mjs'))
    const bag = mod.createImportBag(
      {
        'browser:websocket-async/websocket-async@0.3.0': makeWebsocketAsyncWireImpl(),
      },
      makeMockMemoryProvider(),
    )
    const iface = bag['browser:websocket-async/websocket-async@0.3.0']
    expect(iface).toBeDefined()
    expect(typeof iface['connect']).toBe('function')
    expect(typeof iface['[method]connection.close']).toBe('function')
    expect(typeof iface['[method]connection.close-info']).toBe('function')
    expect(typeof iface['[method]connection.inbound']).toBe('function')
    expect(typeof iface['[method]connection.outbound']).toBe('function')
    expect(typeof iface['[resource-drop]connection']).toBe('function')
  })
})

// Enablement diagnostic — always emits, so a skipped run is legible.
describe('wire-adapter × createImportBag preflight', () => {
  test('reports enablement state', () => {
    if (!SUITE_ENABLED) {
      // eslint-disable-next-line no-console
      console.info(
        `[wire-adapters-createimportbag] skipped — generator=${haveGenerator()} browser-wit=${haveBrowserWit()}`,
      )
    }
    expect(typeof haveGenerator()).toBe('boolean')
  })
})
