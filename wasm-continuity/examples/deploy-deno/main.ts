// Deno demo of the wasm-continuity substrate.
//
// # What this proves
//
// The whole substrate stack — the wasm-cm runtime-guest (portable
// component executor), the form-recovery workload (a real
// `#[continuity_workload]` Rust component that round-trips its full
// state through a `ContinuityEnvelope`), the wit-js-bindgen /
// transport / embedder-callbacks host scaffold — runs unchanged under
// `Deno.serve`. **Deno consumes the browser scaffold verbatim.** The
// only things this file adds on top of a `import { bootRuntimeGuest }
// from '@tegmentum/wasmos-browser'` line are HTTP routing, per-session
// envelope persistence, and structured logging.
//
// # Shape A vs Shape B
//
// This is Shape A per the task brief: Deno pulls in the browser
// scaffold directly and no new `wasmos-deno` package is needed. Every
// primitive the scaffold reaches for (`fetch`, `WebAssembly.compile`,
// `TextEncoder`, `crypto.getRandomValues`, `performance.now`,
// `DataView`, `BigInt`) is a Web-standard global that Deno provides
// by default, and there is no dynamic-Wasm-compile ban like the one
// that forced the Workers lane to pre-decompose its components. Boot,
// `parseComponent`, `instantiateWithImports`, and `callExport` all
// succeed with the browser scaffold's code path byte-for-byte identical.
//
// # Continuity story
//
// The Deno analog of the browser demo's "close the tab" is killing
// the `deno run` process. State survives because every mutating
// request writes a fresh `ContinuityEnvelope` (produced by the
// workload's `snapshot` export) to `data/envelopes/${sessionId}.bin`;
// the next request that arrives on a freshly-started process reads the
// envelope back and calls the workload's `hydrate` export to
// reconstitute the state. The `.wasm` blob is idempotent between
// mutations.
//
// # Multi-envelope routing (new in the polish pass)
//
// Every route that touches state now takes a `:sessionId` path
// segment: `/form/:sessionId`, `/form/:sessionId/save`,
// `/form/:sessionId/reset`. Each session gets its own envelope file,
// keyed by session id. IDs are validated against a safe-path pattern
// (`[A-Za-z0-9_-]{1,64}`) so no client can escape into the parent
// directory.
//
// # Authentication
//
// Bearer-token auth guards every `/form/:sessionId` route (and the
// `/save` + `/reset` sub-actions). The shared secret is configured
// via env:
//
//   WCS_AUTH_TOKEN        — plaintext bearer token, or
//   WCS_AUTH_TOKEN_HASH   — SHA-256 hex digest of the token (takes
//                           precedence when both are set).
//
// If neither is set the endpoints run **unauthenticated** and the
// process logs a `WARN` at boot — this is the local-dev default.
// `/health` and `/` stay unauthenticated in every mode so ops probes
// don't need the secret. See the README for rotation / hashing notes.
//
// # Storage: file (default) or Deno KV
//
// - Default: `data/envelopes/${sessionId}.bin`. No unstable flags,
//   works on stock Deno 2.x.
// - Opt-in: set `STORAGE=kv` and run with `--unstable-kv` to use
//   `Deno.openKv()`. Keys land at `["envelope", sessionId]`. This is
//   the path used on Deno Deploy, which exposes a managed KV without
//   needing the flag on the server side.
//
// # Endpoints
//
//   GET  /                           — landing page.
//   GET  /health                     — { ok, storage, sessions }.
//   GET  /form/:sessionId            — return current form state (hydrate).
//   POST /form/:sessionId            — patch subset of { title, body,
//                                      priority, cursor }; persists envelope.
//   POST /form/:sessionId/save       — clear the dirty flag.
//   POST /form/:sessionId/reset      — delete the persisted envelope.
//
// # Run
//
//   cd examples/deploy-deno
//   deno task dev
//   # in another shell:
//   curl -X POST http://localhost:8000/form/alpha \
//     -H 'content-type: application/json' \
//     -d '{"title":"hi","body":"typing"}'
//   curl http://localhost:8000/form/alpha

import { bootRuntimeGuest } from '@tegmentum/wasmos-browser';
import { FormDriver, PRIORITIES, type Priority } from './form-driver.ts';
import { forRequest, newRequestId, type RequestLogger, rootLogger } from './logger.ts';

// ---------------------------------------------------------------
// Config
// ---------------------------------------------------------------

