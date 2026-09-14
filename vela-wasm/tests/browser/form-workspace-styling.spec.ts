// Phase 1 Styling IR acceptance spec — form-workspace pixel diff.
//
// The migration replaces the host <button> elements with
// <vela-button variant="primary|secondary|destructive">, backed by
// @vela/components-core + @vela/theme-light|dark (via @wasmos/styling).
//
// This spec asserts on real pixel-diff baselines committed under
// `tests/browser/screenshots/`. Each screenshot targets the button
// row (the three vela-button variants) rather than the full page —
// the surrounding form frame is behavioural chrome the other
// form-workspace specs already cover, and cropping to the button row
// keeps the antialiasing surface small.
//
// TWO baselines are committed:
//
//   * `form-workspace-buttons-light.png`  — page loads under the
//     light theme (form-workspace's boot default). Verifies the IR
//     compile output for the primary / secondary / destructive
//     variants resolves to the exact colour surfaces the paper
//     compile calls for.
//
//   * `form-workspace-buttons-dark.png`   — after `setTheme('dark')`
//     via the theme-select control. Verifies the runtime theme swap
//     produces the expected dark-theme surfaces on the same DOM
//     nodes (the theme-swap spec already asserts on element identity
//     / state survival; this is the visual half of that guarantee).
//
// Regenerating baselines:
//
//   pnpm exec playwright test --update-snapshots \
//     form-workspace-styling.spec.ts
//
// Baselines are per-platform. `playwright.config.ts` sets
// `snapshotPathTemplate: "{testDir}/screenshots/{arg}-{platform}{ext}"`,
// so running the regen recipe on macOS writes
// `form-workspace-buttons-{light,dark}-darwin.png` and running it on
// Linux writes the `-linux.png` variants. Both platforms' baselines
// are committed side by side; the correct file for the current run
// is picked automatically from `process.platform`. When a legitimate
// visual change lands (theme token edit, adapter reflow, etc.) the
// baselines for every supported platform must be regenerated in the
// same commit — a stale baseline on one platform would silently pass
// there and flag CI on the others.
//
// CI note: the baselines committed here originate on the local
// developer host (macOS Chromium 141). Chromium on CI Linux paints
// text with a different font-rasteriser (freetype vs. CoreText), so
// the byte-level pixels of the button label glyphs differ well past
// what `toHaveScreenshot`'s `threshold: 0.2` + `maxDiffPixels: 200`
// (playwright.config.ts) can absorb on the small ~180x36 button
// crop; hence the `-{platform}` suffix.  Do NOT silently raise the
// threshold above ~0.25 — that would let a genuine token regression
// pass.
//
// LINUX BASELINE GAP: the initial commit that introduced the
// `-{platform}` suffix could not generate the `-linux.png` variants
// (no Linux VM / Docker on hand). Until someone regenerates them on
// a Linux Chromium the pixel-diff step is `test.skip`-ed on Linux;
// the structural preconditions above (tag names + variant attrs)
// still run, so the migration guarantee is not lost. To fill the
// gap: run the regeneration recipe above once on a Linux Chromium
// (either CI, a Linux dev box, or a Docker image running Playwright
// with `--project=chromium`), commit both `-linux.png` files, and
// drop the `test.skip` guard.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5192/";

test.describe("form-workspace — Styling IR pixel-diff", () => {
  test("vela-button variants match committed baselines (light + dark)", async ({
    page,
  }) => {
    await page.goto(URL);
    await expect(page.locator("html")).toHaveAttribute(
      "data-wasmos-ready",
      "",
      { timeout: 30_000 },
    );

    const freeze = page.getByTestId("btn-freeze");
    const restore = page.getByTestId("btn-restore");
    const clearStorage = page.getByTestId("btn-clear-storage");

    // Structural preconditions — every button is a <vela-button>
    // with the variant the paper compile expects. These are cheap
    // and give a fast, clear failure if the migration ever
    // regresses to plain <button> elements before the pixel-diff
    // has a chance to notice.
    for (const btn of [freeze, restore, clearStorage]) {
      const tagName = await btn.evaluate((el) => el.tagName);
      expect(tagName.toLowerCase()).toBe("vela-button");
    }
    await expect(freeze).toHaveAttribute("variant", "primary");
    await expect(restore).toHaveAttribute("variant", "secondary");
    await expect(clearStorage).toHaveAttribute("variant", "destructive");

    // Give hover/focus state a stable value before the compare so
    // an :hover from cursor position (or an :focus-visible from
    // the last programmatic focus) doesn't flip the surface.
    await page.mouse.move(0, 0);
    await page.evaluate(() => {
      (document.activeElement as HTMLElement | null)?.blur();
    });

    // Wait for the transition budget the CSS backend emits
    // (transition: background 120ms) so nothing is mid-tween.
    await page.waitForTimeout(200);

    // Bounding-box sanity — the button surface must exist before
    // we screenshot the row that contains it.
    const box = await freeze.boundingBox();
    expect(box).not.toBeNull();
    expect(box!.width).toBeGreaterThan(50);
    expect(box!.height).toBeGreaterThan(20);

    // Pixel-diff step is skipped on Linux until the `-linux.png`
    // baselines are generated on a real Linux Chromium — see the
    // LINUX BASELINE GAP note at the top of this file. The
    // structural preconditions above still run on every platform,
    // so a regression to plain <button> is caught even while the
    // Linux baseline is missing.
    test.skip(
      process.platform === "linux",
      "Linux baselines not yet generated; see LINUX BASELINE GAP note.",
    );

    // The three buttons live inside a shared row (.controls in
    // examples/form-workspace/index.html); snapshot that parent
    // element so the diff surface is the button strip only (not
    // the whole form frame).
    const buttonRow = page.locator(".controls");
    await expect(buttonRow).toHaveScreenshot(
      "form-workspace-buttons-light.png",
    );

    // Swap to the dark theme. The theme picker in form-workspace
    // was migrated from a native <select> to a <vela-select> in
    // the Phase-2 components dogfood pass — selectOption() no
    // longer applies. Set the vela-select's value directly + fire
    // a change event so the app's onchange listener runs. Same
    // end-to-end effect as the theme-swap spec's assertion.
    await page.evaluate(() => {
      const el = document.querySelector('[data-testid="theme-select"]') as
        | (HTMLElement & { value?: string })
        | null;
      if (!el) throw new Error("theme-select not found");
      el.value = "dark";
      el.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await page.mouse.move(0, 0);
    await page.evaluate(() => {
      (document.activeElement as HTMLElement | null)?.blur();
    });
    await page.waitForTimeout(300);

    await expect(buttonRow).toHaveScreenshot(
      "form-workspace-buttons-dark.png",
    );
  });
});
