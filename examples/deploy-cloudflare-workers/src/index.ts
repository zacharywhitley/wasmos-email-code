// Cloudflare Workers demo of the wasm-continuity substrate.
//
// # What this proves
//
// The whole substrate stack — the runtime-guest (wasm-cm's portable
// component executor), the form-recovery workload (a real
// `#[continuity_workload]` Rust component that round-trips its full
// state through a `ContinuityEnvelope`), the wit-js-bindgen /
// transport / embedder-callbacks host — runs unchanged in a
// Cloudflare Workers isolate.
//
// # Continuity story
//
// The Workers analog of the browser demo's "close the tab" is the
// Workers isolate being reclaimed. Cloudflare gives no guarantees
// about isolate lifetime — a Worker may be freshly booted on every
// request or kept warm for many. Either way, the form's state has
// to survive isolate boundaries. It does: every mutating request
// writes a fresh `ContinuityEnvelope` (produced by the workload's
// `snapshot` export) to Workers KV; the next request that lands on
// a fresh isolate reads the envelope back and calls the workload's
// `hydrate` export to reconstitute the state. The `.wasm` blob is
// idempotent between mutations.
//
// # Endpoints
//
//   GET  /            — human-readable landing page.
//   GET  /form        — return current form state as JSON.
//   POST /form        — patch a subset of fields; body: any subset of
//                       { title, body, priority, cursor } (JSON).
//                       Returns the new state.
//   POST /form/save   — clear the dirty flag (marks the form as saved).
//   POST /form/reset  — delete the persisted envelope so the next
//                       request boots a fresh form.
//   GET  /health      — { ok: true, kv: '<binding-name>' }.
//
// # Wrangler dev
//
//   cd examples/deploy-cloudflare-workers
//   npm install
//   npx wrangler dev
//   # in another shell:
//   curl -X POST http://localhost:8787/form \
//     -H 'content-type: application/json' \
//     -d '{"title":"hi","body":"typing"}'
//   curl http://localhost:8787/form
//   # → the state persists across isolate boundaries via KV

import runtimeGuestModule from '../wasm/wasmcm_runtime_guest.wasm';
// Task-92 v1 shipped the whole component wasm as raw bytes and
// pre-registered each embedded core module by hash so the runtime-
// guest's `host-compile` primitive would short-circuit to a
// pre-supplied `WebAssembly.Module` handle. Task-95 v2 goes further:
// the decomposer now emits an ACTUALLY STRIPPED component (the
// module bodies are removed from the wire, leaving a
// `wasmcm-decomposed-v1` marker custom section that records
// (offset, hash) pairs). At parse time inside the runtime-guest,
// `wasmcm_parse_v2` splices each pre-registered module's bytes back
// into its wire slot. For form-recovery this drops the on-wire
// component blob from ~430 KiB to ~3.5 KiB.
//
// Task-97 v3 layers compression on top: the decomposer emits the
// stripped file and each `.wasmbin` mirror as compressed sidecars.
// The generated modules.ts inlines the COMPRESSED variants; the
// loader decompresses them once at boot via
// `DecompressionStream(...)` before handing raw bytes to the
// runtime-guest.
//
// # Compression choice on workerd: brotli (via pure-JS fallback)
//
// The decomposer supports both brotli and gzip via `--compress`.
// workerd's `DecompressionStream` doesn't advertise 'br', so the
// loader's `decompressWithStream` falls back to the `brotli` npm
// package's pure-JS decoder (dynamically imported the first time a
// brotli sidecar is decoded, so gzip-only deployments never pay the
// import cost). This lets the demo ship the smaller brotli sidecars:
// core module 429 KiB → 98 KiB (~4.4x, vs gzip's ~3.4x → 125 KiB),
// stripped file 3.4 KiB → 1.2 KiB (~2.8x, vs gzip's ~2.4x → 1.4 KiB).
// Rebuild with `--compress gzip` if the extra ~200 KiB of `brotli/`
// in the bundle is too much for a size-sensitive Workers plan.
//
// The manifest + per-module sidecar map come out of the v3 decomposer
// build step, chained together by the codegen script:
//
//   cargo run -p wasmcm-decompose -- wasm/form-recovery.wasmbin \
//     --out wasm/form-recovery-decomposed-v3 --compress gzip
//   node scripts/generate-modules-import.mjs   # emits src/generated/modules.ts
//
// (or `npm run prep`, which does both). Each sidecar hash gets a
// `.wasm` (CompiledWasm rule, `WebAssembly.Module` handle for the
// `host-compile` short-circuit) plus a `.wasmbin.gz` (Data rule,
// COMPRESSED bytes for the runtime-guest's parse-time splice).
import { manifest, modulesByHash, bytesByHash, strippedComponentBytes } from './generated/modules';
// The .mjs sibling has no .d.ts yet; runtime shape typed inline via
// the RuntimeGuestBoot interface below.
import {
  bootRuntimeGuest,
  preRegisterPrecompiledModules,
  decompressStrippedWithManifest,
} from './runtime/index.mjs';
import { FormDriver, type FormState, type Priority, PRIORITIES } from './form-driver';

