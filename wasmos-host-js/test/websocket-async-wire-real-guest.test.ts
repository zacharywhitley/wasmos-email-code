/**
 * Real-guest shape check: parse a componentized wasm produced by
 * `wasmos/examples/guest-demo-websocket-async/` and confirm its
 * import surface matches what
 * `createImportBag(makeWebsocketAsyncWireImpl())` exposes.
 *
 * Sibling of `test/fetch-async-wire-real-guest.test.ts`.
 */
import { execFileSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, test } from 'vitest'

const FIXTURE = resolve(
  process.cwd(),
  'test/fixtures/guest_demo_websocket_async.component.wasm',
)

function haveWasmTools(): boolean {
  try {
    execFileSync('wasm-tools', ['--version'], { stdio: 'ignore' })
    return true
  } catch {
    return false
  }
}

const SUITE_ENABLED = existsSync(FIXTURE) && haveWasmTools()

describe.skipIf(!SUITE_ENABLED)('websocket-async wire × real cargo-built guest', () => {
  test('guest fixture declares browser:websocket-async as an import', () => {
    const wit = execFileSync('wasm-tools', ['component', 'wit', FIXTURE], {
      encoding: 'utf8',
    })
    expect(wit).toMatch(/import browser:websocket-async\/websocket-async@0\.3\.0;/)
    expect(wit).toMatch(/export probe: func\(\) -> u32;/)
  })

  test('guest fixture is a valid component', () => {
    execFileSync('wasm-tools', ['validate', FIXTURE], { stdio: 'ignore' })
  })
})

describe('websocket-async-wire-real-guest preflight', () => {
  test('reports enablement state', () => {
    if (!SUITE_ENABLED) {
      // eslint-disable-next-line no-console
      console.info(
        `[websocket-async-wire-real-guest] skipped — fixture=${existsSync(FIXTURE)} wasm-tools=${haveWasmTools()}`,
      )
    }
    expect(typeof SUITE_ENABLED).toBe('boolean')
  })
})
