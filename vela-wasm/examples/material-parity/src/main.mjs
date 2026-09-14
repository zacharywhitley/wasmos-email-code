// Material-parity example — main entry.
//
// Boot sequence:
//   1. Register every Vela theme (light / dark / high-contrast) with
//      the @wasmos/styling runtime so the theme picker can swap them.
//   2. installCore({ theme: lightTheme }) — defines <vela-button>
//      and applies the Vela components-core bundle under light.
//   3. Import the Material button components. Each import registers
//      the corresponding <md-*-button> custom element as a side
//      effect.
//   4. installMaterialAdapter — registers the (mostly empty)
//      mirrored bundle with the runtime, then injects the token-
//      alias block. The alias block IS the primary reach mechanism
//      under Tier 2 — see packages/material/README.md.
//   5. Wire the theme picker; a setTheme call re-emits every
//      registered bundle's host block, and the browser re-cascades
//      the aliased --md-* tokens automatically because they're
//      var(--vela-*) references.

import { installCore, velaButtonBundle } from "@vela/components-core";
import { installMaterialAdapter } from "@vela/material";
import { registerTheme, setTheme } from "@wasmos/styling";
import { lightTheme } from "@vela/theme-light";
import { darkTheme } from "@vela/theme-dark";
import { highContrastTheme } from "@vela/theme-high-contrast";

// Material Web buttons. Importing each module registers the custom
// element as a side effect.
import "@material/web/button/filled-button.js";
import "@material/web/button/outlined-button.js";
import "@material/web/button/text-button.js";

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

    // Third-party bootstrap. The Vela button bundle is the source of
    // truth; the adapter mirrors it onto Material. Under Tier 2 the
    // mirrored bundle contributes ~zero ::part() rules (Material
    // doesn't expose those atoms) — the alias block does the work.
    installMaterialAdapter({ bundles: [velaButtonBundle] });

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

    // Wait for Material components to finish their microtask-driven
    // initial render before signalling ready — the Playwright spec
    // reads computed styles from the shadow-root parts and needs the
    // shadow trees populated.
    await Promise.resolve();
    await customElements.whenDefined("md-filled-button");
    await customElements.whenDefined("md-outlined-button");
    await customElements.whenDefined("md-text-button");

    setStatus("ready");
    document.documentElement.setAttribute("data-wasmos-ready", "");
}

boot().catch((err) => {
    console.error("[material-parity] boot failed:", err);
    setStatus(
        `boot failed: ${err && err.message ? err.message : String(err)}`,
    );
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
});
