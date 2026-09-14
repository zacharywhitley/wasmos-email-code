import "zone.js";
// @wasmos/angular ships tsc-compiled decorator metadata (no ng-packagr
// step). Angular needs the JIT compiler at runtime to instantiate any
// @Injectable from those bytes. Loading @angular/compiler here brings
// it in globally — cheap for a demo, and the pattern the platform
// docs recommend for "consume a plain-decorators library".
import "@angular/compiler";
import { bootstrapApplication } from "@angular/platform-browser";
import { shared } from "@wasmos/sdk";
import { AppComponent } from "./app.component";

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
    await bootstrapApplication(AppComponent);
}

bootstrap().catch((err) => {
    // eslint-disable-next-line no-console
    console.error("[counter-angular] bootstrap failed:", err);
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
});
