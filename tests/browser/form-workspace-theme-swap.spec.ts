// Phase 1 Styling IR — runtime theme swap.
//
// Design commitment (design doc §Runtime): setTheme(name) rewrites
// only the host-level custom-property block. No component un-mounts,
// no state loss. This spec exercises that end-to-end:
//
//   1. Boot form-workspace (light theme active).
//   2. Snapshot the primary button's background colour + a field's
//      current value.
//   3. Fill a field (populates capsule state).
//   4. Swap to `dark`. Assert:
//      - primary button background CHANGES (verifies the swap took
//        effect).
//      - the field's value is UNCHANGED (verifies no unmount / no
//        state loss).
//      - the <vela-button> DOM element identity is UNCHANGED
//        (verifies no remount — same JS object across the swap).
//   5. Swap to `high-contrast`. Same assertions, plus the focus-ring
//      width should increase from 3px to 4px per the theme.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5192/";

test.describe("form-workspace — runtime theme swap", () => {
  test("setTheme swaps colours in-place; no unmounts; state survives", async ({
    page,
  }) => {
    await page.goto(URL);
    await expect(page.locator("html")).toHaveAttribute(
      "data-wasmos-ready",
      "",
      { timeout: 30_000 },
    );

    const freeze = page.getByTestId("btn-freeze");
    const nameField = page.getByTestId("field-name");
    const themeSelect = page.getByTestId("theme-select");

    // Baseline (light).
    const primaryBgLight = await freeze.evaluate((el) => {
      const root = el.shadowRoot?.querySelector('[part="root"]');
      return root
        ? window.getComputedStyle(root as HTMLElement).backgroundColor
        : null;
    });
    expect(primaryBgLight).toBe("rgb(37, 99, 235)"); // #2563eb

    // Fill a form field. Capsule holds the state; the value must
    // survive the theme swap without re-mount.
    await nameField.fill("Theme-Swap Tester");
    await expect(nameField).toHaveValue("Theme-Swap Tester");

    // Give every <vela-button> element a marker attribute we can
    // check after the swap. If the element gets recreated (remount)
    // the marker is gone.
    await page.evaluate(() => {
      for (const el of document.querySelectorAll("vela-button")) {
        el.setAttribute("data-preswap-marker", "1");
      }
    });

    // Swap to dark.
    await themeSelect.selectOption("dark");
    // Give the browser a tick to re-cascade.
    // The CSS backend emits transition: background 120ms — wait
    // longer than the transition so the sampled colour is settled,
    // not mid-interpolation.
    await page.waitForTimeout(300);

    const primaryBgDark = await freeze.evaluate((el) => {
      const root = el.shadowRoot?.querySelector('[part="root"]');
      return root
        ? window.getComputedStyle(root as HTMLElement).backgroundColor
        : null;
    });
    expect(primaryBgDark).not.toBe(primaryBgLight);
    // Dark theme's color.accent is #1d4ed8 = rgb(29, 78, 216).
    expect(primaryBgDark).toBe("rgb(29, 78, 216)");

    // The field's value must survive the swap (no unmount → no
    // reset).
    await expect(nameField).toHaveValue("Theme-Swap Tester");

    // The <vela-button> element identity survives (marker present).
    const markerCountAfterDark = await page.evaluate(
      () =>
        document.querySelectorAll('vela-button[data-preswap-marker="1"]')
          .length,
    );
    expect(markerCountAfterDark).toBe(3);

    // Swap to high-contrast.
    await themeSelect.selectOption("high-contrast");
    // The CSS backend emits transition: background 120ms — wait
    // longer than the transition so the sampled colour is settled,
    // not mid-interpolation.
    await page.waitForTimeout(300);

    const primaryBgHC = await freeze.evaluate((el) => {
      const root = el.shadowRoot?.querySelector('[part="root"]');
      return root
        ? window.getComputedStyle(root as HTMLElement).backgroundColor
        : null;
    });
    // #0000ff = rgb(0, 0, 255)
    expect(primaryBgHC).toBe("rgb(0, 0, 255)");

    // Focus-ring width bumps to 4px in HC theme.
    const focusWidth = await freeze.evaluate((el) =>
      window
        .getComputedStyle(el)
        .getPropertyValue("--vela-focus-strong-width")
        .trim(),
    );
    expect(focusWidth).toBe("4px");

    // Field value STILL survives after the second swap.
    await expect(nameField).toHaveValue("Theme-Swap Tester");
    const markerCountAfterHc = await page.evaluate(
      () =>
        document.querySelectorAll('vela-button[data-preswap-marker="1"]')
          .length,
    );
    expect(markerCountAfterHc).toBe(3);
  });
});
