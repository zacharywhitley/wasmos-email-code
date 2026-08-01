// deno test — smoke coverage for the wasm-continuity Deno demo.
//
// Runs against the real wasm blobs (`wasmcm_runtime_guest.wasm` and
// `form-recovery.wasm`) so it exercises the same boot →
// parseComponent → instantiateWithImports → callExport stack the HTTP
// handlers use. No mocking of the wasm layer — that would defeat the
// point of the demo.
//
// Coverage:
//
//   1. Boot: bootRuntimeGuest + parseComponent + instantiateWithImports
//      succeed on `form-recovery.wasm`.
//   2. Round-trip: POST-shaped patch → snapshot envelope → new
//      instance → hydrate → readAll returns the same state.
//   3. Restart-survives: write envelope to disk, throw away the
//      in-process store, re-open, hydrate → matches.
//   4. Validation: bad JSON body → 400; bad priority → 400.
//   5. Route parsing + session-id validation.
//
// Run:
//
//   deno task test
//
// Or directly:
//
//   deno test --allow-read --allow-write --allow-env --allow-net test.ts

import { assert, assertEquals, assertThrows } from '@std/assert';

import { FormDriver, type Priority } from './form-driver.ts';
import {
  ctEqual,
  ensureBoot,
  ensureComponent,
  FileEnvelopeStore,
  isValidSessionId,
  matchFormRoute,
  newWorkloadInstance,
  router,
  setAuthTokenForTests,
} from './main.ts';

// -----------------------------------------------------------------
// Test-scoped scratch dir. Each test gets its own so parallel runs
// don't collide.
// -----------------------------------------------------------------

async function withTempDir<T>(fn: (dir: string) => Promise<T>): Promise<T> {
  const dir = await Deno.makeTempDir({ prefix: 'wasm-continuity-deno-test-' });
  try {
    return await fn(dir);
  } finally {
    try {
      await Deno.remove(dir, { recursive: true });
    } catch {
      // best-effort
    }
  }
}

// -----------------------------------------------------------------
// 1. Boot: runtime-guest + component parse + instance
// -----------------------------------------------------------------

Deno.test('boot: runtime-guest + parseComponent + instantiateWithImports succeed', async () => {
  const boot = await ensureBoot();
  assert(typeof boot.driver.parseComponent === 'function', 'driver.parseComponent should exist');
  assert(
    typeof boot.driver.instantiateWithImports === 'function',
    'driver.instantiateWithImports should exist',
  );
  assert(typeof boot.driver.callExport === 'function', 'driver.callExport should exist');

  const componentHandle = await ensureComponent(boot);
  assert(componentHandle > 0, `componentHandle should be positive, got ${componentHandle}`);

  const { instanceHandle } = await newWorkloadInstance();
  assert(instanceHandle > 0, `instanceHandle should be positive, got ${instanceHandle}`);
});

// -----------------------------------------------------------------
// 2. Round-trip: patch → snapshot → new instance → hydrate → identical
// -----------------------------------------------------------------

Deno.test('round-trip: snapshot in one instance, hydrate in another, state matches', async () => {
  const { boot, instanceHandle: h1 } = await newWorkloadInstance();
  const src = new FormDriver(boot.driver, h1);

  // NB: the workload clamps `cursor` to `body.length` (a "cursor
  // can't be past the end of the body" invariant enforced by the
  // Rust workload's `set-cursor` impl). Pick a body long enough that
  // cursor lands where we ask it to.
  const bodyText = 'round-trip-body-longer-than-cursor-value';
  src.setTitle('round-trip-title');
  src.setBody(bodyText);
  src.setPriority('high' as Priority);
  src.setCursor(7);

  const envelope = src.snapshot();
  assert(envelope.byteLength > 0, 'snapshot envelope should not be empty');
  const srcState = src.readAll();

  // Sanity: the workload actually preserved what we set.
  assertEquals(srcState.title, 'round-trip-title');
  assertEquals(srcState.body, bodyText);
  assertEquals(srcState.priority, 'high');
  assertEquals(srcState.cursor, 7);

  // Fresh instance, hydrate from the envelope.
  const { instanceHandle: h2 } = await newWorkloadInstance();
  const dst = new FormDriver(boot.driver, h2);
  dst.hydrate(envelope);
  const dstState = dst.readAll();

  assertEquals(dstState, srcState, 'hydrated state must match snapshotted state');
});

