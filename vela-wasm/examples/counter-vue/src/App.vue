<script setup>
import { ref, watch, onMounted } from "vue";
import { useWasmOSSession } from "@wasmos/vue";
import { DomPatcher } from "@wasmos/dom-patcher";
import { startPump } from "@wasmos/elena";

const { session, ready, error } = useWasmOSSession({
    component: "counter",
    projection: "counter",
    parameters: { initial: "0" },
});

const version = ref(0);
const lastLabel = ref("");
const status = ref("booting…");
const rootEl = ref(null);
let patcher = null;
let pumpAbort = null;
let lastCommandLabel = null;

async function mountPatcher(sess) {
    if (!rootEl.value) return;
    const snapshot = await sess.snapshot();
    patcher = DomPatcher.mount(rootEl.value, snapshot);
    // Intercept applyPatch to bump version + label state on each patch.
    const originalApply = patcher.applyPatch.bind(patcher);
    patcher.applyPatch = (patch) => {
        const result = originalApply(patch);
        if (result.ok) {
            version.value = Number(patch.toVersion);
            if (lastCommandLabel !== null) {
                const val = rootEl.value?.querySelector(
                    '[data-wasmos-node="counter:display"]',
                )?.textContent ?? "?";
                lastLabel.value = `${lastCommandLabel} → ${val}`;
                lastCommandLabel = null;
            }
            status.value = "ready";
        }
        return result;
    };
    pumpAbort = new AbortController();
    void startPump(
        sess,
        patcher,
        pumpAbort.signal,
        (r) => (status.value = `patch rejected: ${r.kind}`),
        (e) => (status.value = `patch pump error: ${e?.message ?? String(e)}`),
    );
    document.documentElement.setAttribute("data-wasmos-ready", "");
}

watch(session, (sess) => {
    if (sess) void mountPatcher(sess);
});

async function dispatch(name, payload, label) {
    if (!session.value) return;
    lastCommandLabel = label;
    const result = await session.value.command({
        view: session.value.viewId,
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
        status.value = `command ${name} ${result.tag}`;
        lastCommandLabel = null;
    }
}
</script>

<template>
    <div>
        <h1>WasmOS counter (Vue)</h1>
        <p>Same wasm component as <code>examples/counter</code>. Different framework skin.</p>
        <div v-if="error" style="color: red">
            boot failed: {{ error?.message ?? String(error) }}
        </div>
        <div ref="rootEl" data-testid="counter-root"></div>
        <div class="controls">
            <button data-testid="btn-decrement" :disabled="!ready" @click="dispatch('decrement', [{ name: 'by', value: 1n }], '-1')">Decrement</button>
            <button data-testid="btn-increment" :disabled="!ready" @click="dispatch('increment', [{ name: 'by', value: 1n }], '+1')">Increment</button>
            <button data-testid="btn-reset" :disabled="!ready" @click="dispatch('reset', [{ name: 'to', value: 0n }], 'reset')">Reset</button>
        </div>
        <dl>
            <dt>view-id</dt><dd data-testid="view-id">{{ session?.viewId ?? "—" }}</dd>
            <dt>version</dt><dd data-testid="version">{{ version }}</dd>
            <dt>last command</dt><dd data-testid="last-command">{{ lastLabel }}</dd>
        </dl>
        <p data-testid="status">{{ status }}</p>
    </div>
</template>