// KV key the envelope is stored under. One key per demo — a real
// multi-tenant app would key on user/session.
const ENVELOPE_KEY = 'form-recovery/envelope';

// Env bindings declared in wrangler.jsonc.
export interface Env {
  FORM_KV: KVNamespace;
}

// Full boot bundle from `bootRuntimeGuest`.
interface RuntimeGuestBoot {
  driver: {
    parseComponent(bytes: Uint8Array): number;
    instantiateWithImports(
      componentHandle: number,
      imports: Array<{ interfaceName: string; providerHandle: number }>,
    ): number;
    callExport(instanceHandle: number, name: string, argFrame: Uint8Array): Uint8Array;
    // Task-92 decompose flow: hand the runtime-guest a `(hash → host
    // module handle)` pair so `HostEngineWasm::compile` short-circuits
    // to a pre-registered `WebAssembly.Module` instead of asking the
    // (banned) `host-compile` primitive to compile fresh bytes.
    provideprecompiledModule(hash: Uint8Array, hostModuleHandle: bigint | number): void;
    // Task-95 v2 flow: also hand over the raw bytes so
    // `wasmcm_parse_v2` can reconstruct the stripped component at
    // parse time (splices bytes back into the wire-removed
    // ModuleSection slots).
    provideprecompiledModuleWithBytes(
      hash: Uint8Array,
      bytes: Uint8Array,
      hostModuleHandle: bigint | number,
    ): void;
  };
}

// Isolate-scoped memo — bootstrapping the runtime-guest costs ~30 ms
// of wall clock (wasm instantiation + import-table wiring). Every
// request in the same isolate can reuse the same guest instance;
// the state we care about lives in KV, not in the guest's memory
// (which we rebuild via hydrate on every request).
//
// The `Promise<T>` shape lets concurrent requests share the same
// in-flight boot without racing.
let bootPromise: Promise<RuntimeGuestBoot> | null = null;
let componentHandleMemo: number | null = null;

async function ensureBoot(): Promise<RuntimeGuestBoot> {
  if (bootPromise === null) {
    // bootRuntimeGuest now accepts a WebAssembly.Module directly
    // (Cloudflare Workers CompiledWasm rule produces one at build
    // time). See the loader's JSDoc for the shape.
    bootPromise = (async () => {
      const boot = (await bootRuntimeGuest(runtimeGuestModule)) as RuntimeGuestBoot;
      // Wire the decomposed core modules into the runtime-guest's
      // pre-compiled registry, once per isolate. This is what makes
      // `POST /form` work at all on Cloudflare Workers: any downstream
      // `host-compile` request for a hash we've registered here
      // short-circuits inside the guest before touching the (banned)
      // `new WebAssembly.Module` primitive. Any missing hash trips a
      // clear error at boot rather than a cryptic
      // "Wasm code generation disallowed" mid-request.
      //
      // `manifest`, `modulesByHash`, and `bytesByHash` are all emitted
      // by `scripts/generate-modules-import.mjs` from the decomposer's
      // manifest.json — one entry per hash — so adding a core module
      // to the workload is a decompose + `npm run generate:modules`
      // step, not a hand edit here.
      //
      // v3 note: the values in `bytesByHash` are the COMPRESSED
      // (`.wasmbin.gz`) mirror bytes; the loader detects that via
      // `manifest.compression` and decompresses each entry once at
      // boot via `DecompressionStream('gzip')`. `preRegisterPrecompiledModules`
      // is async as of Task-97 for this reason — the v2 flow that
      // handed over raw bytes is still the sync fast-path when
      // `manifest.compression` is `null` / absent.
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const registered = await preRegisterPrecompiledModules(
        // Cast: the loader's JSDoc expects the full RuntimeGuestDriver
        // class, but our local `RuntimeGuestBoot` interface types only
        // the five methods we consume. The runtime shape is what
        // actually matters here.
        boot.driver as any,
        manifest,
        modulesByHash,
        bytesByHash,
      );
      console.log(
        `runtime-guest: pre-registered ${registered} core module(s) from manifest ` +
          `(schema v${manifest.version}, compression=${manifest.compression ?? 'none'})`,
      );
      return boot;
    })();
  }
  return bootPromise;
}

