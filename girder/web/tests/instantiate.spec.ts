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

// S13 #2 gate `c13_control_instantiates_from_template` (increment 12, §2g): the
// control plane CREATES an actor. A template is registered; the control-actor
// ctl.instantiate's a `standby` from it when `trigger` fails. The standby comes
// into being from the template and serves a message — a control-plane-created
// actor is a real, working actor. The browser twin of S12
// c12_control_instantiates_from_template.
test('c13_control_instantiates_from_template: the control plane spawns from a template', async ({
  page,
}) => {
  const result = await girderResult(page, 'instantiate_template')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  expect(result.existedBefore).toBe(false) // standby did not exist before the failure
  expect(result.createdByControl).toBe(true) // ...and exists + alive after
})
