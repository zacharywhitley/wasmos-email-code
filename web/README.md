# @girder/web — girder in the browser (S13 #2)

The browser backend from **spike S13** (`docs/S13-girder-in-the-browser.md`):
girder actor *components* run in the browser over
**[`@tegmentum/wasi-polyfill`](../../wasi-polyfill)** (D6), with girder's
runtime-plane in TS on top. This is the **#2 browser-as-engine** path — the
native Wasmtime+Tokio runtime cannot run in the browser (D1), so the browser's
own engine + the polyfill substrate replace it.

## Status — walking skeleton (D5, increment 1)

`tests/echo.spec.ts` (gate **`c13_actor_turn_in_browser`**) loads the
§11-clean `echo` turn-actor component (`wit/actor.wit` world `turn-actor`;
imports only the type-only `girder:actor/types`) in headless Chromium via the
polyfill's `RuntimeBindgen` (jco transpiling **in the browser**) and drives
**one** message turn end-to-end — `send → handle → reply`. This is M0's first
round-trip, re-homed to the browser. Tier C (D4): cooperative, single context,
no scheduler/mailbox/supervision yet.

Not yet built (next increments, per S13):

- the `girder:actor/host` plugin — the first actor that *calls* a host import
  (`send`/`call`/`log`); echo never does, so this skeleton needs no host plugin;
- a mailbox + turn scheduler in TS (Tier C);
- supervision via the control-actor as a plugin;
- Tier W (Web Worker + `terminate()`) for loop-actors and the unbounded.

## Run

```bash
cd web
npm install
npx playwright install chromium   # first time only
npm run test:e2e                  # the c13 gate
npm run dev                       # or open http://localhost:4319 to see it live
```

The served component `public/echo-actor.wasm` is committed so the gate runs
without the Rust toolchain. To regenerate it after changing the fixture:

```bash
npm run build:fixture             # needs cargo-component + wasm32-unknown-unknown
```

> Browser e2e is a separate leg from the Rust `scripts/ci-local.sh` (it needs
> node + Playwright browsers); it is intentionally not wired into that script.