// Paths default to the wit-js-bindgen sibling repo. Overridable via
// env for CI / alternate layouts. When shipping to Deno Deploy the
// two wasm blobs must live inside the project — see `deployctl.json`.
const scriptDir = new URL('.', import.meta.url).pathname;
const DEFAULT_RUNTIME_GUEST =
  `${scriptDir}../../../wit-js-bindgen/examples/wasmos-browser/runtime-guest/wasmcm_runtime_guest.wasm`;
const DEFAULT_FORM_RECOVERY =
  `${scriptDir}../../../wit-js-bindgen/examples/wasmos-browser/runtime-guest/form-recovery.wasm`;

const RUNTIME_GUEST_WASM = Deno.env.get('RUNTIME_GUEST_WASM') ?? DEFAULT_RUNTIME_GUEST;
const FORM_RECOVERY_WASM = Deno.env.get('FORM_RECOVERY_WASM') ?? DEFAULT_FORM_RECOVERY;

const DATA_DIR = Deno.env.get('DATA_DIR') ?? `${scriptDir}data`;
const ENVELOPES_DIR = `${DATA_DIR}/envelopes`;

const STORAGE_MODE = (Deno.env.get('STORAGE') ?? 'file').toLowerCase();
const PORT = Number(Deno.env.get('PORT') ?? 8000);

// ---------------------------------------------------------------
// Auth config.
//
// Resolved once at module init so the auth path is a pure function
// of the parsed config plus the request. Precedence:
//   1. WCS_AUTH_TOKEN_HASH (SHA-256 hex, 64 chars) — if set, compare
//      against sha256(header_token). Preferred: env doesn't carry the
//      plaintext secret.
//   2. WCS_AUTH_TOKEN (plaintext) — computed to sha256 at boot and
//      compared the same way. Convenience for local dev.
//   3. Neither set — auth disabled. A `WARN` fires at boot; every
//      request logs at DEBUG-ish level under `authMode=open`.
//
// Comparison is over the 32-byte digests (fixed length) so
// timing-safe compare doesn't need string-length matching.
// ---------------------------------------------------------------

const AUTH_TOKEN_HASH_HEX = Deno.env.get('WCS_AUTH_TOKEN_HASH');
const AUTH_TOKEN_PLAINTEXT = Deno.env.get('WCS_AUTH_TOKEN');

/** Expected SHA-256 digest of the bearer token, or null when auth is disabled. */
let expectedTokenDigest: Uint8Array | null = null;

async function computeSha256(text: string): Promise<Uint8Array> {
  const bytes = new TextEncoder().encode(text);
  const digest = await crypto.subtle.digest('SHA-256', bytes);
  return new Uint8Array(digest);
}

function hexToBytes(hex: string): Uint8Array {
  if (hex.length % 2 !== 0) throw new Error(`hex string must have even length, got ${hex.length}`);
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < hex.length; i += 2) {
    out[i / 2] = parseInt(hex.slice(i, i + 2), 16);
  }
  return out;
}

/**
 * Constant-time compare of two Uint8Arrays. Returns true iff same
 * length AND every byte matches. XOR-fold pattern — no early return
 * on mismatch so timing is independent of where the first divergence
 * lands.
 */
export function ctEqual(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a[i] ^ b[i];
  return diff === 0;
}

async function resolveExpectedDigest(): Promise<Uint8Array | null> {
  if (AUTH_TOKEN_HASH_HEX) {
    if (AUTH_TOKEN_HASH_HEX.length !== 64) {
      throw new Error(
        `WCS_AUTH_TOKEN_HASH must be a 64-char SHA-256 hex digest, got ${AUTH_TOKEN_HASH_HEX.length}`,
      );
    }
    return hexToBytes(AUTH_TOKEN_HASH_HEX);
  }
  if (AUTH_TOKEN_PLAINTEXT) return await computeSha256(AUTH_TOKEN_PLAINTEXT);
  return null;
}

/** True when the request presented a valid bearer token (or auth is disabled). */
async function isAuthorized(request: Request): Promise<boolean> {
  if (expectedTokenDigest === null) return true; // auth-disabled mode
  const header = request.headers.get('authorization');
  if (!header) return false;
  const match = /^Bearer\s+(.+)$/i.exec(header);
  if (!match) return false;
  const presentedDigest = await computeSha256(match[1]);
  return ctEqual(presentedDigest, expectedTokenDigest);
}

