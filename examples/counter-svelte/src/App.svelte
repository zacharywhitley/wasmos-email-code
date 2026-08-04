<script>
    import { onDestroy } from "svelte";
    import { useWasmOSSession } from "@wasmos/svelte";
    import { DomPatcher } from "@wasmos/dom-patcher";
    import { startPump } from "@wasmos/elena";

    const {
        session: sessionStore,
        ready: readyStore,
        error: errorStore,
        dispose,
    } = useWasmOSSession({
        component: "counter",
        projection: "counter",
        parameters: { initial: "0" },
    });

    let session = $state(null);
    let ready = $state(false);
    let err = $state(null);
    let version = $state(0);
    let lastLabel = $state("");
    let status = $state("booting…");
    let rootEl = $state(null);

    let patcher = null;
    let pumpAbort = null;
    let pendingLabel = null;

    const unsubS = sessionStore.subscribe((v) => (session = v));
    const unsubR = readyStore.subscribe((v) => (ready = v));
    const unsubE = errorStore.subscribe((v) => (err = v));

    $effect(() => {
        if (session && rootEl && !patcher) {
            void mountPatcher(session);
        }
    });

    async function mountPatcher(sess) {
        const snapshot = await sess.snapshot();
        patcher = DomPatcher.mount(rootEl, snapshot);
        const originalApply = patcher.applyPatch.bind(patcher);
        patcher.applyPatch = (patch) => {
            const result = originalApply(patch);
            if (result.ok) {
                version = Number(patch.toVersion);
                if (pendingLabel !== null) {
                    const val = rootEl?.querySelector(
                        '[data-wasmos-node="counter:display"]',
                    )?.textContent ?? "?";
                    lastLabel = `${pendingLabel} → ${val}`;
                    pendingLabel = null;
                }
                status = "ready";
            }
            return result;
        };
        pumpAbort = new AbortController();
        void startPump(
            sess,
            patcher,
            pumpAbort.signal,
            (r) => (status = `patch rejected: ${r.kind}`),
            (e) => (status = `patch pump error: ${e?.message ?? String(e)}`),
        );
        document.documentElement.setAttribute("data-wasmos-ready", "");
    }

    async function dispatch(name, payload, label) {
        if (!session) return;
        pendingLabel = label;
        const result = await session.command({
            view: session.viewId,
            name,
            target: undefined,
            payload: payload.map((p) => ({
                name: p.name,
                value: { tag: "integer", val: p.value },
            })),
            expectedVersion: undefined,
            idempotencyKey: crypto.randomUUID(),
        });
        if (result.tag !== "accepted") {
            status = `command ${name} ${result.tag}`;
            pendingLabel = null;
        }
    }

    onDestroy(() => {
        pumpAbort?.abort();
        patcher?.teardown();
        unsubS();
        unsubR();
        unsubE();
        dispose();
    });
</script>

<div>
    <h1>WasmOS counter (Svelte)</h1>
    <p>Same wasm component as <code>examples/counter</code>. Different framework skin.</p>
    {#if err}
        <div style="color: red">boot failed: {err?.message ?? String(err)}</div>
    {/if}
    <div bind:this={rootEl} data-testid="counter-root"></div>
    <div class="controls">
        <button
            data-testid="btn-decrement"
            disabled={!ready}
            onclick={() => dispatch("decrement", [{ name: "by", value: 1n }], "-1")}>
            Decrement
        </button>
        <button
            data-testid="btn-increment"
            disabled={!ready}
            onclick={() => dispatch("increment", [{ name: "by", value: 1n }], "+1")}>
            Increment
        </button>
        <button
            data-testid="btn-reset"
            disabled={!ready}
            onclick={() => dispatch("reset", [{ name: "to", value: 0n }], "reset")}>
            Reset
        </button>
    </div>
    <dl>
        <dt>view-id</dt><dd data-testid="view-id">{session?.viewId ?? "—"}</dd>
        <dt>version</dt><dd data-testid="version">{version}</dd>
        <dt>last command</dt><dd data-testid="last-command">{lastLabel}</dd>
    </dl>
    <p data-testid="status">{status}</p>
</div>
