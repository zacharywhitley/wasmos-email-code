import { createRoot } from "react-dom/client";
import { App } from "./App";

// Register the runtime-guest bytes on the shared @wasmos/sdk handle
// before React mounts anything. The App component uses useWasmOSSession
// which calls @wasmos/sdk's `shared()` — that returns the same handle
// on every call.
import { shared } from "@wasmos/sdk";

async function bootstrap() {
    const runtimeGuestBytes = new Uint8Array(
        await (await fetch("/runtime-guest.wasm")).arrayBuffer(),
    );
    // Seed the shared() singleton with concrete bytes + fetcher so
    // useWasmOSSession's own `shared()` call reuses the same handle
    // (default runtime-guest URL is a bare package specifier that
    // Vite can't resolve without a preload here).
    await shared({
        runtimeGuestBytes,
        componentFetcher: async () => {
            const res = await fetch("/components/counter.component.wasm");
            if (!res.ok) throw new Error(`counter fetch: ${res.status}`);
            return new Uint8Array(await res.arrayBuffer());
        },
    });
    const container = document.getElementById("root");
    if (!container) throw new Error("missing #root");
    // StrictMode is intentionally OFF: it double-invokes effects on
    // mount, which triggers wasm-cm's cross-instance-nesting re-entry
    // guard because useWasmOSSession fires two overlapping mountView
    // calls. Making the hook fully StrictMode-safe (dedupe mounts by
    // config identity across the strict double-invoke) is D-005
    // (component lifecycle) territory — deferred.
    createRoot(container).render(<App />);
}

bootstrap().catch((err) => {
    console.error("[counter-react] bootstrap failed:", err);
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
});
