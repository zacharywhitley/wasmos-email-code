// Phase 2 Styling IR acceptance — @vela/shoelace adapter parity.
//
// The cross-vendor contract the design doc (§"Third-party adapters",
// Phase 2 in Delivery phases) commits to:
//
//   ROLES flow through both surfaces. The Vela button's primary
//   variant and the Shoelace button's primary variant BOTH resolve
//   to the same accent surface + on-accent content because they
//   both read the active theme's tokens through the same
//   @wasmos/styling runtime. Pixel-level parity is NOT the contract
//   (per Implementer directive 6: adapter conformance is "the
//   theme's tokens reach every part").
//
// What we assert:
//   1. Both hosts see the same set of --vela-* custom properties
//      (the runtime injects the host block against both tag names).
//   2. Both hosts render their primary variant with the same
//      computed backgroundColor + color on the part that carries
//      the surface (vela-button::part(root), sl-button::part(base)).
//   3. Same for the destructive/danger pairing.
//   4. Both hosts have positive bounding boxes (they actually
//      render as blocks, not as unstyled inline empties).
//
// What we deliberately don't assert (per Implementer directive 6):
//   - Exact typography metrics (Shoelace's shipped stylesheet may
//     add letter-spacing, line-height jitter Vela doesn't).
//   - Exact padding (Shoelace's own token map for spacing is not
//     part of the mapping table today).
//   - Focus ring pixel geometry (Shoelace draws its focus ring on
//     the internal button, Vela on the outline; both are Vela
//     focus-strong colour, but the shape differs).

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5196/";

