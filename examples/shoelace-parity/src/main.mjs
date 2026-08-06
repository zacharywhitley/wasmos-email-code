// Shoelace-parity example — main entry.
//
// Boot sequence:
//   1. Register every Vela theme (light / dark / high-contrast) with
//      the @wasmos/styling runtime so the theme picker can swap them.
//   2. installCore({ theme: lightTheme }) — defines <vela-button>
//      and applies the Vela components-core bundle under light.
//   3. Import the Shoelace button component. Shoelace registers its
//      own <sl-button> custom element inside the module.
//   4. installShoelaceAdapter — registers the mirrored bundle (styles
//      targeting sl-button::part(base) etc.) with the runtime, then
//      injects the token-alias block. From this point every existing
//      and future <sl-*> component on the page resolves through the
//      active Vela theme.
//   5. Wire the theme picker; a setTheme call re-emits every
//      registered bundle's host block, including the Shoelace one.
//      No components remount.

import {
    installCore,
    velaButtonBundle,
    velaChipBundle,
} from "@vela/components-core";
import { installShoelaceAdapter } from "@vela/shoelace";
import { registerTheme, setTheme } from "@wasmos/styling";
import { lightTheme } from "@vela/theme-light";
import { darkTheme } from "@vela/theme-dark";
import { highContrastTheme } from "@vela/theme-high-contrast";

// Shoelace 2 — button + tag. Importing each module registers the
// corresponding custom element as a side effect.
import "@shoelace-style/shoelace/dist/components/button/button.js";
import "@shoelace-style/shoelace/dist/components/tag/tag.js";

const statusEl = document.getElementById("status");
function setStatus(msg) {
    if (statusEl) statusEl.textContent = msg;
}

async function boot() {
    // Register non-active themes so the picker has something to swap
    // to; the light theme is passed to installCore below so it lands
    // as the active-at-boot theme.
    registerTheme(darkTheme);
    registerTheme(highContrastTheme);

    // First-party bootstrap.
    installCore({ theme: lightTheme });

    // Third-party bootstrap. The Vela button + chip bundles are the
    // source of truth; the adapter mirrors them onto Shoelace parts.
    // Registering both bundles means the sl-tag styling flows through
    // the same theme as vela-chip / vela-button (the shoelace mapping
    // table's vela-chip → sl-tag entry does the retarget).
    installShoelaceAdapter({
        bundles: [velaButtonBundle, velaChipBundle],
    });

    // Theme picker.
    const sel = document.getElementById("theme-select");
    if (sel) {
        sel.addEventListener("change", () => {
            const ok = setTheme(sel.value);
            setStatus(
                ok
                    ? `theme applied: ${sel.value}`
                    : `theme '${sel.value}' not registered`,
            );
        });
    }

    // Wait for Shoelace components to finish their microtask-driven
    // initial render before signalling ready — the Playwright spec
    // reads computed styles from the shadow-root parts and needs the
    // shadow trees populated.
    await Promise.resolve();
    await customElements.whenDefined("sl-button");
    await customElements.whenDefined("sl-tag");

    setStatus("ready");
    document.documentElement.setAttribute("data-wasmos-ready", "");
}

boot().catch((err) => {
    console.error("[shoelace-parity] boot failed:", err);
    setStatus(
        `boot failed: ${err && err.message ? err.message : String(err)}`,
    );
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
});
