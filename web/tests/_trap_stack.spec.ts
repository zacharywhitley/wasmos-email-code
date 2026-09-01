import { test } from '@playwright/test'
test.setTimeout(60000)
test('capture wasm trap stack', async ({ page }) => {
  page.on('pageerror', (err) => {
    console.log(`[PAGE ERROR] ${err.message}`)
    console.log(`[PAGE STACK]\n${err.stack}`)
  })
  page.on('console', (msg) => {
    const t = msg.text()
    if (t.includes('trap') || t.includes('memory access') || t.includes('caller') || t.startsWith('[')) {
      console.log(`[cons ${msg.type()}]`, t)
    }
  })
  await page.goto('/')
  await page.waitForFunction(
    () => ((window as unknown as { girderResults?: Record<string, unknown> }).girderResults ?? {})['loop_recv_reply'] !== undefined,
    undefined,
    { timeout: 45000 }
  )
})
