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

// S13 #2 gate `c13_loop_recv_reply` (increment 8, §5.4): a loop-actor runs for
// life, driving its own run/recv/reply loop via JSPI. `looper` (loop-echo) parks
// on a suspending host.recv; a turn-actor `caller` does host.call('looper'); the
// runtime wakes looper's recv with the correlated request, looper host.reply()s,
// and the caller resumes → "OK:ping". Proves the loop-actor world (run + recv +
// reply) in the browser — the recv counterpart to call.
test('c13_loop_recv_reply: a loop-actor receives and replies in the browser', async ({ page }) => {
  const result = await girderResult(page, 'loop_recv_reply')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  // Only the caller's turn is traced; the loop-actor's reply round-tripped its
  // call (it never returns from run, so it produces no turn-trace entry).
  expect(result.trace).toEqual([
    { actor: 'caller', messageType: 'start', payload: 'looper', outcome: 'reply', reply: 'OK:ping' },
  ])
})
