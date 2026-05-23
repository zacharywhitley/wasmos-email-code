# @girder/web — girder in the browser (S13 #2)

The browser backend from **spike S13** (`docs/S13-girder-in-the-browser.md`):
girder actor *components* run in the browser over
**[`@tegmentum/wasi-polyfill`](../../wasi-polyfill)** (D6), with girder's
runtime-plane in TS on top. This is the **#2 browser-as-engine** path — the
native Wasmtime+Tokio runtime cannot run in the browser (D1), so the browser's
own engine + the polyfill substrate replace it.

## Status — Tier C, four gates green

All gates load `girder:actor` components in headless Chromium via the polyfill's
`RuntimeBindgen` (jco transpiling **in the browser**). Tier C (D4): cooperative,
single context, no Web Workers (that is Tier W).

- **`c13_actor_turn_in_browser`** (`tests/echo.spec.ts`, increment 1) — the
  §11-clean `echo` turn-actor (imports only the type-only `girder:actor/types`)
  round-trips `send → handle → reply`. M0's first round-trip, re-homed to the
  browser.
- **`c13_host_import_plugin`** (`tests/host.spec.ts`, increment 2) — the `greet`
  turn-actor *calls* `girder:actor/host` (`self-ref` / `log` / fire-and-forget
  `send`), with the host implemented as a TS plugin (`src/host.ts`) passed to
  RuntimeBindgen as `additionalImports`. Proves the custom-import wiring
  round-trips: the reply is derived from the host-assigned name, and `log` +
  `send` reach the host.
- **`c13_scheduler_relay`** (`tests/scheduler.spec.ts`, increment 3) — the
  `BrowserRuntime` (`src/runtime.ts`) runs two actors in a shared context: `fwd`
  (forward-actor) relays its message to `sink` (echo) via `host.send`; the
  cooperative scheduler routes the send into `sink`'s mailbox and runs its turn.
  Proves the registry + mailbox + turn-boundary scheduler (§5.4) — the Tier-C
  core that makes `send` actually deliver.
- **`c13_supervision_restart`** (`tests/supervision.spec.ts`, increment 4) — a
  `faulty` actor traps (`b"trap"` → `WebAssembly.RuntimeError`); the runtime
  restarts it as a fresh incarnation up to a limit (2), the restarted incarnation
  serves a healthy message (recovery), then it goes **Down** once the limit is
  exceeded and stops serving (§8.3/§8.5). The supervision half of the
  runtime-plane.

Not yet built (next increments, per S13):

- the suspending host imports `call`/`recv` (host-async) — they need async
  component support (asyncify/JSPI), a separate increment;
- the §8.4 graceful `actor-error` vs trap split (needs a fixture returning the
  error variant; today every throw is a trap);
- supervision *policy* via the S12 wasm control-actor as a plugin (the mechanism
  is here; the policy is still native TS);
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