/**
 * Resolve the auth digest for the current process. Call once at boot;
 * `router` picks up the resolved value via the module-level
 * `expectedTokenDigest`. Exported so tests can swap the digest per test.
 */
export async function initAuth(): Promise<{
  mode: 'disabled' | 'plaintext-env' | 'hash-env' | 'test-override';
}> {
  expectedTokenDigest = await resolveExpectedDigest();
  if (expectedTokenDigest === null) return { mode: 'disabled' };
  if (AUTH_TOKEN_HASH_HEX) return { mode: 'hash-env' };
  return { mode: 'plaintext-env' };
}

/**
 * Test-only helper — force the auth digest to a known value (or clear
 * it). Bypasses env-var resolution so each test can set up its own
 * auth mode without leaking config into siblings.
 */
export async function setAuthTokenForTests(token: string | null): Promise<void> {
  expectedTokenDigest = token === null ? null : await computeSha256(token);
}

// ---------------------------------------------------------------
// Runtime-guest boot — process-scoped, once per `deno run`.
//
// Unlike the Cloudflare Workers isolate model, a Deno.serve process
// is long-running by default: every request in this process reuses
// the same runtime-guest instance and the same parsed component. The
// only reason to instantiate a fresh workload instance per request
// is to `hydrate` cleanly from the on-disk envelope. If the process
// is killed and restarted, state still survives because the envelope
// is on disk.
// ---------------------------------------------------------------

interface RuntimeGuestBoot {
  driver: {
    parseComponent(bytes: Uint8Array): number;
    instantiateWithImports(
      componentHandle: number,
      imports: Array<{ interfaceName: string; providerHandle: number }>,
    ): number;
    callExport(instanceHandle: number, name: string, argFrame: Uint8Array): Uint8Array;
  };
}

let bootPromise: Promise<RuntimeGuestBoot> | null = null;
let componentHandleMemo: number | null = null;

export async function ensureBoot(): Promise<RuntimeGuestBoot> {
  if (bootPromise === null) {
    bootPromise = (async () => {
      rootLogger.info('boot: loading runtime-guest', { path: RUNTIME_GUEST_WASM });
      const rgBytes = await Deno.readFile(RUNTIME_GUEST_WASM);
      const boot = (await bootRuntimeGuest(rgBytes)) as RuntimeGuestBoot;
      rootLogger.info('boot: runtime-guest ready');
      return boot;
    })();
  }
  return bootPromise;
}

export async function ensureComponent(boot: RuntimeGuestBoot): Promise<number> {
  if (componentHandleMemo === null) {
    rootLogger.info('boot: loading form-recovery', { path: FORM_RECOVERY_WASM });
    const componentBytes = await Deno.readFile(FORM_RECOVERY_WASM);
    // parseComponent auto-falls back to cabi_realloc when the component
    // exceeds the runtime-guest's 64 KiB dispatch-scratch cap — every
    // real cargo-component-produced workload trips this; the driver
    // handles it invisibly.
    componentHandleMemo = boot.driver.parseComponent(componentBytes);
    rootLogger.info('boot: form-recovery parsed', { componentHandle: componentHandleMemo });
  }
  return componentHandleMemo;
}

export async function newWorkloadInstance(): Promise<{
  boot: RuntimeGuestBoot;
  instanceHandle: number;
}> {
  const boot = await ensureBoot();
  const componentHandle = await ensureComponent(boot);
  const instanceHandle = boot.driver.instantiateWithImports(componentHandle, []);
  return { boot, instanceHandle };
}

// ---------------------------------------------------------------
// Envelope storage — file (default) or Deno KV (opt-in).
//
// The two backends implement the same trivially-small interface so
// the HTTP handlers stay agnostic. Selection is at boot; there is no
// hot-swap.
// ---------------------------------------------------------------

export interface EnvelopeStore {
  kind: 'file' | 'kv';
  get(sessionId: string): Promise<Uint8Array | null>;
  put(sessionId: string, bytes: Uint8Array): Promise<void>;
  delete(sessionId: string): Promise<void>;
  list(): Promise<string[]>;
  close(): Promise<void>;
}

export class FileEnvelopeStore implements EnvelopeStore {
  readonly kind = 'file' as const;
  constructor(private readonly dir: string) {}

  private path(sessionId: string): string {
    return `${this.dir}/${sessionId}.bin`;
  }

  private async ensureDir(): Promise<void> {
    try {
      await Deno.mkdir(this.dir, { recursive: true });
    } catch (e) {
      if (!(e instanceof Deno.errors.AlreadyExists)) throw e;
    }
  }