// -----------------------------------------------------------------
// 3. Restart-survives: envelope file survives a store re-open
// -----------------------------------------------------------------

Deno.test('restart-survives: envelope persisted then re-read hydrates identically', async () => {
  await withTempDir(async (dir) => {
    const envelopesDir = `${dir}/envelopes`;

    // "Before restart": snapshot + persist via store #1.
    const store1 = new FileEnvelopeStore(envelopesDir);
    const { boot, instanceHandle: h1 } = await newWorkloadInstance();
    const src = new FormDriver(boot.driver, h1);
    src.setTitle('persisted');
    src.setBody('across-restart');
    src.setPriority('normal' as Priority);
    src.setCursor(7);
    const envelope = src.snapshot();
    const srcState = src.readAll();
    await store1.put('session-x', envelope);
    await store1.close();

    // "After restart": open a fresh store instance pointed at the
    // same directory and re-hydrate. This simulates the demo's
    // `pkill deno; deno task dev` cycle without the process boundary.
    const store2 = new FileEnvelopeStore(envelopesDir);
    const persisted = await store2.get('session-x');
    assert(persisted !== null, 'envelope must survive store restart');
    assertEquals(persisted.byteLength, envelope.byteLength, 'envelope size preserved');

    const { instanceHandle: h2 } = await newWorkloadInstance();
    const dst = new FormDriver(boot.driver, h2);
    dst.hydrate(persisted);
    assertEquals(dst.readAll(), srcState, 'hydrated state after restart must match');

    // list() should surface the session id.
    const sessions = await store2.list();
    assertEquals(sessions, ['session-x']);

    // delete() should clean up.
    await store2.delete('session-x');
    assertEquals(await store2.get('session-x'), null);
    await store2.close();
  });
});

// -----------------------------------------------------------------
// 4. Validation: bad JSON, bad priority, bad session id
// -----------------------------------------------------------------

Deno.test('validation: POST /form/:id with malformed JSON body returns 400', async () => {
  const req = new Request('http://localhost/form/valid-session', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: 'not-json',
  });
  const res = await router(req);
  assertEquals(res.status, 400);
  const body = await res.json();
  assertEquals(body.error, 'invalid json body');
});

Deno.test('validation: POST /form/:id with bogus priority returns 400', async () => {
  const req = new Request('http://localhost/form/valid-session', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ priority: 'bogus' }),
  });
  const res = await router(req);
  assertEquals(res.status, 400);
  const body = await res.json();
  assert(
    typeof body.error === 'string' && body.error.includes("bad priority 'bogus'"),
    `unexpected error message: ${body.error}`,
  );
});

Deno.test('validation: session id with path traversal is rejected', async () => {
  const req = new Request('http://localhost/form/..%2Fetc', {
    method: 'GET',
  });
  const res = await router(req);
  assertEquals(res.status, 400);
  const body = await res.json();
  assert(body.error.includes('invalid session id'), `unexpected error: ${body.error}`);
});

Deno.test('validation: session id with slash inside is treated as an action segment', () => {
  // "alpha/bogus" splits into sessionId "alpha", action "bogus" — the
  // router returns 404 because "bogus" isn't save/reset. This is the
  // correct behavior (route not found) rather than a validation error.
  const m = matchFormRoute('/form/alpha/bogus');
  assertEquals(m, { sessionId: 'alpha', action: 'bogus' });
});

// -----------------------------------------------------------------
// 5. Route + session-id parsing (pure functions)
// -----------------------------------------------------------------

Deno.test('matchFormRoute: recognizes /form/:sessionId and its sub-actions', () => {
  assertEquals(matchFormRoute('/form/alpha'), { sessionId: 'alpha', action: null });
  assertEquals(matchFormRoute('/form/alpha/save'), { sessionId: 'alpha', action: 'save' });
  assertEquals(matchFormRoute('/form/alpha/reset'), { sessionId: 'alpha', action: 'reset' });
  assertEquals(matchFormRoute('/form/'), null);
  assertEquals(matchFormRoute('/form'), null);
  assertEquals(matchFormRoute('/health'), null);
  assertEquals(matchFormRoute('/'), null);
});

