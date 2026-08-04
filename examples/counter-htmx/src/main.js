// HTMX skin over the counter component.
//
// HTMX's transport is HTTP: `hx-get`/`hx-post` fire, server sends HTML,
// swap into a target. WasmOS's transport is a WIT-typed session. The
// @wasmos/htmx adapter reuses HTMX's declarative attribute grammar
// (`hx-wasmos-command`, `hx-wasmos-arg:*`) but replaces the HTTP hop
// with @wasmos/sdk. See packages/htmx/src/index.ts for the SCOPE/FIT
// note.
//
// The imperative half — `mountWasmosView` — owns the counter subtree
// via DomPatcher and returns a handle with a live ViewConnection.
// Buttons live OUTSIDE the mount root (so DomPatcher won't clobber
// them on snapshot) — they dispatch commands directly against
// `handle.session`. The `registerWasmosExtension` path (still
// registered below for smoke-test coverage) covers the case where
// buttons live INSIDE the mount root and want the attribute-driven
// dispatch.

import htmx from "htmx.org";
import { mountWasmosView, registerWasmosExtension } from "@wasmos/htmx";
import { shared } from "@wasmos/sdk";

globalThis.htmx = htmx;
registerWasmosExtension(htmx);

async function bootstrap() {
    const runtimeGuestBytes = new Uint8Array(
        await (await fetch("/runtime-guest.wasm")).arrayBuffer(),
    );
    await shared({
        runtimeGuestBytes,
        componentFetcher: async () => {
            const res = await fetch("/components/counter.component.wasm");
            if (!res.ok) throw new Error(`counter fetch: ${res.status}`);
            return new Uint8Array(await res.arrayBuffer());
        },
    });

    const rootEl = document.getElementById("counter-root");
    const versionEl = document.getElementById("version");
    const viewIdEl = document.getElementById("view-id");
    const lastCmdEl = document.getElementById("last-command");
    const statusEl = document.getElementById("status");

    let pendingLabel = null;

    const handle = mountWasmosView(rootEl, {
        component: "counter",
        projection: "counter",
        parameters: { initial: "0" },
        onReady: (session) => {
            viewIdEl.textContent = session.viewId;
            document.documentElement.setAttribute("data-wasmos-ready", "");
        },
        onPatch: (patch) => {
            versionEl.textContent = String(Number(patch.toVersion));
            statusEl.textContent = "ready";
            if (pendingLabel !== null) {
                const val =
                    rootEl.querySelector('[data-wasmos-node="counter:display"]')
                        ?.textContent ?? "?";
                lastCmdEl.textContent = `${pendingLabel} → ${val}`;
                pendingLabel = null;
            }
        },
        onError: (err) => {
            statusEl.textContent = `error: ${err && err.message ? err.message : String(err)}`;
        },
    });

    // Wire buttons imperatively — read the `hx-wasmos-command` and
    // `hx-wasmos-arg:*` attributes on click and dispatch via the
    // session on the handle. This is the pattern for buttons OUTSIDE
    // the DomPatcher-owned subtree; the adapter's own delegation
    // handler only fires for descendants of the mount root.
    document.querySelectorAll("[hx-wasmos-command]").forEach((btn) => {
        btn.addEventListener("click", async () => {
            const sess = handle.session;
            if (!sess) return;
            const name = btn.getAttribute("hx-wasmos-command");
            const payload = [];
            for (const attr of btn.attributes) {
                const prefix = "hx-wasmos-arg:";
                if (!attr.name.startsWith(prefix)) continue;
                const fieldName = attr.name.slice(prefix.length);
                payload.push({
                    name: fieldName,
                    value: { tag: "integer", val: BigInt(attr.value) },
                });
            }
            pendingLabel = name === "increment" ? "+1" : name === "decrement" ? "-1" : "reset";
            const result = await sess.command({
                view: sess.viewId,
                name,
                target: undefined,
                payload,
                expectedVersion: undefined,
                idempotencyKey: crypto.randomUUID(),
            });
            if (result.tag !== "accepted") {
                statusEl.textContent = `command ${name} ${result.tag}`;
                pendingLabel = null;
            }
        });
    });

    if (import.meta.hot) {
        import.meta.hot.dispose(() => handle.dispose());
    }
}

bootstrap().catch((err) => {
    // eslint-disable-next-line no-console
    console.error("[counter-htmx] bootstrap failed:", err);
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
});