// Every request needs a fresh workload instance (because we rehydrate
// from KV per request). The component `parseComponent` result, on the
// other hand, is safe to memo across requests within an isolate — it
// is a pure function of the component bytes.
async function newWorkloadInstance(): Promise<{
  boot: RuntimeGuestBoot;
  instanceHandle: number;
}> {
  const boot = await ensureBoot();
  if (componentHandleMemo === null) {
    // Task-95 v2: the stripped file is a few KB (form-recovery's ~430
    // KiB collapses to ~3.5 KiB after stripping). The runtime-guest's
    // `wasmcm_parse_v2` detects the `wasmcm-decomposed-v1` marker
    // custom section and reconstructs the full component by splicing
    // each pre-registered module's bytes back into its wire slot
    // (using the (hash, bytes) pairs we handed over above via
    // `provideprecompiledModuleWithBytes`). No `WebAssembly.Module`
    // is minted from bytes at request time — workerd's ban stays
    // satisfied.
    //
    // Task-97 v3: the inlined `strippedComponentBytes` is the
    // brotli-COMPRESSED sidecar. `decompressStrippedWithManifest`
    // detects the manifest's `compression` field and pipes the bytes
    // through `DecompressionStream('br')`; the result is the raw v2
    // stripped bytes that `parseComponent` expects (byte-identical to
    // what the pre-v3 flow inlined directly). The decompression cost
    // amortises across the isolate's lifetime — it happens once, on
    // the first request that lands on a cold isolate, and the
    // component handle memoises across all subsequent requests.
    const strippedBytes = await decompressStrippedWithManifest(strippedComponentBytes, manifest);
    componentHandleMemo = boot.driver.parseComponent(strippedBytes);
  }
  const instanceHandle = boot.driver.instantiateWithImports(componentHandleMemo, []);
  return { boot, instanceHandle };
}

// -----------------------------------------------------------------
// HTTP handlers.
// -----------------------------------------------------------------

async function handleGetForm(env: Env): Promise<Response> {
  const { boot, instanceHandle } = await newWorkloadInstance();
  const form = new FormDriver(boot.driver, instanceHandle);

  const envelopeB64 = await env.FORM_KV.get(ENVELOPE_KEY);
  if (envelopeB64 !== null) {
    try {
      form.hydrate(base64ToBytes(envelopeB64));
    } catch (e) {
      // Corrupt envelope — clear and start fresh. This branch is
      // extraordinarily unlikely (envelope shape is stable), but a
      // schema bump in the workload would land here.
      await env.FORM_KV.delete(ENVELOPE_KEY);
      return json(
        {
          error: 'corrupt envelope discarded — retry',
          detail: (e as Error).message,
        },
        500,
      );
    }
  }

  return json({
    state: form.readAll(),
    hydrated: envelopeB64 !== null,
    envelopeSizeBytes: envelopeB64 !== null ? base64ToBytes(envelopeB64).length : 0,
  });
}

interface PatchBody {
  title?: string;
  body?: string;
  priority?: string;
  cursor?: number;
}

