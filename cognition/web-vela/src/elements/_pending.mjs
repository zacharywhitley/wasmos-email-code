// Helper for capabilities whose composed wasm exists in
// cognition/dist/ but whose browser runtime wrapper hasn't been
// authored yet.  Each pending element shows a labeled
// "runtime wrapper needed" panel with the artifact path and a
// pointer to the wiring recipe.  Users can still drop the
// element in HTML/vela/React — the shape is stable; only the
// _boot() call needs to be filled in.

import { emit, initShell } from "./_shared.mjs";

export function definePendingElement({
    tagName, label, artifactPath, capability, className,
}) {
    const cls = class extends HTMLElement {
        constructor() {
            super();
            this._buildDom();
        }
        get ready() { return Promise.resolve(); }
        async run() { throw new Error(`${tagName}: runtime wrapper not wired`); }
        _buildDom() {
            const { root, statusEl, setStatus } = initShell(this);
            setStatus(`substrate available; runtime wrapper needed`);

            const box = document.createElement("div");
            box.className = "row";
            box.innerHTML = `
                <div class="label">${label}</div>
                <div style="padding: 0.8rem; border: 1px dashed var(--border, #d4d4d4); border-radius: 0.5rem; font-size: 0.9rem; line-height: 1.6;">
                    <p style="margin: 0 0 0.5rem 0;">
                        The composed wasm exists at
                        <code>${artifactPath}</code>, but a browser
                        runtime wrapper (<code>web/src/runtime/${capability}.js</code>
                        + optional adopt lane) hasn't been authored
                        yet.  The <code>&lt;${tagName}&gt;</code> tag is a
                        stable placeholder — swap in
                        <code>this._boot()</code> / <code>this._runOnce()</code>
                        implementations once the wrapper lands.
                    </p>
                    <p style="margin: 0; color: var(--muted, #666); font-size: 0.85rem;">
                        See <code>docs/vela-migration.md</code> §
                        "Wiring a new capability".
                    </p>
                </div>
            `;
            root.appendChild(box);
            root.appendChild(statusEl);
        }
    };
    Object.defineProperty(cls, "name", { value: className });
    if (!customElements.get(tagName)) customElements.define(tagName, cls);
    return cls;
}