  async get(sessionId: string): Promise<Uint8Array | null> {
    try {
      return await Deno.readFile(this.path(sessionId));
    } catch (e) {
      if (e instanceof Deno.errors.NotFound) return null;
      throw e;
    }
  }

  async put(sessionId: string, bytes: Uint8Array): Promise<void> {
    await this.ensureDir();
    // A production impl should write to a temp path + rename for POSIX
    // atomicity. Envelopes are idempotent so a partial write is
    // discarded and recomputed on the next request; the extra rename
    // is overkill for a demo.
    await Deno.writeFile(this.path(sessionId), bytes);
  }

  async delete(sessionId: string): Promise<void> {
    try {
      await Deno.remove(this.path(sessionId));
    } catch (e) {
      if (!(e instanceof Deno.errors.NotFound)) throw e;
    }
  }

  async list(): Promise<string[]> {
    try {
      const out: string[] = [];
      for await (const entry of Deno.readDir(this.dir)) {
        if (entry.isFile && entry.name.endsWith('.bin')) {
          out.push(entry.name.slice(0, -'.bin'.length));
        }
      }
      return out.sort();
    } catch (e) {
      if (e instanceof Deno.errors.NotFound) return [];
      throw e;
    }
  }

  close(): Promise<void> {
    return Promise.resolve();
  }
}

export class KvEnvelopeStore implements EnvelopeStore {
  readonly kind = 'kv' as const;
  // deno-lint-ignore no-explicit-any
  constructor(private readonly kv: any) {}

  async get(sessionId: string): Promise<Uint8Array | null> {
    const entry = await this.kv.get(['envelope', sessionId]);
    if (entry.value == null) return null;
    return entry.value instanceof Uint8Array ? entry.value : new Uint8Array(entry.value);
  }

  async put(sessionId: string, bytes: Uint8Array): Promise<void> {
    await this.kv.set(['envelope', sessionId], bytes);
  }

  async delete(sessionId: string): Promise<void> {
    await this.kv.delete(['envelope', sessionId]);
  }

  async list(): Promise<string[]> {
    const out: string[] = [];
    for await (const entry of this.kv.list({ prefix: ['envelope'] })) {
      out.push(String(entry.key[1]));
    }
    return out.sort();
  }

  close(): Promise<void> {
    if (typeof this.kv.close === 'function') this.kv.close();
    return Promise.resolve();
  }
}

/** Build the configured store. Called once at boot. */
export async function openStore(): Promise<EnvelopeStore> {
  if (STORAGE_MODE === 'kv') {
    // deno-lint-ignore no-explicit-any
    const openKv = (Deno as any).openKv as
      | ((path?: string) => Promise<unknown>)
      | undefined;
    if (typeof openKv !== 'function') {
      throw new Error(
        'STORAGE=kv but Deno.openKv is unavailable — this Deno was built without KV support ' +
          '(need --unstable-kv on stable releases, or Deno Deploy where KV is managed).',
      );
    }
    const kv = await openKv();
    rootLogger.info('storage: Deno KV opened');
    return new KvEnvelopeStore(kv);
  }
  rootLogger.info('storage: file backend', { dir: ENVELOPES_DIR });
  return new FileEnvelopeStore(ENVELOPES_DIR);
}

// Process-wide store handle. Lazily initialized so tests can spin up
// their own stores in isolation without touching this global.
let storePromise: Promise<EnvelopeStore> | null = null;
function ensureStore(): Promise<EnvelopeStore> {
  if (storePromise === null) storePromise = openStore();
  return storePromise;
}

// ---------------------------------------------------------------
// Session id validation.
//
// Session ids appear directly in filesystem paths (file backend) and
// as KV keys. Restrict them to a safe charset so a malicious client
// can't traverse ('../') or smuggle path separators.
// ---------------------------------------------------------------

const SESSION_ID_RE = /^[A-Za-z0-9_-]{1,64}$/;

export function isValidSessionId(id: string): boolean {
  return SESSION_ID_RE.test(id);
}

// ---------------------------------------------------------------
// HTTP handlers.
// ---------------------------------------------------------------

interface PatchBody {
  title?: string;
  body?: string;
  priority?: string;
  cursor?: number;
}