async function handlePostForm(request: Request, env: Env): Promise<Response> {
  let patch: PatchBody;
  try {
    patch = (await request.json()) as PatchBody;
  } catch {
    return json({ error: 'invalid json body' }, 400);
  }

  if (patch.priority !== undefined && !PRIORITIES.includes(patch.priority as Priority)) {
    return json(
      { error: `bad priority '${patch.priority}' — expected one of ${PRIORITIES.join(',')}` },
      400,
    );
  }

  const { boot, instanceHandle } = await newWorkloadInstance();
  const form = new FormDriver(boot.driver, instanceHandle);

  // Hydrate first if an envelope exists — the patch layers on top of
  // the previously-persisted state.
  const priorEnvelope = await env.FORM_KV.get(ENVELOPE_KEY);
  if (priorEnvelope !== null) {
    try {
      form.hydrate(base64ToBytes(priorEnvelope));
    } catch (e) {
      await env.FORM_KV.delete(ENVELOPE_KEY);
      return json(
        {
          error: 'corrupt envelope discarded — retry',
          detail: (e as Error).message,
        },
        500,
      );
    }
  }

  if (patch.title !== undefined) form.setTitle(patch.title);
  if (patch.body !== undefined) form.setBody(patch.body);
  if (patch.priority !== undefined) form.setPriority(patch.priority as Priority);
  if (patch.cursor !== undefined) form.setCursor(patch.cursor);

  // Snapshot + persist. This is the Workers analog of the browser
  // demo's `localStorage.setItem` on every keystroke.
  const envelope = form.snapshot();
  await env.FORM_KV.put(ENVELOPE_KEY, bytesToBase64(envelope));

  return json({
    state: form.readAll(),
    envelopeSizeBytes: envelope.length,
    persistedToKv: true,
  });
}

async function handlePostSave(env: Env): Promise<Response> {
  const { boot, instanceHandle } = await newWorkloadInstance();
  const form = new FormDriver(boot.driver, instanceHandle);

  const priorEnvelope = await env.FORM_KV.get(ENVELOPE_KEY);
  if (priorEnvelope === null) {
    return json({ error: 'no envelope to mark saved — POST /form first' }, 404);
  }
  form.hydrate(base64ToBytes(priorEnvelope));
  form.markSaved();
  const envelope = form.snapshot();
  await env.FORM_KV.put(ENVELOPE_KEY, bytesToBase64(envelope));

  return json({ state: form.readAll(), envelopeSizeBytes: envelope.length });
}

async function handlePostReset(env: Env): Promise<Response> {
  await env.FORM_KV.delete(ENVELOPE_KEY);
  return json({ cleared: true });
}

function handleHealth(): Response {
  return json({ ok: true, kv: 'FORM_KV', binding: 'CompiledWasm + KV' });
}

function handleLanding(): Response {
  const body = `wasm-continuity — Cloudflare Workers deploy demo

Routes:
  GET  /form         → current form state (hydrates from KV if present)
  POST /form         → patch fields (title, body, priority, cursor); persists envelope
  POST /form/save    → clear the dirty flag
  POST /form/reset   → delete the persisted envelope
  GET  /health       → binding sanity check

Try:
  curl -X POST http://localhost:8787/form -H 'content-type: application/json' \\
    -d '{"title":"hi","body":"typing"}'
  curl http://localhost:8787/form
`;
  return new Response(body, {
    headers: { 'content-type': 'text/plain; charset=utf-8' },
  });
}

// -----------------------------------------------------------------
// Router.
// -----------------------------------------------------------------

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url);
    const path = url.pathname;
    const method = request.method.toUpperCase();

    try {
      if (path === '/' && method === 'GET') return handleLanding();
      if (path === '/health' && method === 'GET') return handleHealth();
      if (path === '/form' && method === 'GET') return await handleGetForm(env);
      if (path === '/form' && method === 'POST') return await handlePostForm(request, env);
      if (path === '/form/save' && method === 'POST') return await handlePostSave(env);
      if (path === '/form/reset' && method === 'POST') return await handlePostReset(env);
      return json({ error: `no route for ${method} ${path}` }, 404);
    } catch (e) {
      console.error('handler error:', e);
      return json({ error: 'internal error', detail: (e as Error).message }, 500);
    }
  },
} satisfies ExportedHandler<Env>;

// -----------------------------------------------------------------
// Encoding helpers.
// -----------------------------------------------------------------

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body, null, 2), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

function bytesToBase64(bytes: Uint8Array): string {
  let bin = '';
  const chunkSize = 0x8000; // avoid stack overflow with .apply on large arrays
  for (let i = 0; i < bytes.length; i += chunkSize) {
    bin += String.fromCharCode(...bytes.subarray(i, i + chunkSize));
  }
  return btoa(bin);
}

function base64ToBytes(str: string): Uint8Array {
  const bin = atob(str);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return bytes;
}
