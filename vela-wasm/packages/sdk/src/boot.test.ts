// End-to-end SDK boot test — proves the W3 rewire onto
// `@tegmentum/wasmos-browser` actually mounts a real Vela component
// through the typed-client stack, not just a mock driver.
//
// Uses the pre-built counter component + runtime-guest wasm from
// `examples/counter/dist/`. When those assets are missing the test
// skips (rather than failing) so contributors who haven't built the
// counter can still run the rest of the suite. The vela-dashboard
// browser demo still owns the browser-lane end-to-end proof; this
// test is the Node-side smoke that catches boot regressions before
// they reach a demo.

import { readFileSync } from "node:fs";
import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, it, expect } from "vitest";

import { init } from "./handle.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const PKG_ROOT = resolve(HERE, "..");
const REPO_ROOT = resolve(PKG_ROOT, "..", "..");
const require = createRequire(import.meta.url);

// Resolve the runtime-guest asset through the same package-exports
// path {@link fetchRuntimeGuestBytes} uses at runtime — matches what
// a Node consumer would see, regardless of how pnpm hoists the
// linked wasmos-browser copy.
function resolveRuntimeGuest(): string | null {
  try {
    return require.resolve("@tegmentum/wasmos-browser/runtime-guest.wasm");
  } catch {
    return null;
  }
}

const RUNTIME_GUEST_WASM = resolveRuntimeGuest();
const COUNTER_COMPONENT_WASM = resolve(
  REPO_ROOT,
  "examples/counter/dist/components/counter.component.wasm",
);

// Both assets must be present — the runtime-guest ships in
// @tegmentum/wasmos-browser (installed unconditionally); the counter
// component is built by `just build-counter`. Skip if the counter
// isn't there so a bare `pnpm test` on a fresh checkout doesn't
// break — the `run` describe block below still surfaces a legible
// message when it's skipped.
const HAS_ASSETS =
  RUNTIME_GUEST_WASM !== null &&
  existsSync(RUNTIME_GUEST_WASM) &&
  existsSync(COUNTER_COMPONENT_WASM);

const describeIfAssets = HAS_ASSETS ? describe : describe.skip;

describeIfAssets("SDK boot end-to-end (counter guest)", () => {
  it("boots the runtime-guest, mounts the counter, snapshots + commands", async () => {
    const runtimeGuestBytes = new Uint8Array(
      readFileSync(RUNTIME_GUEST_WASM as string),
    );
    const componentBytes = new Uint8Array(readFileSync(COUNTER_COMPONENT_WASM));

    const handle = await init({
      runtimeGuestBytes,
      componentFetcher: async (ident: string) => {
        if (ident !== "counter") {
          throw new Error(`unexpected componentFetcher ident=${ident}`);
        }
        return componentBytes;
      },
    });

    const session = await handle.mountView({
      component: "counter",
      projection: "counter",
      parameters: [{ name: "initial", value: "0" }],
      continuation: undefined,
      instanceName: undefined,
    });
    expect(typeof session.viewId).toBe("string");
    expect(session.viewId.length).toBeGreaterThan(0);

    const snapshot = await session.snapshot();
    expect(snapshot.view).toBe(session.viewId);
    expect(snapshot.tree.nodes.length).toBeGreaterThan(0);

    const result = await session.command({
      view: session.viewId,
      name: "increment",
      target: undefined,
      payload: [],
      expectedVersion: undefined,
      idempotencyKey: "sdk-boot-test-1",
    });
    expect(result.tag).toBe("accepted");

    await handle.shutdown();
  });
});

if (!HAS_ASSETS) {
  const missingRg =
    RUNTIME_GUEST_WASM === null || !existsSync(RUNTIME_GUEST_WASM);
  const missingCounter = !existsSync(COUNTER_COMPONENT_WASM);
  // eslint-disable-next-line no-console
  console.warn(
    "[sdk boot test] skipping end-to-end boot — missing " +
      (missingRg
        ? "@tegmentum/wasmos-browser/runtime-guest.wasm (install-side) "
        : "") +
      (missingCounter ? `${COUNTER_COMPONENT_WASM} ` : "") +
      "(run `just build-counter && (cd examples/counter && pnpm build)` to populate them).",
  );
}
