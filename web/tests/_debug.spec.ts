import { test } from '@playwright/test'
test.setTimeout(300000)
test('capture all', async ({ page }) => {
  page.on('pageerror', (err) => console.log(`[PAGE ERROR]`, err.message))
  await page.goto('/')
  await page.waitForFunction(() => document.getElementById('status')?.textContent?.startsWith('PASS') || document.getElementById('status')?.textContent === 'FAIL', { timeout: 240000 })
  const r = await page.evaluate(() => (window as any).girderResults)
  const pass: string[] = []
  const fail: Array<[string, string]> = []
  for (const [k, v] of Object.entries(r || {})) {
    if ((v as any).ok === true) pass.push(k)
    else fail.push([k, (v as any).error?.split('\n')[0] || JSON.stringify(v).substring(0, 250)])
  }
  console.log('PASS:', pass)
  console.log('FAIL:')
  for (const [k, err] of fail) console.log(`  ${k}: ${err}`)
})
