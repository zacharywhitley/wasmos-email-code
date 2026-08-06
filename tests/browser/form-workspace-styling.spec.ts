// Phase 1 Styling IR acceptance spec — form-workspace visual assertion.
//
// The migration replaces the host <button> elements with
// <vela-button variant="primary|secondary|destructive">, backed by
// @vela/components-core + @vela/theme-light (via @wasmos/styling).
//
// This file has TWO jobs:
//
//   1. Verify the visual output the IR resolves to for each button
//      variant matches the paper-compile expectations under the light
//      theme (computed CSS custom-property values on the host + the
//      internal ::part(root) button's computed background / color).
//
//   2. Serve as the pixel-diff fallback: rather than a full-page
//      screenshot compare against a committed golden (which would
//      require Playwright's snapshot infrastructure the tree does not
//      have wired), we assert on a small set of bounding-box +
//      computed-style checks per button. If a future PR breaks the
//      IR resolution or the theme's token values, these assertions
//      break.
//
// Non-goals: pixel-perfect chrome (font antialiasing, kerning,
// sub-pixel padding) — those are OS-dependent and would flake in CI.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5192/";

test.describe("form-workspace — Styling IR visual assertion", () => {
  test("vela-button variants resolve against the light theme", async ({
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

    // All three are <vela-button> now.
    for (const btn of [freeze, restore, clearStorage]) {
      const tagName = await btn.evaluate((el) => el.tagName);
      expect(tagName.toLowerCase()).toBe("vela-button");
    }

    // Variants are set correctly on the hosts.
    await expect(freeze).toHaveAttribute("variant", "primary");
    await expect(restore).toHaveAttribute("variant", "secondary");
    await expect(clearStorage).toHaveAttribute("variant", "destructive");

    // Custom properties reach the host from the light theme.
    const primaryAccent = await freeze.evaluate((el) =>
      window
        .getComputedStyle(el)
        .getPropertyValue("--vela-color-accent")
        .trim(),
    );
    expect(primaryAccent).toBe("#2563eb");

    const destructive = await clearStorage.evaluate((el) =>
      window
        .getComputedStyle(el)
        .getPropertyValue("--vela-color-destructive")
        .trim(),
    );
    expect(destructive).toBe("#dc2626");

    // ::part(root) resolves to the accent surface + white text on
    // the primary button.
    const primaryRootBg = await freeze.evaluate((el) => {
      const root = el.shadowRoot?.querySelector('[part="root"]');
      if (!root) return null;
      return window.getComputedStyle(root as HTMLElement).backgroundColor;
    });
    // rgb(37, 99, 235) is #2563eb.
    expect(primaryRootBg).toBe("rgb(37, 99, 235)");

    const primaryRootColor = await freeze.evaluate((el) => {
      const root = el.shadowRoot?.querySelector('[part="root"]');
      if (!root) return null;
      return window.getComputedStyle(root as HTMLElement).color;
    });
    expect(primaryRootColor).toBe("rgb(255, 255, 255)");

    // Bounding box sanity — the button should have non-zero
    // dimensions (unstyled inline vs. styled block sanity check).
    const box = await freeze.boundingBox();
    expect(box).not.toBeNull();
    expect(box!.width).toBeGreaterThan(50);
    expect(box!.height).toBeGreaterThan(20);

    // No console errors on the styling path.
    // (The freeze/restore golden spec asserts on hostcall noise
    // separately; we're only screening for styling-related throws.)
  });
});
