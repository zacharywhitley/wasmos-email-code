// Phase 2 Styling IR acceptance specs — the vela-* component set
// beyond <vela-button>.
//
// Per the task's Playwright deliverable list:
//   - Each new component gets a "mounts + renders correctly under
//     light theme" spec.
//   - One spec proves at least two components (dialog + button)
//     render consistently when swapped between light and dark.
//
// The form-workspace page hosts every component in its Phase 2
// showcase (see `examples/form-workspace/index.html`), so all
// specs reuse the existing dev server on port 5192.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5192/";

test.describe("form-workspace — Phase 2 vela-* components", () => {
  test("vela-dialog mounts and renders under the light theme", async ({
    page,
  }) => {
    await page.goto(URL);
    await expect(page.locator("html")).toHaveAttribute(
      "data-wasmos-ready",
      "",
      { timeout: 30_000 },
    );

    // The dialog is present in the DOM from initial HTML but
    // closed. Assert on the shadow-root parts + the closed state.
    const dialog = page.getByTestId("confirm-clear");
    const tag = await dialog.evaluate((el) => el.tagName.toLowerCase());
    expect(tag).toBe("vela-dialog");
    // Default variant stamped.
    await expect(dialog).toHaveAttribute("variant", "default");
    // data-vela-state is empty (not open) when just mounted.
    await expect(dialog).toHaveAttribute("data-vela-state", "");
    // The internal surface is hidden until open.
    const surfaceHidden = await dialog.evaluate((el) => {
      const s = el.shadowRoot?.querySelector('[part="surface"]');
      return s ? (s as HTMLElement).hidden : null;
    });
    expect(surfaceHidden).toBe(true);
  });

  test("vela-input mounts and renders under the light theme", async ({
    page,
  }) => {
    await page.goto(URL);
    await expect(page.locator("html")).toHaveAttribute(
      "data-wasmos-ready",
      "",
      { timeout: 30_000 },
    );

    const input = page.getByTestId("showcase-input");
    const tag = await input.evaluate((el) => el.tagName.toLowerCase());
    expect(tag).toBe("vela-input");
    await expect(input).toHaveAttribute("variant", "default");
    // Internal <input part=field> is present.
    const fieldTag = await input.evaluate((el) => {
      const f = el.shadowRoot?.querySelector('[part="field"]');
      return f?.tagName.toLowerCase() ?? null;
    });
    expect(fieldTag).toBe("input");
    // Placeholder mirrored onto the internal input.
    const placeholder = await input.evaluate((el) => {
      const f = el.shadowRoot?.querySelector('[part="field"]');
      return (f as HTMLInputElement | null)?.placeholder ?? null;
    });
    expect(placeholder).toBe("Your name");
  });

  test("vela-select mounts and renders under the light theme", async ({
    page,
  }) => {
    await page.goto(URL);
    await expect(page.locator("html")).toHaveAttribute(
      "data-wasmos-ready",
      "",
      { timeout: 30_000 },
    );

    // The theme picker IS a vela-select in Phase 2.
    const themeSelect = page.getByTestId("theme-select");
    const tag = await themeSelect.evaluate((el) => el.tagName.toLowerCase());
    expect(tag).toBe("vela-select");
    // The three options are slotted into the internal <select>.
    const optionCount = await themeSelect.evaluate((el) => {
      const inner = el.shadowRoot?.querySelector('[part="field"]');
      return (inner as HTMLSelectElement | null)?.options.length ?? 0;
    });
    expect(optionCount).toBe(3);
    // Initial value is light.
    const value = await themeSelect.evaluate(
      (el) => (el as HTMLElement).getAttribute("value") ?? null,
    );
    expect(value).toBe("light");
  });

  test("vela-checkbox mounts and renders under the light theme", async ({
    page,
  }) => {
    await page.goto(URL);
    await expect(page.locator("html")).toHaveAttribute(
      "data-wasmos-ready",
      "",
      { timeout: 30_000 },
    );

    const cb = page.getByTestId("showcase-checkbox");
    const tag = await cb.evaluate((el) => el.tagName.toLowerCase());
    expect(tag).toBe("vela-checkbox");
    // Default variant, unchecked.
    await expect(cb).toHaveAttribute("variant", "default");
    const isChecked = await cb.evaluate((el) =>
      (el as HTMLElement).hasAttribute("checked"),
    );
    expect(isChecked).toBe(false);
    // Native <input type=checkbox> exists inside the shadow root.
    const hasInput = await cb.evaluate((el) => {
      const inp = el.shadowRoot?.querySelector('input[type="checkbox"]');
      return !!inp;
    });
    expect(hasInput).toBe(true);
  });

  test("vela-table mounts and renders under the light theme", async ({
    page,
  }) => {
    await page.goto(URL);
    await expect(page.locator("html")).toHaveAttribute(
      "data-wasmos-ready",
      "",
      { timeout: 30_000 },
    );

    const tbl = page.getByTestId("showcase-table");
    const tag = await tbl.evaluate((el) => el.tagName.toLowerCase());
    expect(tag).toBe("vela-table");
    await expect(tbl).toHaveAttribute("variant", "striped");
    // Internal <table part=root> is present with thead/tbody/tfoot.
    const shape = await tbl.evaluate((el) => {
      const root = el.shadowRoot?.querySelector('[part="root"]');
      if (!root) return null;
      return {
        tag: root.tagName.toLowerCase(),
        hasThead: !!root.querySelector('[part="header"]'),
        hasPagination: !!root.querySelector('[part="pagination"]'),
      };
    });
    expect(shape).toEqual({
      tag: "table",
      hasThead: true,
      hasPagination: true,
    });
    // Boot timestamp was stamped into the first row (rows are
    // built by main.mjs in stampShowcaseTable — see the JS-side
    // comment for why the HTML source can't author them).
    const boot = page.getByTestId("showcase-boot-ts");
    await expect(boot).toBeVisible();
    const text = await boot.textContent();
    expect(text).toBeTruthy();
    expect(text).not.toBe("—");
  });

  test("vela-dialog + vela-button render consistently across theme swap", async ({
    page,
  }) => {
    // Cross-component / cross-theme spec. Opens the confirm-clear
    // dialog (which contains two <vela-button>s in its footer),
    // samples the footer button's background under the light
    // theme, swaps to dark, and asserts the same button's
    // background changed to the dark-theme resolution. This
    // proves that (a) buttons INSIDE a dialog's slotted content
    // still resolve through the shared theme, and (b) both
    // components respond to the same setTheme call in the same
    // way.
    await page.goto(URL);
    await expect(page.locator("html")).toHaveAttribute(
      "data-wasmos-ready",
      "",
      { timeout: 30_000 },
    );

    const gate = page.getByTestId("showcase-checkbox");
    // Toggle the gate on so Clear-storage opens the dialog rather
    // than clearing directly.
    await gate.click();
    // The checkbox click fires a change event; the checked state
    // reflects to the host attribute — assert it landed.
    await expect(gate).toHaveAttribute("checked", "");

    // Click Clear IndexedDB — dialog opens.
    const clear = page.getByTestId("btn-clear-storage");
    await clear.click();
    const dialog = page.getByTestId("confirm-clear");
    await expect(dialog).toHaveAttribute("data-vela-state", /open/);

    // The destructive confirm-inside-dialog button is a
    // <vela-button variant="destructive">. Sample its computed
    // background under LIGHT theme.
    const confirmBtn = page.getByTestId("confirm-clear-confirm");
    const lightBg = await confirmBtn.evaluate((el) => {
      const root = el.shadowRoot?.querySelector('[part="root"]');
      return root
        ? window.getComputedStyle(root as HTMLElement).backgroundColor
        : null;
    });
    // Light theme destructive = #dc2626 = rgb(220, 38, 38).
    expect(lightBg).toBe("rgb(220, 38, 38)");

    // Sample the dialog's surface computed background too. The
    // dialog resolves through color.surface which is #ffffff on
    // light.
    const dialogSurfaceLight = await dialog.evaluate((el) => {
      const s = el.shadowRoot?.querySelector('[part="surface"]');
      return s
        ? window.getComputedStyle(s as HTMLElement).backgroundColor
        : null;
    });
    expect(dialogSurfaceLight).toBe("rgb(255, 255, 255)");

    // Swap to dark theme via the vela-select.
    const themeSelect = page.getByTestId("theme-select");
    await themeSelect.evaluate((el, val) => {
      const inner = el.shadowRoot?.querySelector('[part="field"]');
      if (!inner) throw new Error("no internal <select> in vela-select");
      inner.value = val;
      inner.dispatchEvent(new Event("change", { bubbles: true }));
    }, "dark");
    await page.waitForTimeout(300); // transition settle

    const darkBg = await confirmBtn.evaluate((el) => {
      const root = el.shadowRoot?.querySelector('[part="root"]');
      return root
        ? window.getComputedStyle(root as HTMLElement).backgroundColor
        : null;
    });
    // Dark theme destructive = #b91c1c = rgb(185, 28, 28).
    expect(darkBg).toBe("rgb(185, 28, 28)");

    const dialogSurfaceDark = await dialog.evaluate((el) => {
      const s = el.shadowRoot?.querySelector('[part="surface"]');
      return s
        ? window.getComputedStyle(s as HTMLElement).backgroundColor
        : null;
    });
    // Dark theme color.surface = #0b1220 = rgb(11, 18, 32).
    expect(dialogSurfaceDark).toBe("rgb(11, 18, 32)");

    // Both components observed the swap without unmount — the
    // dialog is still open + the buttons still exist. Close the
    // dialog to leave the page in a tidy state for the next
    // spec.
    await page.getByTestId("confirm-clear-cancel").click();
  });
});
