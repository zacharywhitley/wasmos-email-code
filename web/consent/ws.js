// WebSocket client for the UserConsent bridge.
//
// Server envelope shapes (see design contract):
//   controld -> browser: hello | consent_prompt | consent_cancelled | pong |
//                        session_revoked
//   browser -> controld: ping | consent_approve | consent_reject
//
// Auth: Sec-WebSocket-Protocol carries two entries:
//   - "webmachine.consent.v1"           (protocol selector, server echoes)
//   - "bearer.<session_token>"          (session bearer)
// The browser WebSocket API can't set arbitrary headers on the upgrade, so the
// subprotocol channel is the only place a token can ride without leaking into
// server access logs like ?token= would.

import { getLiveSession, clearSession } from "./app.js";

const PROTO = "webmachine.consent.v1";
const WS_PATH = "/v1/consent/ws";

// close codes the server may use
const CODE_SESSION_REVOKED = 4401;
const CODE_MALFORMED = 4400;

// -----------------------------------------------------------------------------

/**
 * ConsentSocket wraps a reconnecting WebSocket. Consumers listen for events on
 * `.events` (an EventTarget):
 *   - "open"                (detail: { tab_id, session_id_short, heartbeat_secs })
 *   - "prompt"              (detail: ConsentPrompt object)
 *   - "cancelled"           (detail: { req_id, reason })
 *   - "revoked"             (detail: none)  — session revoked; caller should redirect to login
 *   - "close"               (detail: { code, reason, willReconnect })
 *   - "status"              (detail: { state: "connecting"|"open"|"reconnecting"|"closed" })
 */
export class ConsentSocket {
    constructor() {
        this.events = new EventTarget();
        /** @type {WebSocket | null} */
        this._sock = null;
        this._closedByCaller = false;
        this._reconnectAttempt = 0;
        this._reconnectTimer = 0;
        this._heartbeatSecs = 25;
        this._heartbeatTimer = 0;
        this._tabId = null;
    }

    start() {
        this._closedByCaller = false;
        this._connect();
    }

    stop() {
        this._closedByCaller = true;
        if (this._reconnectTimer) {
            clearTimeout(this._reconnectTimer);
            this._reconnectTimer = 0;
        }
        this._stopHeartbeat();
        if (this._sock) {
            try {
                this._sock.close(1000, "client stop");
            } catch (_e) { /* ignore */ }
            this._sock = null;
        }
    }

    /** Send a ConsentApprove. */
    sendApprove(payload) {
        this._send({ type: "consent_approve", ...payload });
    }

    /** Send a ConsentReject. */
    sendReject(reqId, reason, detail) {
        const msg = { type: "consent_reject", req_id: reqId, reason };
        if (detail) msg.detail = String(detail).slice(0, 512);
        this._send(msg);
    }

    // ---- internals ----

    _connect() {
        const session = getLiveSession();
        if (!session) {
            this._emitStatus("closed");
            this._dispatch("revoked");
            return;
        }
        this._emitStatus(this._reconnectAttempt === 0 ? "connecting" : "reconnecting");

        const scheme = window.location.protocol === "https:" ? "wss:" : "ws:";
        const url = `${scheme}//${window.location.host}${WS_PATH}`;

        let sock;
        try {
            sock = new WebSocket(url, [
                PROTO,
                "bearer." + session.session_token,
            ]);
        } catch (e) {
            console.error("ConsentSocket: constructor failed", e);
            this._scheduleReconnect();
            return;
        }
        this._sock = sock;

        sock.addEventListener("open", () => {
            this._reconnectAttempt = 0;
            this._emitStatus("open");
        });

        sock.addEventListener("message", (ev) => {
            this._onFrame(ev.data);
        });

        sock.addEventListener("error", (ev) => {
            console.warn("ConsentSocket: error", ev);
        });

        sock.addEventListener("close", (ev) => {
            this._stopHeartbeat();
            this._sock = null;
            const willReconnect =
                !this._closedByCaller && ev.code !== CODE_SESSION_REVOKED;
            this._dispatch("close", {
                code: ev.code,
                reason: ev.reason,
                willReconnect,
            });
            if (ev.code === CODE_SESSION_REVOKED) {
                clearSession();
                this._dispatch("revoked");
                this._emitStatus("closed");
                return;
            }
            if (this._closedByCaller) {
                this._emitStatus("closed");
                return;
            }
            this._scheduleReconnect();
        });
    }

    _scheduleReconnect() {
        this._emitStatus("reconnecting");
        this._reconnectAttempt += 1;
        // Exponential backoff with full jitter, capped at 30s.
        const base = Math.min(30_000, 500 * Math.pow(2, this._reconnectAttempt - 1));
        const delay = Math.floor(Math.random() * base) + 250;
        this._reconnectTimer = setTimeout(() => {
            this._reconnectTimer = 0;
            this._connect();
        }, delay);
    }

    _onFrame(raw) {
        let msg;
        try {
            msg = JSON.parse(raw);
        } catch (e) {
            console.warn("ConsentSocket: non-JSON frame dropped", e);
            return;
        }
        if (!msg || typeof msg.type !== "string") {
            console.warn("ConsentSocket: untagged frame dropped", msg);
            return;
        }
        switch (msg.type) {
            case "hello":
                this._tabId = msg.tab_id || null;
                if (typeof msg.heartbeat_secs === "number" && msg.heartbeat_secs > 0) {
                    this._heartbeatSecs = msg.heartbeat_secs;
                }
                this._startHeartbeat();
                this._dispatch("open", {
                    tab_id: msg.tab_id,
                    session_id_short: msg.session_id_short,
                    heartbeat_secs: this._heartbeatSecs,
                });
                // Re-dispatch any prompts the server remembered for this session
                // that this tab hasn't seen yet (survives a socket bounce).
                if (Array.isArray(msg.pending)) {
                    for (const p of msg.pending) {
                        if (p && p.type === "consent_prompt") {
                            this._dispatch("prompt", p);
                        }
                    }
                }
                break;
            case "consent_prompt":
                this._dispatch("prompt", msg);
                break;
            case "consent_cancelled":
                this._dispatch("cancelled", {
                    req_id: msg.req_id,
                    reason: msg.reason || "unknown",
                });
                break;
            case "pong":
                // Nothing to do; the receipt itself resets liveness on the server.
                break;
            case "session_revoked":
                clearSession();
                this._dispatch("revoked");
                break;
            default:
                console.warn("ConsentSocket: unknown message type", msg.type);
        }
    }

    _send(obj) {
        if (!this._sock || this._sock.readyState !== WebSocket.OPEN) {
            console.warn("ConsentSocket: dropped send while socket is closed", obj.type);
            return false;
        }
        try {
            this._sock.send(JSON.stringify(obj));
            return true;
        } catch (e) {
            console.warn("ConsentSocket: send failed", e);
            return false;
        }
    }

    _startHeartbeat() {
        this._stopHeartbeat();
        const period = Math.max(5, this._heartbeatSecs) * 1000;
        this._heartbeatTimer = setInterval(() => {
            this._send({ type: "ping", client_time_ms: Date.now() });
        }, period);
    }

    _stopHeartbeat() {
        if (this._heartbeatTimer) {
            clearInterval(this._heartbeatTimer);
            this._heartbeatTimer = 0;
        }
    }

    _dispatch(name, detail) {
        this.events.dispatchEvent(new CustomEvent(name, { detail }));
    }

    _emitStatus(state) {
        this._dispatch("status", { state });
    }
}
