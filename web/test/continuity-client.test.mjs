// Browser-lane continuity client tests. Node's built-in
// test runner + fetch stub — no Playwright needed for the
// wire-shape assertions.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import http from 'node:http';

import { sendEnvelope, wireHandoffButton } from '../src/continuity/index.js';

function startEchoServer(mode) {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      let body = '';
      req.on('data', (c) => (body += c));
      req.on('end', () => {
        if (mode === 'activated') {
          res.writeHead(200, { 'content-type': 'application/json' });
          res.end(
            JSON.stringify({
              ack: 'activated',
              activated_generation: 2,
              // Echo body length back so we can assert the
              // client actually shipped bytes.
              echoed_bytes: body.length,
            }),
          );
        } else if (mode === 'rejected') {
          res.writeHead(200, { 'content-type': 'application/json' });
          res.end(
            JSON.stringify({
              ack: 'rejected',
              reason: 'smoke destination refuses everything',
            }),
          );
        } else if (mode === 'oversize') {
          res.writeHead(413, { 'content-type': 'text/plain' });
          res.end('too big');
        } else {
          res.writeHead(500);
          res.end();
        }
      });
    });
    server.listen(0, '127.0.0.1', () => {
      const addr = server.address();
      resolve({ server, url: `http://127.0.0.1:${addr.port}/handoff` });
    });
  });
}

function fakeEnvelope() {
  return { body: { workload_id: 'test' }, integrity: { algorithm: 'blake3', digest: '0'.repeat(64) } };
}

test('sendEnvelope returns Activated when the server accepts', async () => {
  const { server, url } = await startEchoServer('activated');
  try {
    const ack = await sendEnvelope(url, fakeEnvelope());
    assert.equal(ack.ack, 'activated');
    assert.equal(ack.activated_generation, 2);
  } finally {
    server.close();
  }
});

test('sendEnvelope returns Rejected when the server refuses', async () => {
  const { server, url } = await startEchoServer('rejected');
  try {
    const ack = await sendEnvelope(url, fakeEnvelope());
    assert.equal(ack.ack, 'rejected');
    assert.match(ack.reason, /smoke destination/);
  } finally {
    server.close();
  }
});

test('sendEnvelope translates 413 to a legible Rejected', async () => {
  const { server, url } = await startEchoServer('oversize');
  try {
    const ack = await sendEnvelope(url, fakeEnvelope());
    assert.equal(ack.ack, 'rejected');
    assert.match(ack.reason, /payload too large/i);
  } finally {
    server.close();
  }
});

test('sendEnvelope translates non-2xx HTTP into a legible Rejected', async () => {
  const { server, url } = await startEchoServer('500');
  try {
    const ack = await sendEnvelope(url, fakeEnvelope());
    assert.equal(ack.ack, 'rejected');
    assert.match(ack.reason, /http 500/);
  } finally {
    server.close();
  }
});

test('sendEnvelope accepts Uint8Array bytes verbatim', async () => {
  const { server, url } = await startEchoServer('activated');
  try {
    const bytes = new TextEncoder().encode(JSON.stringify(fakeEnvelope()));
    const ack = await sendEnvelope(url, bytes);
    assert.equal(ack.ack, 'activated');
  } finally {
    server.close();
  }
});

test('sendEnvelope honors abort signal', async () => {
  const { server, url } = await startEchoServer('activated');
  const controller = new AbortController();
  controller.abort(new Error('cancelled by test'));
  try {
    await assert.rejects(
      () => sendEnvelope(url, fakeEnvelope(), { signal: controller.signal }),
      /cancelled by test/,
    );
  } finally {
    server.close();
  }
});

test('wireHandoffButton fires freezeEnvelope + sendEnvelope on click', async () => {
  const { server, url } = await startEchoServer('activated');
  try {
    // Node has no DOM; hand-roll the minimum EventTarget API
    // wireHandoffButton uses: addEventListener,
    // removeEventListener, setAttribute, removeAttribute.
    const listeners = {};
    const el = {
      addEventListener(name, fn) {
        (listeners[name] = listeners[name] || []).push(fn);
      },
      removeEventListener(name, fn) {
        if (!listeners[name]) return;
        listeners[name] = listeners[name].filter((f) => f !== fn);
      },
      setAttribute() {},
      removeAttribute() {},
    };
    let acks = [];
    let frozeCount = 0;
    const unsub = wireHandoffButton(el, {
      endpoint: url,
      freezeEnvelope: async () => {
        frozeCount += 1;
        return new TextEncoder().encode(JSON.stringify(fakeEnvelope()));
      },
      onAck: (a) => acks.push(a),
    });

    const click = { preventDefault: () => {} };
    for (const fn of listeners.click ?? []) {
      await fn(click);
    }
    assert.equal(frozeCount, 1);
    assert.equal(acks.length, 1);
    assert.equal(acks[0].ack, 'activated');
    assert.equal(acks[0].activated_generation, 2);

    unsub();
    assert.deepEqual(listeners.click, []);
  } finally {
    server.close();
  }
});
