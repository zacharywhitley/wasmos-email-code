import { test, expect } from '@playwright/test'

// S13 #2 gate `c13_actor_turn_in_browser` (D5): a girder turn-actor component,
// loaded in a real (headless Chromium) browser via @tegmentum/wasi-polyfill,
// completes one message turn. The runner sets window.girderResult; we assert
// the echo round-tripped. This is the browser-harness analogue of M0's first
// round-trip gate — an honest divergence from the c12_* Rust suite (D5).
test('c13_actor_turn_in_browser: a girder turn-actor runs one turn in the browser', async ({
  page,
}) => {
  const consoleErrors: string[] = []
  page.on('console', (m) => {
    if (m.type() === 'error') consoleErrors.push(m.text())
  })
  page.on('pageerror', (e) => consoleErrors.push(String(e)))

  await page.goto('/')
  await page.waitForFunction(
    () => (window as unknown as { girderResult?: unknown }).girderResult !== undefined,
    { timeout: 30000 }
  )

  const result = await page.evaluate(
    () =>
      (window as unknown as { girderResult: { ok: boolean; text?: string; error?: string } })
        .girderResult
  )

  // Surface a runner error verbatim before the boolean assertion.
  expect(result.error ?? '', `runner error / console: ${consoleErrors.join(' | ')}`).toBe('')
  expect(result.ok, `console: ${consoleErrors.join(' | ')}`).toBe(true)
  expect(result.text).toBe('hello girder in the browser')
})
