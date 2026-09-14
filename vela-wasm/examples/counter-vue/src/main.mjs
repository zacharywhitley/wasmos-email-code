import { createApp } from "vue";
import { shared } from "@wasmos/sdk";
import App from "./App.vue";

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
    createApp(App).mount("#app");
}

bootstrap().catch((err) => {
    console.error("[counter-vue] bootstrap failed:", err);
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
});
