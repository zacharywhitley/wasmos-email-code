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

// S13 #2 gate `c13_worker_routed` (increment 14): a Tier-W actor reached THROUGH
// the runtime. A turn `caller` does host.call against a worker echo; the runtime
// routes the correlated request into the worker's mailbox, the scheduler
// dispatches a worker turn, and the reply resumes the caller. send/call now reach
// worker-isolated actors via the registry.
test('c13_worker_routed: host.call routes to a worker-isolated actor', async ({ page }) => {
  const result = await girderResult(page, 'worker_routed')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
})

// S13 #2 gate `c13_worker_deadline_restart` (increment 14): registry supervision
// of a Tier-W actor. A worker spinner gets a turn via the runtime, exceeds its
// deadline, and the runtime terminate()s + restarts it (a fresh worker) under the
// limit — DeadlineExceeded (§8.4) handled through the registry, not by hand.
test('c13_worker_deadline_restart: a runaway worker is terminated and restarted by the runtime', async ({
  page,
}) => {
  const result = await girderResult(page, 'worker_deadline_restart')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  expect(result.restarts).toBe(1)
  expect(result.events).toEqual([
    { actor: 'spinner', event: 'restarted', failure: 'trap', restarts: 1 },
  ])
})
