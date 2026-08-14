import { test, expect, type Page } from '@playwright/test'

async function girderResult(page: Page, name: string) {
  await page.goto('/')
  await page.waitForFunction(
    (n) => ((window as unknown as { girderResults?: Record<string, unknown> }).girderResults ?? {})[n] !== undefined,
    name,
    { timeout: 30000 }
  )
  return page.evaluate(
    (n) =>
      (
        window as unknown as {
          girderResults: Record<string, { ok: boolean; error?: string } & Record<string, unknown>>
        }
      ).girderResults[n],
    name
  )
}

// S13 #2 gate `c13_host_import_plugin` (increment 2): a girder turn-actor that
// *calls* girder:actor/host (self-ref / log / send) runs in the browser with the
// host implemented as a TS plugin on the polyfill (additionalImports). Proves
// the custom-import wiring round-trips: the returned text is derived from the
// host-provided name (self-ref), and log + send reached the host.
test('c13_host_import_plugin: a host-calling actor drives girder:actor/host in the browser', async ({
  page,
}) => {
  const result = await girderResult(page, 'host_import')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  // self-ref round-tripped the host-assigned name into the guest's reply.
  expect(result.text).toBe('hello from greeter')
  // log() reached the host plugin.
  expect(result.logs).toEqual([{ level: 'info', msg: 'greet: handling a message' }])
  // fire-and-forget send() reached the host plugin with the guest's payload.
  expect(result.sends).toEqual([{ to: 'greeter', messageType: 'noticed', payload: 'payload-xyz' }])
})
