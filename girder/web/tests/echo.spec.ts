import { test, expect, type Page } from '@playwright/test'

// Read the named scenario result map the harness sets on window.girderResults.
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

// S13 #2 gate `c13_actor_turn_in_browser` (D5): a girder turn-actor component,
// loaded in headless Chromium via @tegmentum/wasmos-browser's runtime-guest
// driver, completes one message turn. The browser-harness analogue of M0's
// first round-trip gate — an honest divergence from the c12_* Rust suite (D5).
test('c13_actor_turn_in_browser: a girder turn-actor runs one turn in the browser', async ({
  page,
}) => {
  const result = await girderResult(page, 'actor_turn')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  expect(result.text).toBe('hello girder in the browser')
})
