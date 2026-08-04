// Datastar skin over the counter component.
//
// Datastar owns the peripheral DOM (metadata display) via data-signals-*
// + data-text- + data-on-* bindings; @wasmos/datastar's mountWasmosView
// owns the counter subtree via DomPatcher. They compose because they
// touch disjoint DOM regions.
//
// Wire between them: JS dispatches a `wasmos-patch` CustomEvent on the
// window after each patch; a hidden Datastar bridge element listens
// via `data-on-wasmos-patch__window` and writes the event detail into
// its signals. The data-text bindings on the <dd> elements re-render
// automatically.
//
// Buttons live OUTSIDE the mount root — the adapter's own click
// delegation only fires for descendants of the DomPatcher-owned
// subtree — so they dispatch imperatively against the handle's
// session (same pattern as the Vue and Svelte counter examples).

// Auto-registers all Datastar plugins + calls apply() on load.
import "@starfederation/datastar/bundles/datastar";
import { mountWasmosView } from "@wasmos/datastar";
import { shared } from "@wasmos/sdk";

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

    // Cache mutable side-channel state that we push into Datastar
    // signals in a single event per patch. Simpler than one event per
    // field — Datastar's plugin re-render is coalesced by preact's
    // effect scheduler anyway.
    const state = {
        version: 0,
        viewid: "—",
        lastcommand: "",
        status: "booting…",
    };
    let pendingLabel = null;

    function emit() {
        window.dispatchEvent(
            new CustomEvent("wasmos-patch", { detail: { ...state } }),
        );
    }

    const handle = mountWasmosView(rootEl, {
        component: "counter",
        projection: "counter",
        parameters: { initial: "0" },
        onReady: (session) => {
            state.viewid = session.viewId;
            document.documentElement.setAttribute("data-wasmos-ready", "");
            emit();
        },
        onPatch: (patch) => {
            state.version = Number(patch.toVersion);
            state.status = "ready";
            if (pendingLabel !== null) {
                const val =
                    rootEl.querySelector('[data-wasmos-node="counter:display"]')
                        ?.textContent ?? "?";
                state.lastcommand = `${pendingLabel} → ${val}`;
                pendingLabel = null;
            }
            emit();
        },
        onError: (err) => {
            state.status = `error: ${err && err.message ? err.message : String(err)}`;
            emit();
        },
    });

    // Wire buttons imperatively. Buttons carry `data-wasmos-command`
    // + `data-by` / `data-to` payload hints. Adapter's own delegated
    // handler wouldn't fire — buttons are outside the mount root.
    document.querySelectorAll("[data-wasmos-command]").forEach((btn) => {
        btn.addEventListener("click", async () => {
            const sess = handle.session;
            if (!sess) return;
            const name = btn.getAttribute("data-wasmos-command");
            const payload = [];
            for (const key of Object.keys(btn.dataset)) {
                if (key === "wasmosCommand" || key === "testid") continue;
                const raw = btn.dataset[key];
                if (raw === undefined) continue;
                payload.push({
                    name: key,
                    value: { tag: "integer", val: BigInt(raw) },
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
                state.status = `command ${name} ${result.tag}`;
                pendingLabel = null;
                emit();
            }
        });
    });

    if (import.meta.hot) {
        import.meta.hot.dispose(() => handle.dispose());
    }
}

bootstrap().catch((err) => {
    // eslint-disable-next-line no-console
    console.error("[counter-datastar] bootstrap failed:", err);
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
});