Deno.test('isValidSessionId: accepts safe ids, rejects path-hazard chars', () => {
  // Accept:
  assert(isValidSessionId('alpha'));
  assert(isValidSessionId('session-123'));
  assert(isValidSessionId('user_42'));
  assert(isValidSessionId('a'));
  assert(isValidSessionId('a'.repeat(64)));
  // Reject:
  assert(!isValidSessionId(''));
  assert(!isValidSessionId('a'.repeat(65)));
  assert(!isValidSessionId('../etc'));
  assert(!isValidSessionId('a/b'));
  assert(!isValidSessionId('a.b'));
  assert(!isValidSessionId('a b'));
  assert(!isValidSessionId('a '));
});

// -----------------------------------------------------------------
// 6. Store: bad hydrate payload rejected
// -----------------------------------------------------------------

Deno.test('hydrate: rejects garbage envelope with a descriptive error', async () => {
  const { boot, instanceHandle } = await newWorkloadInstance();
  const form = new FormDriver(boot.driver, instanceHandle);
  // hydrate is synchronous — it throws rather than returning a
  // rejected promise. `assertThrows` is the right shape here.
  assertThrows(() => form.hydrate(new Uint8Array([0, 1, 2, 3, 4, 5])), Error);
});

// -----------------------------------------------------------------
// 7. Bearer-token auth
// -----------------------------------------------------------------

Deno.test('auth: ctEqual is length-sensitive and byte-sensitive', () => {
  assert(ctEqual(new Uint8Array([1, 2, 3]), new Uint8Array([1, 2, 3])));
  assert(!ctEqual(new Uint8Array([1, 2, 3]), new Uint8Array([1, 2, 4])));
  assert(!ctEqual(new Uint8Array([1, 2, 3]), new Uint8Array([1, 2, 3, 4])));
  assert(!ctEqual(new Uint8Array([]), new Uint8Array([0])));
  assert(ctEqual(new Uint8Array([]), new Uint8Array([])));
});

Deno.test('auth: disabled mode allows /form/:id without a token', async () => {
  await setAuthTokenForTests(null); // disabled
  try {
    const req = new Request('http://localhost/form/valid-session', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ priority: 'bogus' }), // 400 for the priority, not 401
    });
    const res = await router(req);
    assertEquals(res.status, 400, 'auth disabled → priority validation runs, not the auth guard');
  } finally {
    await setAuthTokenForTests(null); // reset
  }
});

Deno.test('auth: enabled + no header → 401', async () => {
  await setAuthTokenForTests('test-token-abc');
  try {
    const req = new Request('http://localhost/form/valid-session', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ title: 'hi' }),
    });
    const res = await router(req);
    assertEquals(res.status, 401);
    const body = await res.json();
    assertEquals(body.error, 'unauthorized');
  } finally {
    await setAuthTokenForTests(null);
  }
});

Deno.test('auth: enabled + wrong token → 401 (uniform response)', async () => {
  await setAuthTokenForTests('test-token-abc');
  try {
    const req = new Request('http://localhost/form/valid-session', {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        authorization: 'Bearer wrong-token',
      },
      body: JSON.stringify({ title: 'hi' }),
    });
    const res = await router(req);
    assertEquals(res.status, 401);
    const body = await res.json();
    // Uniform message — must not leak length/prefix hints.
    assertEquals(body.error, 'unauthorized');
  } finally {
    await setAuthTokenForTests(null);
  }
});

Deno.test('auth: enabled + correct token → passes to handler', async () => {
  await setAuthTokenForTests('test-token-abc');
  try {
    const req = new Request('http://localhost/form/valid-session', {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        authorization: 'Bearer test-token-abc',
      },
      body: JSON.stringify({ priority: 'bogus' }), // 400 for the priority, not 401
    });
    const res = await router(req);
    assertEquals(
      res.status,
      400,
      'correct token → auth passes → priority validation runs and returns 400',
    );
  } finally {
    await setAuthTokenForTests(null);
  }
});

Deno.test('auth: /health stays open even when auth is enabled', async () => {
  await setAuthTokenForTests('test-token-abc');
  try {
    const req = new Request('http://localhost/health', { method: 'GET' });
    const res = await router(req);
    assertEquals(res.status, 200, '/health must not require a bearer token');
  } finally {
    await setAuthTokenForTests(null);
  }
});
