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

// S13 #2 gate `c13_worker_outbound_call` (worker -> main routing): a Tier-W actor
// is a full participant, not an isolated leaf. A caller-actor in a worker does a
// suspending host.call; the worker host plugin bridges it back to the main
// runtime (worker -> main over postMessage), the main scheduler runs the echo
// callee, and the reply is posted into the worker to resume it -> "OK:ping".
test('c13_worker_outbound_call: a worker actor calls back into the runtime', async ({ page }) => {
  const result = await girderResult(page, 'worker_outbound_call')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
})
