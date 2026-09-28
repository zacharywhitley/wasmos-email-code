// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Zero-dep Chrome DevTools Protocol (CDP) client for the M8
// bisection + two-browser demo. Uses only Node builtins:
//   - fetch (HTTP /json/version, /json/new, /json/close)
//   - WebSocket (undici built-in from Node 22+)
//
// Contract:
//   const client = new CdpClient(browserWsUrl);
//   await client.connect();
//   const pageId = await client.newPage(url);
//   await client.attachToPage(pageId);
//   const result = await client.eval('document.title');
//   await client.close();
//
// This client is deliberately narrow: it opens ONE target attachment
// via Target.attachToTarget and exposes a small subset of the
// Runtime.evaluate / Target.createTarget / Target.closeTarget verbs.
// If M8 grows into needing Page/Network/Fetch domains, extend here.

// Prefer the built-in WebSocket (Node 22+); fall back to nothing.
const WS = globalThis.WebSocket;
if (!WS) {
    throw new Error('No WebSocket available. Node 22+ required for built-in WebSocket.');
}

export class CdpClient {
    constructor(browserWsUrl, opts = {}) {
        this.browserWsUrl = browserWsUrl;
        this.debug = !!opts.debug;
        this.socket = null;
        this._nextId = 1;
        this._pending = new Map(); // id → {resolve, reject}
        this._sessionListeners = new Map(); // sessionId → (evt) => void
        this._sessionId = null; // attached session for target
    }

    _log(...a) { if (this.debug) console.log('[cdp]', ...a); }

    connect() {
        return new Promise((resolve, reject) => {
            this.socket = new WS(this.browserWsUrl);
            this.socket.addEventListener('open', () => {
                this._log('open');
                resolve();
            }, { once: true });
            this.socket.addEventListener('error', (e) => {
                reject(new Error(`CDP WS error: ${e.message || e}`));
            }, { once: true });
            this.socket.addEventListener('message', (evt) => {
                let msg;
                try {
                    msg = JSON.parse(evt.data);
                } catch (e) {
                    this._log('bad json', evt.data);
                    return;
                }
                if (msg.id) {
                    const p = this._pending.get(msg.id);
                    if (p) {
                        this._pending.delete(msg.id);
                        if (msg.error) p.reject(new Error(`CDP: ${JSON.stringify(msg.error)}`));
                        else p.resolve(msg.result);
                    }
                } else if (msg.method === 'Target.receivedMessageFromTarget') {
                    const sid = msg.params.sessionId;
                    const inner = JSON.parse(msg.params.message);
                    if (inner.id) {
                        const p = this._pending.get(`${sid}:${inner.id}`);
                        if (p) {
                            this._pending.delete(`${sid}:${inner.id}`);
                            if (inner.error) p.reject(new Error(`CDP session ${sid}: ${JSON.stringify(inner.error)}`));
                            else p.resolve(inner.result);
                        }
                    } else if (inner.method) {
                        const listener = this._sessionListeners.get(sid);
                        if (listener) listener(inner);
                    }
                } else if (msg.method === 'Target.detachedFromTarget') {
                    this._log('detachedFromTarget', msg.params);
                }
                // Otherwise: unhandled event on top-level connection.
            });
            this.socket.addEventListener('close', () => {
                this._log('close');
                for (const p of this._pending.values()) {
                    p.reject(new Error('CDP connection closed'));
                }
                this._pending.clear();
            }, { once: true });
        });
    }

    _sendRaw(msg) {
        this.socket.send(JSON.stringify(msg));
    }

    // Send on the browser-level connection.
    _send(method, params = {}) {
        const id = this._nextId++;
        const p = new Promise((resolve, reject) => this._pending.set(id, { resolve, reject }));
        this._sendRaw({ id, method, params });
        return p;
    }

    // Send on an attached target session (wraps via Target.sendMessageToTarget).
    _sendSession(sessionId, method, params = {}) {
        const innerId = this._nextId++;
        const p = new Promise((resolve, reject) => this._pending.set(`${sessionId}:${innerId}`, { resolve, reject }));
        const inner = { id: innerId, method, params };
        this._sendRaw({
            id: this._nextId++,
            method: 'Target.sendMessageToTarget',
            params: { sessionId, message: JSON.stringify(inner) },
        });
        return p;
    }

    // Open a new page target and attach to it. Returns the sessionId.
    async attachNewPage(url = 'about:blank') {
        const { targetId } = await this._send('Target.createTarget', { url });
        this._log(`created target ${targetId}`);
        const { sessionId } = await this._send('Target.attachToTarget', { targetId, flatten: false });
        this._log(`attached session ${sessionId}`);
        this._sessionId = sessionId;
        this._targetId = targetId;
        // Enable Runtime so evaluate works.
        await this._sendSession(sessionId, 'Runtime.enable', {});
        await this._sendSession(sessionId, 'Page.enable', {});
        return { sessionId, targetId };
    }

    on(sessionId, listener) {
        this._sessionListeners.set(sessionId, listener);
    }

    async navigate(url) {
        await this._sendSession(this._sessionId, 'Page.navigate', { url });
    }

    async evaluate(expression, awaitPromise = false) {
        const r = await this._sendSession(this._sessionId, 'Runtime.evaluate', {
            expression, awaitPromise, returnByValue: true,
        });
        if (r.exceptionDetails) {
            throw new Error(`Runtime.evaluate exception: ${JSON.stringify(r.exceptionDetails)}`);
        }
        return r.result && r.result.value;
    }

    async closeTarget() {
        if (this._targetId) {
            try { await this._send('Target.closeTarget', { targetId: this._targetId }); }
            catch (_) {}
        }
    }

    close() {
        try { this.socket.close(); } catch (_) {}
    }
}

// Convenience helper: given a Chrome remote-debugging port, fetch the
// browser WebSocket URL.
export async function getBrowserWsUrl(host = '127.0.0.1', port = 9222) {
    const r = await fetch(`http://${host}:${port}/json/version`);
    const j = await r.json();
    if (!j.webSocketDebuggerUrl) throw new Error(`no webSocketDebuggerUrl at ${host}:${port}`);
    return j.webSocketDebuggerUrl;
}
