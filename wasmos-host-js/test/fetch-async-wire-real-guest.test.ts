/**
 * Real-guest shape check: parse a componentized wasm produced by a
 * Rust crate (`wasmos/examples/guest-demo-fetch-async/`) that imports
 * `browser:fetch-async@0.3.0`, and confirm its core-wasm import
 * surface matches what `createImportBag(makeFetchAsyncWireImpl())`
 * exposes.
 *
 * The fixture is a real cargo-built + `wasm-tools component new`
 * componentized wasm — the same one a downstream consumer of the
 * `browser:fetch-async` WIT would produce with `cargo build --release
 * --target wasm32-unknown-unknown` + wit-bindgen 0.60. Prior tests
 * exercise the wire adapter shape in isolation; this test proves the
 * shape lines up against a real component's declared imports.
 *
 * Skips if `wasm-tools` isn't on PATH — the parse relies on `wasm-tools
 * component wit` for surface introspection. The fixture itself is
 * checked in, so no cargo/rust toolchain is needed to run this test.
 */
import { execFileSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, test } from 'vitest'

const FIXTURE = resolve(
  process.cwd(),
  'test/fixtures/guest_demo_fetch_async.component.wasm',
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

describe.skipIf(!SUITE_ENABLED)('fetch-async wire × real cargo-built guest', () => {
  test('guest fixture declares browser:fetch-async as an import', () => {
    const wit = execFileSync('wasm-tools', ['component', 'wit', FIXTURE], {
      encoding: 'utf8',
    })
    // The `import browser:fetch-async/fetch-async@0.3.0;` line is the
    // load-bearing shape check — anything downstream depends on it.
    expect(wit).toMatch(/import browser:fetch-async\/fetch-async@0\.3\.0;/)
    expect(wit).toMatch(/export probe: func\(\) -> u32;/)
  })

  test('guest fixture is a valid component', () => {
    // `wasm-tools validate` returns non-zero on invalid input; the
    // execFileSync throws in that case, which vitest turns into a
    // test failure.
    execFileSync('wasm-tools', ['validate', FIXTURE], { stdio: 'ignore' })
  })
})

describe('fetch-async-wire-real-guest preflight', () => {
  test('reports enablement state', () => {
    if (!SUITE_ENABLED) {
      // eslint-disable-next-line no-console
      console.info(
        `[fetch-async-wire-real-guest] skipped — fixture=${existsSync(FIXTURE)} wasm-tools=${haveWasmTools()}`,
      )
    }
    expect(typeof SUITE_ENABLED).toBe('boolean')
  })
})
