import { test } from '@playwright/test'
test.setTimeout(180000)
test('capture all', async ({ page }) => {
  page.on('pageerror', (err) => console.log(`[PAGE ERROR]`, err.message))
  await page.goto('/')
  // Poll the incrementally-populated window.girderResults for up to 60s.
  // If some scenario hangs the harness (JSPI infinite-await, etc.), we
  // still get the snapshot of what did complete rather than a bare
  // timeout with no diagnostic value.
  await page.waitForFunction(() => (window as any).girderResults !== undefined, { timeout: 30000 })
  await new Promise((resolve) => setTimeout(resolve, 60000))
  const r = await page.evaluate(() => (window as any).girderResults)
  const pass: string[] = []
  const fail: Array<[string, string]> = []
  const missing: string[] = []
  const expected = [
    'actor_turn', 'host_import', 'scheduler_relay', 'supervision', 'control_policy',
    'request_reply', 'actor_error', 'loop_recv_reply', 'control_one_for_all',
    'tier_w_turn', 'tier_w_terminate', 'proactive_tick', 'instantiate_template',
    'loop_restart', 'worker_routed', 'worker_deadline_restart', 'worker_outbound_call',
    'tier_a_fairness', 'tier_a_kill', 'tier_a_auto', 'tier_a_auto_component', 'tier_a_component_fair',
  ]
  for (const name of expected) {
    const v = (r || {})[name]
    if (v === undefined) missing.push(name)
    else if ((v as any).ok === true) pass.push(name)
    else fail.push([name, (v as any).error?.split('\n')[0] || JSON.stringify(v).substring(0, 250)])
  }
  console.log(`PASS (${pass.length}):`, pass)
  console.log(`FAIL (${fail.length}):`)
  for (const [k, err] of fail) console.log(`  ${k}: ${err}`)
  console.log(`MISSING/HUNG (${missing.length}):`, missing)
})
