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

// S13 #2 gate `c13_call_request_reply` (increment 6, D7): request/reply via
// JSPI. A JSPI-transpiled `caller` does a suspending host.call('echo','ping');
// the guest fiber parks while the cooperatively-concurrent scheduler runs
// `echo`'s turn, whose reply resolves the call and resumes the caller →
// "OK:ping". Proves call suspend/resume through the mailbox in the browser — the
// runtime-plane's last core primitive (the §10.3 host-async path).
test('c13_call_request_reply: a suspending host.call round-trips in the browser', async ({
  page,
}) => {
  const result = await girderResult(page, 'request_reply')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  expect(result.trace).toEqual([
    // The callee's correlated turn completes first (it resolves the call)...
    { actor: 'echo', messageType: 'ping', payload: 'ping', outcome: 'reply', reply: 'ping' },
    // ...then the caller resumes and returns echo's reply, prefixed.
    { actor: 'caller', messageType: 'start', payload: 'echo', outcome: 'reply', reply: 'OK:ping' },
  ])
})