async function handleGetForm(sessionId: string, log: RequestLogger): Promise<Response> {
  const store = await ensureStore();
  const { boot, instanceHandle } = await newWorkloadInstance();
  const form = new FormDriver(boot.driver, instanceHandle);

  const envelope = await store.get(sessionId);
  if (envelope !== null) {
    try {
      form.hydrate(envelope);
    } catch (e) {
      log.error('hydrate failed — discarding corrupt envelope', {
        sessionId,
        detail: (e as Error).message,
      });
      await store.delete(sessionId);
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
    sessionId,
    state: form.readAll(),
    hydrated: envelope !== null,
    envelopeSizeBytes: envelope?.length ?? 0,
  });
}

async function handlePostForm(
  sessionId: string,
  request: Request,
  log: RequestLogger,
): Promise<Response> {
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

  const store = await ensureStore();
  const { boot, instanceHandle } = await newWorkloadInstance();
  const form = new FormDriver(boot.driver, instanceHandle);

  // Hydrate first if an envelope exists — the patch layers on top of
  // the previously-persisted state.
  const prior = await store.get(sessionId);
  if (prior !== null) {
    try {
      form.hydrate(prior);
    } catch (e) {
      log.error('hydrate failed — discarding corrupt envelope', {
        sessionId,
        detail: (e as Error).message,
      });
      await store.delete(sessionId);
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

  // Snapshot + persist. This is the Deno analog of the browser demo's
  // `localStorage.setItem` and the Workers demo's `KV.put`.
  const envelope = form.snapshot();
  await store.put(sessionId, envelope);
  log.info('envelope persisted', {
    sessionId,
    envelopeSizeBytes: envelope.length,
    storage: store.kind,
  });

  return json({
    sessionId,
    state: form.readAll(),
    envelopeSizeBytes: envelope.length,
    persisted: true,
    storage: store.kind,
  });
}

async function handlePostSave(sessionId: string, log: RequestLogger): Promise<Response> {
  const store = await ensureStore();
  const { boot, instanceHandle } = await newWorkloadInstance();
  const form = new FormDriver(boot.driver, instanceHandle);

  const prior = await store.get(sessionId);
  if (prior === null) {
    return json(
      { error: `no envelope for session '${sessionId}' — POST /form/${sessionId} first` },
      404,
    );
  }
  form.hydrate(prior);
  form.markSaved();
  const envelope = form.snapshot();
  await store.put(sessionId, envelope);
  log.info('envelope marked saved', { sessionId });

  return json({ sessionId, state: form.readAll(), envelopeSizeBytes: envelope.length });
}

async function handlePostReset(sessionId: string, log: RequestLogger): Promise<Response> {
  const store = await ensureStore();
  await store.delete(sessionId);
  log.info('envelope cleared', { sessionId });
  return json({ sessionId, cleared: true });
}

async function handleHealth(): Promise<Response> {
  const store = await ensureStore();
  return json({
    ok: true,
    storage: store.kind,
    sessions: await store.list(),
  });
}

function handleLanding(): Response {
  const body = `wasm-continuity — Deno deploy demo

Routes (sessionId is any [A-Za-z0-9_-]{1,64}):
  GET  /form/:sessionId         → current form state (hydrates from storage)
  POST /form/:sessionId         → patch fields (title, body, priority, cursor)
  POST /form/:sessionId/save    → clear the dirty flag
  POST /form/:sessionId/reset   → delete this session's persisted envelope
  GET  /health                  → { ok, storage, sessions[] }

Try (each session is fully isolated):
  curl -X POST http://localhost:${PORT}/form/alpha \\
    -H 'content-type: application/json' -d '{"title":"A"}'
  curl -X POST http://localhost:${PORT}/form/beta \\
    -H 'content-type: application/json' -d '{"title":"B"}'
  curl http://localhost:${PORT}/form/alpha   # → title: A
  curl http://localhost:${PORT}/form/beta    # → title: B

State survives a process restart — kill this process, restart it,
GET /form/:sessionId again.
`;
  return new Response(body, {
    headers: { 'content-type': 'text/plain; charset=utf-8' },
  });
}

// ---------------------------------------------------------------
// Router.
// ---------------------------------------------------------------

// Split /form/:sessionId[/save|/reset] into (sessionId, action?).
// Returns null when the path doesn't match /form/... at all.
export function matchFormRoute(path: string): { sessionId: string; action: string | null } | null {
  // Strip leading /form
  const rest = path.startsWith('/form/') ? path.slice('/form/'.length) : null;
  if (rest === null) return null;
  if (rest.length === 0) return null;
  // rest is either "sessionId" or "sessionId/action"
  const slash = rest.indexOf('/');
  if (slash === -1) return { sessionId: rest, action: null };
  const sessionId = rest.slice(0, slash);
  const action = rest.slice(slash + 1);
  if (action.length === 0) return { sessionId, action: null };
  return { sessionId, action };
}

export async function router(request: Request): Promise<Response> {
  const requestId = request.headers.get('x-request-id') ?? newRequestId();
  const log = forRequest(requestId);
  const url = new URL(request.url);
  const path = url.pathname;
  const method = request.method.toUpperCase();
  const startedAt = performance.now();

  log.info('request received', { method, path });

  let response: Response;
  try {
    response = await dispatch(method, path, request, log);
  } catch (e) {
    log.error('handler exception', {
      method,
      path,
      detail: (e as Error).message,
    });
    response = json({ error: 'internal error', detail: (e as Error).message }, 500);
  }

  // Attach the request id to the response so clients can correlate.
  response.headers.set('x-request-id', requestId);
  log.info('request done', {
    method,
    path,
    status: response.status,
    durationMs: Math.round((performance.now() - startedAt) * 100) / 100,
  });
  return response;
}

async function dispatch(
  method: string,
  path: string,
  request: Request,
  log: RequestLogger,
): Promise<Response> {
  if (path === '/' && method === 'GET') return handleLanding();
  if (path === '/health' && method === 'GET') return await handleHealth();

  const match = matchFormRoute(path);
  if (match !== null) {
    if (!(await isAuthorized(request))) {
      // Uniform message regardless of missing-vs-wrong so a probing
      // client can't distinguish "no token accepted" from "wrong token".
      log.warn('auth rejected', { path });
      return json({ error: 'unauthorized' }, 401);
    }
    if (!isValidSessionId(match.sessionId)) {
      return json(
        {
          error: `invalid session id '${match.sessionId}' — must match [A-Za-z0-9_-]{1,64}`,
        },
        400,
      );
    }
    if (match.action === null) {
      if (method === 'GET') return await handleGetForm(match.sessionId, log);
      if (method === 'POST') return await handlePostForm(match.sessionId, request, log);
    } else if (match.action === 'save' && method === 'POST') {
      return await handlePostSave(match.sessionId, log);
    } else if (match.action === 'reset' && method === 'POST') {
      return await handlePostReset(match.sessionId, log);
    }
    return json({ error: `no route for ${method} ${path}` }, 404);
  }

  return json({ error: `no route for ${method} ${path}` }, 404);
}

// ---------------------------------------------------------------
// Encoding helpers.
// ---------------------------------------------------------------

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body, null, 2), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

// ---------------------------------------------------------------
// Boot.
// ---------------------------------------------------------------

// The whole boot block is wrapped in `import.meta.main` so `test.ts`
// can import the module for unit coverage without spinning up an
// HTTP listener.
if (import.meta.main) {
  rootLogger.info('deno demo starting', {
    port: PORT,
    runtimeGuestWasm: RUNTIME_GUEST_WASM,
    formRecoveryWasm: FORM_RECOVERY_WASM,
    dataDir: DATA_DIR,
    storage: STORAGE_MODE,
  });

  // Resolve auth config. `disabled` mode emits a WARN so it's obvious
  // when the demo is running open (local dev default).
  try {
    const auth = await initAuth();
    if (auth.mode === 'disabled') {
      rootLogger.warn('auth: DISABLED — /form/:sessionId endpoints are open. ' +
        'Set WCS_AUTH_TOKEN or WCS_AUTH_TOKEN_HASH to enable bearer-token auth.');
    } else {
      rootLogger.info('auth: enabled', { mode: auth.mode });
    }
  } catch (e) {
    rootLogger.error('auth config invalid — refusing to boot', {
      detail: (e as Error).message,
    });
    Deno.exit(2);
  }

  // Warm the runtime-guest at boot so the first request doesn't pay
  // the ~30 ms compile + link cost. Errors here surface at startup
  // rather than mid-request.
  try {
    await ensureBoot();
    await ensureComponent(await ensureBoot());
    await ensureStore();
    rootLogger.info('preload complete', { componentHandle: componentHandleMemo });
  } catch (e) {
    rootLogger.error('preload failed — HTTP handlers will retry on first request', {
      detail: (e as Error).message,
    });
  }

  Deno.serve({ port: PORT }, router);
}