test.describe("shoelace-parity — cross-vendor token flow", () => {
  test.beforeEach(async ({ page }) => {
    await page.goto(URL);
    await expect(page.locator("html")).toHaveAttribute(
      "data-wasmos-ready",
      "",
      { timeout: 30_000 },
    );
  });

  test("primary variant resolves to the same accent tokens on both surfaces", async ({
    page,
  }) => {
    const vela = page.getByTestId("vela-primary");
    const shoelace = page.getByTestId("sl-primary");

    // The Vela --vela-color-accent custom property reaches the
    // vela-button host block by construction of the components-core
    // bundle. The shoelace adapter's bundle registers sl-button as a
    // second host, so the same custom property reaches sl-button too.
    const velaAccent = await vela.evaluate((el) =>
      window
        .getComputedStyle(el)
        .getPropertyValue("--vela-color-accent")
        .trim(),
    );
    const shoelaceAccent = await shoelace.evaluate((el) =>
      window
        .getComputedStyle(el)
        .getPropertyValue("--vela-color-accent")
        .trim(),
    );
    expect(velaAccent).toBe("#2563eb");
    expect(shoelaceAccent).toBe("#2563eb");
    expect(shoelaceAccent).toBe(velaAccent);

    // Cross-vendor computed style parity: the surface-carrying part
    // on each button resolves to the same background + text colour.
    const velaBg = await vela.evaluate((el) => {
      const root = el.shadowRoot?.querySelector('[part="root"]');
      return root
        ? window.getComputedStyle(root as HTMLElement).backgroundColor
        : null;
    });
    const shoelaceBg = await shoelace.evaluate((el) => {
      const base = el.shadowRoot?.querySelector('[part="base"]');
      return base
        ? window.getComputedStyle(base as HTMLElement).backgroundColor
        : null;
    });
    // rgb(37, 99, 235) is #2563eb.
    expect(velaBg).toBe("rgb(37, 99, 235)");
    expect(shoelaceBg).toBe(velaBg);

    const velaColor = await vela.evaluate((el) => {
      const root = el.shadowRoot?.querySelector('[part="root"]');
      return root ? window.getComputedStyle(root as HTMLElement).color : null;
    });
    const shoelaceColor = await shoelace.evaluate((el) => {
      const base = el.shadowRoot?.querySelector('[part="base"]');
      return base ? window.getComputedStyle(base as HTMLElement).color : null;
    });
    expect(velaColor).toBe("rgb(255, 255, 255)");
    expect(shoelaceColor).toBe(velaColor);

    // Bounding-box sanity — both actually render as visible blocks.
    const velaBox = await vela.boundingBox();
    const shoelaceBox = await shoelace.boundingBox();
    expect(velaBox).not.toBeNull();
    expect(shoelaceBox).not.toBeNull();
    expect(velaBox!.width).toBeGreaterThan(50);
    expect(velaBox!.height).toBeGreaterThan(20);
    expect(shoelaceBox!.width).toBeGreaterThan(50);
    expect(shoelaceBox!.height).toBeGreaterThan(20);
  });

  test("destructive/danger variant flows the destructive tokens", async ({
    page,
  }) => {
    // Vela's `destructive` variant maps to Shoelace's `danger` — the
    // mapping table in @vela/shoelace/src/mapping.ts rewrites the
    // variant attribute value so the ::part(base) rule the CSS
    // backend emits selects `sl-button[variant="danger"]::part(base)`.
    // The HTML markup on the page passes those distinct attribute
    // values directly.
    const vela = page.getByTestId("vela-destructive");
    const shoelace = page.getByTestId("sl-destructive");

    const velaBg = await vela.evaluate((el) => {
      const root = el.shadowRoot?.querySelector('[part="root"]');
      return root
        ? window.getComputedStyle(root as HTMLElement).backgroundColor
        : null;
    });
    const shoelaceBg = await shoelace.evaluate((el) => {
      const base = el.shadowRoot?.querySelector('[part="base"]');
      return base
        ? window.getComputedStyle(base as HTMLElement).backgroundColor
        : null;
    });
    // rgb(220, 38, 38) is #dc2626.
    expect(velaBg).toBe("rgb(220, 38, 38)");
    expect(shoelaceBg).toBe(velaBg);
  });

  test("vela-chip renders correctly under light + dark themes", async ({
    page,
  }) => {
    // The vela-chip primitive is the first-party consumer for the
    // second-batch chip.background / chip.text / chip.border role
    // triple. Its neutral variant reads those three tokens end-to-end
    // (see packages/components-core/src/bundle.ts), so a light-theme
    // page renders the light chip triple and a theme-swap swings the
    // rendered colours to the dark triple. This spec covers the
    // primitive itself; the sibling sl-tag showcase on the same page
    // is asserted separately below.
    const chip = page.getByTestId("vela-chip-neutral");

    // Every host block on the page carries the chip tokens from the
    // active theme, so a getComputedStyle read on the vela-chip host
    // reveals the current --vela-color-chip-* values.
    const lightChipBg = await chip.evaluate((el) =>
      window
        .getComputedStyle(el)
        .getPropertyValue("--vela-color-chip-background")
        .trim(),
    );
    const lightChipText = await chip.evaluate((el) =>
      window
        .getComputedStyle(el)
        .getPropertyValue("--vela-color-chip-text")
        .trim(),
    );
    // Light theme's chip triple (see packages/theme-light/src/index.ts).
    expect(lightChipBg).toBe("#e5e7eb");
    expect(lightChipText).toBe("#111827");

    // The shadow-root `root` part actually renders those tokens.
    const lightRootBg = await chip.evaluate((el) => {
      const root = el.shadowRoot?.querySelector('[part="root"]');
      return root
        ? window.getComputedStyle(root as HTMLElement).backgroundColor
        : null;
    });
    // rgb(229, 231, 235) is #e5e7eb.
    expect(lightRootBg).toBe("rgb(229, 231, 235)");

    // Bounding-box sanity — the chip actually paints.
    const box = await chip.boundingBox();
    expect(box).not.toBeNull();
    expect(box!.width).toBeGreaterThan(20);
    expect(box!.height).toBeGreaterThan(10);

    // Theme swap. Same mechanism as the earlier button-focused
    // theme-swap test — the runtime rewrites the host blocks in
    // place. Dark theme's chip triple is #374151 / #f9fafb / #4b5563.
    const themeSelect = page.getByTestId("theme-select");
    await themeSelect.selectOption("dark");
    await page.waitForTimeout(300);

    const darkChipBg = await chip.evaluate((el) =>
      window
        .getComputedStyle(el)
        .getPropertyValue("--vela-color-chip-background")
        .trim(),
    );
    expect(darkChipBg).toBe("#374151");

    const darkRootBg = await chip.evaluate((el) => {
      const root = el.shadowRoot?.querySelector('[part="root"]');
      return root
        ? window.getComputedStyle(root as HTMLElement).backgroundColor
        : null;
    });
    // rgb(55, 65, 81) is #374151.
    expect(darkRootBg).toBe("rgb(55, 65, 81)");
    expect(darkRootBg).not.toBe(lightRootBg);
  });

  test("sl-tag inherits the vela-chip triple through the shoelace adapter", async ({
    page,
  }) => {
    // Companion to the vela-chip spec above. The @vela/shoelace
    // adapter's vela-chip → sl-tag entry retargets the Vela chip
    // bundle's rules onto sl-tag::part(base) etc., so the two
    // surfaces on the page should show the same fill.
    const vela = page.getByTestId("vela-chip-neutral");
    const shoelace = page.getByTestId("sl-tag-neutral");

    // Both hosts see the same --vela-color-chip-background token —
    // the adapter's registered bundle emits a host block per target
    // tag, so sl-tag picks up the same custom-property values.
    const velaBg = await vela.evaluate((el) =>
      window
        .getComputedStyle(el)
        .getPropertyValue("--vela-color-chip-background")
        .trim(),
    );
    const shoelaceBg = await shoelace.evaluate((el) =>
      window
        .getComputedStyle(el)
        .getPropertyValue("--vela-color-chip-background")
        .trim(),
    );
    expect(velaBg).toBe("#e5e7eb");
    expect(shoelaceBg).toBe(velaBg);
  });

  test("theme swap re-cascades through both surfaces", async ({ page }) => {
    // Same design contract as the form-workspace theme-swap spec —
    // setTheme rewrites host blocks in place; the browser re-cascades
    // ::part() rules automatically. This spec exercises the same
    // path but on the ADAPTER-registered bundle: swapping to dark
    // must change the sl-button's computed background too.
    const shoelace = page.getByTestId("sl-primary");
    const themeSelect = page.getByTestId("theme-select");

    const before = await shoelace.evaluate((el) => {
      const base = el.shadowRoot?.querySelector('[part="base"]');
      return base
        ? window.getComputedStyle(base as HTMLElement).backgroundColor
        : null;
    });
    expect(before).toBe("rgb(37, 99, 235)");

    await themeSelect.selectOption("dark");
    // The CSS backend emits transition: background 120ms; wait longer
    // than the transition so the sampled colour is settled.
    await page.waitForTimeout(300);

    const after = await shoelace.evaluate((el) => {
      const base = el.shadowRoot?.querySelector('[part="base"]');
      return base
        ? window.getComputedStyle(base as HTMLElement).backgroundColor
        : null;
    });
    expect(after).not.toBe(before);
    // Dark theme's color.accent is #1d4ed8 = rgb(29, 78, 216).
    expect(after).toBe("rgb(29, 78, 216)");
  });
});
