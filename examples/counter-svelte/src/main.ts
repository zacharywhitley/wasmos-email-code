import { mount } from "svelte";
import { shared } from "@wasmos/sdk";
import App from "./App.svelte";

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
    const target = document.getElementById("app");
    if (!target) throw new Error("missing #app");
    mount(App, { target });
}

bootstrap().catch((err) => {
    console.error("[counter-svelte] bootstrap failed:", err);
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
});
