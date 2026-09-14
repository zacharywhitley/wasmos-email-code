import { test } from '@playwright/test'
test.setTimeout(60000)
test('dump loop_recv_reply result', async ({ page }) => {
  page.on('pageerror', (err) => console.log(`[PAGE ERROR]`, err.message))
  await page.goto('/')
  await page.waitForFunction(
    () => ((window as unknown as { girderResults?: Record<string, unknown> }).girderResults ?? {})['loop_recv_reply'] !== undefined,
    undefined,
    { timeout: 45000 }
  )
  const r = await page.evaluate(() =>
    (window as unknown as { girderResults: Record<string, unknown> }).girderResults['loop_recv_reply']
  )
  console.log('[dump]', JSON.stringify(r, null, 2))
})
