// Shared-instance demo — see index.html's <p class="lead"> for the
// story. Two views attach to the SAME wasm counter instance via the
// explicit `instance-name` field on MountRequest (D-006). Guest-side
// registry deduplicates on the name; both attaches' writers land in
// the guest's broadcast list; command on either view fires a patch
// that flows to BOTH views' subscribePatches streams.

import { init } from "@wasmos/sdk";
import { DomPatcher } from "@wasmos/dom-patcher";
import { startPump } from "@wasmos/elena";

const el = (id) => {
    const n = document.getElementById(id);
    if (!n) throw new Error(`missing #${id}`);
    return n;
};
const status = el("status");
const setStatus = (t) => (status.textContent = t);

const SHARED_NAME = "shared";
const COMPONENT = "counter";

async function boot() {
    setStatus("fetching runtime-guest…");
    const runtimeGuestBytes = new Uint8Array(
        await (await fetch("/runtime-guest.wasm")).arrayBuffer(),
    );
    setStatus("booting runtime…");
    const handle = await init({
        runtimeGuestBytes,
        componentFetcher: async () => {
            const res = await fetch("/components/counter.component.wasm");
            if (!res.ok) throw new Error(`counter fetch: ${res.status}`);
            return new Uint8Array(await res.arrayBuffer());
        },
    });

    setStatus("mounting view A…");
    const sessionA = await handle.mountView({
        component: COMPONENT,
        projection: "counter",
        parameters: [{ name: "initial", value: "0" }],
        continuation: undefined,
        instanceName: SHARED_NAME,
    });

    setStatus("mounting view B…");
    const sessionB = await handle.mountView({
        component: COMPONENT,
        projection: "counter",
        parameters: [{ name: "initial", value: "0" }],
        continuation: undefined,
        instanceName: SHARED_NAME,
    });

    // View A patcher + pump.
    const rootA = el("counter-a");
    const snapA = await sessionA.snapshot();
    const patcherA = DomPatcher.mount(rootA, snapA);
    const abortA = new AbortController();
    void startPump(sessionA, patcherA, abortA.signal,
        (r) => setStatus(`A patch rejected: ${r.kind}`),
        (e) => setStatus(`A pump error: ${e?.message ?? e}`),
    );

    // View B patcher + pump.
    const rootB = el("counter-b");
    const snapB = await sessionB.snapshot();
    const patcherB = DomPatcher.mount(rootB, snapB);
    const abortB = new AbortController();
    void startPump(sessionB, patcherB, abortB.signal,
        (r) => setStatus(`B patch rejected: ${r.kind}`),
        (e) => setStatus(`B pump error: ${e?.message ?? e}`),
    );

    setStatus("ready");

    // Wire buttons — A's buttons fire on sessionA; B's buttons fire on
    // sessionB. But because both share the guest instance, either
    // session's command triggers patches on BOTH streams via broadcast.
    const dispatch = (session) => async (name, payload) => {
        const result = await session.command({
            view: session.viewId,
            name,
            target: undefined,
            payload,
            expectedVersion: undefined,
            idempotencyKey: crypto.randomUUID(),
        });
        if (result.tag !== "accepted") setStatus(`${name} ${result.tag}`);
    };
    const dA = dispatch(sessionA);
    const dB = dispatch(sessionB);

    document.querySelector('[data-testid="btn-a-increment"]').addEventListener("click", () =>
        void dA("increment", [{ name: "by", value: { tag: "integer", val: 1n } }]));
    document.querySelector('[data-testid="btn-a-reset"]').addEventListener("click", () =>
        void dA("reset", [{ name: "to", value: { tag: "integer", val: 0n } }]));
    document.querySelector('[data-testid="btn-b-increment"]').addEventListener("click", () =>
        void dB("increment", [{ name: "by", value: { tag: "integer", val: 1n } }]));
    document.querySelector('[data-testid="btn-b-reset"]').addEventListener("click", () =>
        void dB("reset", [{ name: "to", value: { tag: "integer", val: 0n } }]));

    document.documentElement.setAttribute("data-wasmos-ready", "");
}

boot().catch((err) => {
    console.error("[counter-multi-view] boot failed:", err);
    setStatus(`boot failed: ${err?.message ?? err}`);
    document.documentElement.setAttribute("data-wasmos-error", err?.message ?? String(err));
});
