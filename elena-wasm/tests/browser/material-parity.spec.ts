// Phase 2 Styling IR acceptance — @vela/material adapter parity.
//
// The cross-vendor contract for the Material adapter (D-007 Tier 2
// / partial fit) is different in shape from the Shoelace adapter's
// contract, and the specs reflect that:
//
//   TIER-1 CONTRACT (Shoelace-parity): "Vela's button ::part() and
//   Shoelace's button ::part() land on the same computed values
//   because both are theme-token consumers."
//
//   TIER-2 CONTRACT (Material-parity): "Vela's button and Material's
//   button land on the same computed values because Vela's ::part()
//   AND Material's --md-*-button-* custom properties are both
//   theme-token consumers." The reach mechanism differs on each
//   side; the visible outcome is the same.
//
// One spec below asserts the token flow works (positive coverage);
// another spec deliberately documents what the parts surface DOES
// NOT reach on the Material side (negative coverage — Tier 2's
// tell). Together they honestly document the tier verdict at
// runtime.
//
// Deliberately NOT asserted (per Implementer directive 6):
//   - Exact typography metrics (Material ships label-large with
//     more letter-spacing than Vela's body-m).
//   - Exact padding / border-radius / pill-vs-rectangle shape
//     (the alias block overrides Material's default pill shape,
//     but Material's shipped padding stays).
//   - Ripple / state-layer overlay parity (Material-only atoms
//     with no Vela peer).

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5197/";

test.describe("material-parity — cross-vendor token flow (Tier 2)", () => {
  test.beforeEach(async ({ page }) => {
    await page.goto(URL);
    await expect(page.locator("html")).toHaveAttribute(
      "data-wasmos-ready",
      "",
      { timeout: 30_000 },
    );
  });

  test("primary variant: token aliases carry the accent through both surfaces", async ({
    page,
  }) => {
    const vela = page.getByTestId("vela-primary");
    const material = page.getByTestId("md-primary");

    // 1. Both host elements see the same --vela-color-accent
    //    custom property (the adapter's alias block sits on :root
    //    so every host inherits it).
    const velaAccent = await vela.evaluate((el) =>
      window
        .getComputedStyle(el)
        .getPropertyValue("--vela-color-accent")
        .trim(),
    );
    const materialAccent = await material.evaluate((el) =>
      window
        .getComputedStyle(el)
        .getPropertyValue("--vela-color-accent")
        .trim(),
    );
    expect(velaAccent).toBe("#2563eb");
    expect(materialAccent).toBe(velaAccent);

    // 2. The Material-side per-component token
    //    (--md-filled-button-container-color) resolves through the
    //    alias to --vela-color-accent. This is the Tier-2 proof:
    //    the Material token is a var() reference to the Vela token,
    //    so a theme swap re-cascades automatically.
    const materialContainerToken = await material.evaluate((el) =>
      window
        .getComputedStyle(el)
        .getPropertyValue("--md-filled-button-container-color")
        .trim(),
    );
    expect(materialContainerToken).toBe("#2563eb");

    // 3. Vela's button ::part(root) renders with the accent
    //    background (the Vela-side reach path). Sanity that the
    //    Vela button is actually painted, not just token-holding.
    const velaBg = await vela.evaluate((el) => {
      const root = el.shadowRoot?.querySelector('[part="root"]');
      return root
        ? window.getComputedStyle(root as HTMLElement).backgroundColor
        : null;
    });
    // rgb(37, 99, 235) is #2563eb.
    expect(velaBg).toBe("rgb(37, 99, 235)");

    // 4. Both hosts render as visible blocks — the adapter didn't
    //    accidentally render the Material button as a zero-size
    //    element by clobbering a shape token.
    const velaBox = await vela.boundingBox();
    const materialBox = await material.boundingBox();
    expect(velaBox).not.toBeNull();
    expect(materialBox).not.toBeNull();
    expect(velaBox!.width).toBeGreaterThan(50);
    expect(velaBox!.height).toBeGreaterThan(20);
    expect(materialBox!.width).toBeGreaterThan(50);
    expect(materialBox!.height).toBeGreaterThan(20);
  });

  test("Tier-2 evidence: md-filled-button exposes no root/label/icon parts", async ({
    page,
  }) => {
    // This is the negative-coverage spec the delivery brief calls
    // for under Tier 2 — assert what the mapping documents as
    // unreachable IS unreachable, so the tier claim is grounded
    // in runtime observation rather than only in the README.
    //
    // md-filled-button's Shadow DOM exposes only the three
    // decorative sub-components as parts: focus-ring (from
    // <md-focus-ring>), ripple (from <md-ripple>), elevation
    // (from <md-elevation>). No root, no label, no icon, no
    // container — those are exactly what the alias block reaches
    // instead.
    const material = page.getByTestId("md-primary");

    const partsFound = await material.evaluate((el) => {
      const root = el.shadowRoot;
      if (!root) return null;
      const names: string[] = [];
      root.querySelectorAll("[part]").forEach((node) => {
        const p = (node as Element).getAttribute("part");
        if (p) names.push(p);
      });
      return names.sort();
    });

    expect(partsFound).not.toBeNull();

    // The atoms Vela's role catalog names are absent from the
    // Material button's parts list. The mapping table documents
    // each of these under partsUnreachable with the alias-block
    // reach it uses instead.
    const unreachable = ["root", "label", "icon", "spinner", "container"];
    for (const p of unreachable) {
      expect(partsFound).not.toContain(p);
    }

    // The Material-shipped decorative sub-components ARE part-
    // exposed — at least focus-ring, which the adapter routes
    // Vela's focus role to via the alias block's
    // --md-sys-color-primary / --md-outlined-text-field-focus-outline-color
    // rewrites (buttons compose focus-ring's colour off
    // --md-sys-state-*).
    expect(partsFound).toContain("focus-ring");
  });

  test("theme swap re-cascades through both vendors' surfaces", async ({
    page,
  }) => {
    // Same design contract as the shoelace-parity theme-swap spec:
    // setTheme rewrites host blocks in place; the browser re-
    // cascades every downstream custom-property lookup
    // automatically. Under the Material adapter that means every
    // --md-*-* alias picks up the new --vela-*-* value on the
    // next paint — no re-emit of the alias block itself.
    const material = page.getByTestId("md-primary");
    const themeSelect = page.getByTestId("theme-select");

    // Read the Material-side per-component token — the actual
    // rgba the button reads for its container.
    const before = await material.evaluate((el) =>
      window
        .getComputedStyle(el)
        .getPropertyValue("--md-filled-button-container-color")
        .trim(),
    );
    expect(before).toBe("#2563eb"); // light theme's accent

    await themeSelect.selectOption("dark");
    // The CSS backend emits a transition on some Vela properties;
    // wait past the transition so the resolved custom-property
    // value has settled.
    await page.waitForTimeout(300);

    const after = await material.evaluate((el) =>
      window
        .getComputedStyle(el)
        .getPropertyValue("--md-filled-button-container-color")
        .trim(),
    );
    expect(after).not.toBe(before);
    // Dark theme's color.accent is #1d4ed8, and the alias block
    // sends --md-filled-button-container-color to
    // var(--vela-color-accent). QED: the theme swap propagates
    // through the adapter to the Material component's token.
    expect(after).toBe("#1d4ed8");
  });
});
