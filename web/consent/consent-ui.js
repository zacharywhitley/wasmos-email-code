// Consent prompt UI.
//
// Owns the modal, the single-in-flight browser prompt (navigator.credentials.get
// is a single-in-flight API), the request queue, the countdown timer, and the
// send-response wiring back through the ConsentSocket.

import {
    $,
    b64urlToBuf,
    bufToB64url,
    fmtCountdown,
    truncateId,
    setStatus,
} from "./app.js";
import { ConsentSocket } from "./ws.js";

const MAX_EVENT_LOG = 20;

// -----------------------------------------------------------------------------

/**
 * A pending prompt awaiting user interaction.
 * @typedef {{
 *   req_id: string,
 *   machine_id: string,
 *   machine_label?: string,
 *   purpose?: string,
 *   relying_party: string,
 *   rp_name?: string,
 *   allowed_origins: string[],
 *   challenge: string,
 *   allow_credentials?: {id:string, type?:string, transports?:string[]}[],
 *   user_verification?: "required"|"preferred"|"discouraged",
 *   issued_at_ms: number,
 *   deadline_ms: number,
 * }} ConsentPrompt
 */

export class ConsentController {
    /**
     * @param {ConsentSocket} sock
     * @param {{modalHost: HTMLElement, statusNode: HTMLElement, logNode: HTMLElement}} ui
     */
    constructor(sock, ui) {
        this.sock = sock;
        this.modalHost = ui.modalHost;
        this.statusNode = ui.statusNode;
        this.logNode = ui.logNode;

        /** @type {ConsentPrompt[]} */
        this.queue = [];
        /** @type {ConsentPrompt | null} */
        this.active = null;
        /** @type {Set<string>} */
        this.seen = new Set();
        this._countdownTimer = 0;
        this._prevFocus = null;

        this._events = [];

        this._bindSocket();
    }

    _bindSocket() {
        this.sock.events.addEventListener("status", (ev) => {
            const state = ev.detail && ev.detail.state;
            switch (state) {
                case "connecting":
                    setStatus(this.statusNode, "info", "Connecting to controld…");
                    break;
                case "reconnecting":
                    setStatus(
                        this.statusNode,
                        "warn",
                        "Consent socket dropped — reconnecting…",
                    );
                    break;
                case "open":
                    setStatus(
                        this.statusNode,
                        "ok",
                        "Listening for consent requests…",
                    );
                    break;
                case "closed":
                    setStatus(this.statusNode, "idle", "Disconnected");
                    break;
            }
        });

        this.sock.events.addEventListener("open", (ev) => {
            this._logEvent("connected", `tab ${ev.detail && ev.detail.tab_id || "?"}`);
        });

        this.sock.events.addEventListener("prompt", (ev) => {
            /** @type {ConsentPrompt} */
            const p = ev.detail;
            if (!p || !p.req_id) return;
            // Idempotency: server may re-dispatch after a reconnect. Ignore dupes.
            if (this.seen.has(p.req_id)) return;
            this.seen.add(p.req_id);
            this._logEvent("prompt", `${p.relying_party} (${truncateId(p.req_id, 8)})`);
            this.queue.push(p);
            this._pump();
        });

        this.sock.events.addEventListener("cancelled", (ev) => {
            const d = ev.detail || {};
            const reqId = d.req_id;
            const reason = d.reason || "unknown";
            this._logEvent("cancelled", `${truncateId(reqId, 8)} — ${reason}`);
            // If the active prompt was cancelled server-side, tear it down without
            // sending a response (the ceremony is over).
            if (this.active && this.active.req_id === reqId) {
                this._closeActive(/*sendResponse=*/ false);
            } else {
                // Otherwise remove from the queue if it's still waiting.
                this.queue = this.queue.filter((p) => p.req_id !== reqId);
            }
        });

        this.sock.events.addEventListener("revoked", () => {
            this._logEvent("revoked", "session revoked — redirecting to login");
            // Small delay so the log line is visible.
            setTimeout(() => {
                window.location.href = "./login.html";
            }, 500);
        });
    }

    _pump() {
        if (this.active || this.queue.length === 0) {
            this._updateQueueBadge();
            return;
        }
        this.active = this.queue.shift();
        this._render(this.active);
        this._updateQueueBadge();
    }

    _updateQueueBadge() {
        const badge = $("#queue-badge", this.modalHost);
        if (!badge) return;
        const n = this.queue.length;
        if (n === 0) {
            badge.hidden = true;
            badge.textContent = "";
        } else {
            badge.hidden = false;
            badge.textContent = `${n} more waiting`;
        }
    }

    _render(prompt) {
        this.modalHost.innerHTML = "";
        this.modalHost.hidden = false;

        const overlay = document.createElement("div");
        overlay.className = "modal-overlay";

        const dialog = document.createElement("div");
        dialog.className = "modal-dialog";
        dialog.setAttribute("role", "dialog");
        dialog.setAttribute("aria-modal", "true");
        dialog.setAttribute("aria-labelledby", "consent-title");

        // Header row: title + countdown pill + queue badge
        const header = document.createElement("div");
        header.className = "modal-header";
        const title = document.createElement("h2");
        title.id = "consent-title";
        title.textContent = "Consent requested";
        header.appendChild(title);
        const countdown = document.createElement("span");
        countdown.className = "countdown-pill";
        countdown.id = "countdown-pill";
        header.appendChild(countdown);
        const badge = document.createElement("span");
        badge.id = "queue-badge";
        badge.className = "queue-badge";
        badge.hidden = true;
        header.appendChild(badge);
        dialog.appendChild(header);

        if (prompt.purpose) {
            const p = document.createElement("p");
            p.className = "purpose";
            p.textContent = prompt.purpose; // textContent — no HTML injection
            dialog.appendChild(p);
        }

        // Definition-list style body
        const dl = document.createElement("dl");
        dl.className = "consent-details";

        const addRow = (label, primary, secondary) => {
            const dt = document.createElement("dt");
            dt.textContent = label;
            dl.appendChild(dt);
            const dd = document.createElement("dd");
            const line1 = document.createElement("div");
            line1.className = "line1";
            line1.textContent = primary;
            dd.appendChild(line1);
            if (secondary) {
                const line2 = document.createElement("code");
                line2.className = "line2";
                line2.textContent = secondary;
                dd.appendChild(line2);
            }
            dl.appendChild(dd);
        };

        addRow(
            "Machine",
            prompt.machine_label || truncateId(prompt.machine_id, 20),
            prompt.machine_id,
        );
        addRow(
            "Relying party",
            prompt.rp_name || prompt.relying_party,
            prompt.relying_party,
        );
        const originList = Array.isArray(prompt.allowed_origins)
            ? prompt.allowed_origins.join(", ")
            : (prompt.allowed_origins || "");
        addRow("Origin", originList || "(none)");

        dialog.appendChild(dl);

        // Inline error slot
        const errNode = document.createElement("div");
        errNode.className = "inline-error";
        errNode.id = "inline-error";
        errNode.hidden = true;
        dialog.appendChild(errNode);

        // Waiting spinner slot
        const waitNode = document.createElement("div");
        waitNode.className = "waiting";
        waitNode.id = "waiting";
        waitNode.hidden = true;
        waitNode.textContent = "Waiting for authenticator…";
        dialog.appendChild(waitNode);

        // Button row
        const actions = document.createElement("div");
        actions.className = "modal-actions";
        const confirm = document.createElement("button");
        confirm.type = "button";
        confirm.className = "btn btn-primary";
        confirm.id = "btn-confirm";
        confirm.textContent = "Confirm";
        const reject = document.createElement("button");
        reject.type = "button";
        reject.className = "btn btn-secondary";
        reject.id = "btn-reject";
        reject.textContent = "Reject";
        actions.appendChild(reject);
        actions.appendChild(confirm);
        dialog.appendChild(actions);

        overlay.appendChild(dialog);
        this.modalHost.appendChild(overlay);

        this._prevFocus = document.activeElement;
        confirm.focus();

        // Wire buttons
        confirm.addEventListener("click", () => this._onConfirm());
        reject.addEventListener("click", () =>
            this._onReject("user_cancelled", "user clicked Reject"),
        );

        // Keyboard: ESC = reject, Enter = confirm (if focus is on the dialog).
        this._keyHandler = (ev) => {
            if (ev.key === "Escape") {
                ev.preventDefault();
                this._onReject("user_cancelled", "ESC");
            } else if (ev.key === "Enter" && !confirm.disabled) {
                ev.preventDefault();
                this._onConfirm();
            } else if (ev.key === "Tab") {
                this._trapFocus(ev, dialog);
            }
        };
        document.addEventListener("keydown", this._keyHandler);

        // Countdown timer
        this._startCountdown(prompt);
        this._updateQueueBadge();
    }

    _trapFocus(ev, dialog) {
        const focusable = dialog.querySelectorAll(
            'button:not([disabled]), [tabindex]:not([tabindex="-1"])',
        );
        if (focusable.length === 0) return;
        const first = focusable[0];
        const last = focusable[focusable.length - 1];
        if (ev.shiftKey && document.activeElement === first) {
            ev.preventDefault();
            last.focus();
        } else if (!ev.shiftKey && document.activeElement === last) {
            ev.preventDefault();
            first.focus();
        }
    }

    _startCountdown(prompt) {
        this._stopCountdown();
        const pill = $("#countdown-pill", this.modalHost);
        const tick = () => {
            if (!this.active || this.active.req_id !== prompt.req_id) return;
            const remaining = prompt.deadline_ms - Date.now();
            if (pill) pill.textContent = fmtCountdown(remaining);
            if (remaining <= 0) {
                this._stopCountdown();
                this._onTimeout();
            }
        };
        tick();
        this._countdownTimer = setInterval(tick, 500);
    }

    _stopCountdown() {
        if (this._countdownTimer) {
            clearInterval(this._countdownTimer);
            this._countdownTimer = 0;
        }
    }

    _remainingMs(prompt) {
        return Math.max(0, prompt.deadline_ms - Date.now());
    }

    async _onConfirm() {
        const active = this.active;
        if (!active) return;
        const confirmBtn = $("#btn-confirm", this.modalHost);
        const rejectBtn = $("#btn-reject", this.modalHost);
        const errNode = $("#inline-error", this.modalHost);
        const waitNode = $("#waiting", this.modalHost);
        if (confirmBtn) confirmBtn.disabled = true;
        if (rejectBtn) rejectBtn.disabled = true;
        if (errNode) {
            errNode.hidden = true;
            errNode.textContent = "";
        }
        if (waitNode) waitNode.hidden = false;

        // Build PublicKeyCredentialRequestOptions from the prompt.
        let assertion;
        try {
            const challenge = b64urlToBuf(active.challenge);
            /** @type {PublicKeyCredentialDescriptor[] | undefined} */
            let allowCredentials;
            if (Array.isArray(active.allow_credentials)) {
                allowCredentials = active.allow_credentials.map((c) => ({
                    id: b64urlToBuf(c.id),
                    type: c.type || "public-key",
                    transports: c.transports,
                }));
            }
            const publicKey = {
                challenge,
                rpId: active.relying_party,
                allowCredentials,
                userVerification: active.user_verification || "preferred",
                timeout: this._remainingMs(active),
            };
            assertion = /** @type {PublicKeyCredential} */ (
                await navigator.credentials.get({ publicKey })
            );
        } catch (e) {
            // Navigator threw. Re-enable the modal and let the user retry or reject.
            if (confirmBtn) confirmBtn.disabled = false;
            if (rejectBtn) rejectBtn.disabled = false;
            if (waitNode) waitNode.hidden = true;
            const name = (e && e.name) || "Error";
            const msg = (e && e.message) || String(e);
            if (errNode) {
                errNode.hidden = false;
                errNode.textContent = `${name}: ${msg}. Try again or reject.`;
            }
            this._logEvent(
                "ceremony_error",
                `${truncateId(active.req_id, 8)} — ${name}: ${msg}`,
            );
            return;
        }

        if (!assertion) {
            // Some browsers return null instead of throwing.
            if (confirmBtn) confirmBtn.disabled = false;
            if (rejectBtn) rejectBtn.disabled = false;
            if (waitNode) waitNode.hidden = true;
            if (errNode) {
                errNode.hidden = false;
                errNode.textContent =
                    "The authenticator returned no assertion. Try again or reject.";
            }
            return;
        }

        // Encode the assertion into the server's ConsentApprove shape.
        const r = /** @type {AuthenticatorAssertionResponse} */ (assertion.response);
        const approve = {
            req_id: active.req_id,
            credential_id: bufToB64url(assertion.rawId),
            signature: bufToB64url(r.signature),
            client_data_json: bufToB64url(r.clientDataJSON),
            authenticator_data: bufToB64url(r.authenticatorData),
        };
        const att = /** @type {any} */ (assertion).authenticatorAttachment;
        if (att) approve.authenticator_attachment = att;
        if (r.userHandle && r.userHandle.byteLength > 0) {
            approve.user_handle = bufToB64url(r.userHandle);
        }

        this.sock.sendApprove(approve);
        this._logEvent("approved", truncateId(active.req_id, 8));
        this._closeActive(/*sendResponse=*/ false);
    }

    _onReject(reason, detail) {
        const active = this.active;
        if (!active) return;
        this.sock.sendReject(active.req_id, reason, detail);
        this._logEvent(
            "rejected",
            `${truncateId(active.req_id, 8)} — ${reason}`,
        );
        this._closeActive(/*sendResponse=*/ false);
    }

    _onTimeout() {
        const active = this.active;
        if (!active) return;
        // Client-side self-report; server also enforces its deadline.
        this.sock.sendReject(active.req_id, "timeout", "client deadline elapsed");
        this._logEvent("timeout", truncateId(active.req_id, 8));
        this._closeActive(/*sendResponse=*/ false);
    }

    _closeActive(sendResponse) {
        this.active = null;
        this._stopCountdown();
        if (this._keyHandler) {
            document.removeEventListener("keydown", this._keyHandler);
            this._keyHandler = null;
        }
        this.modalHost.hidden = true;
        this.modalHost.innerHTML = "";
        if (this._prevFocus && typeof this._prevFocus.focus === "function") {
            try { this._prevFocus.focus(); } catch (_e) { /* ignore */ }
        }
        this._prevFocus = null;
        this._pump();
    }

    // ---- event log ----

    _logEvent(kind, msg) {
        const t = new Date().toLocaleTimeString();
        this._events.unshift({ t, kind, msg });
        if (this._events.length > MAX_EVENT_LOG) {
            this._events.length = MAX_EVENT_LOG;
        }
        if (!this.logNode) return;
        this.logNode.replaceChildren();
        for (const ev of this._events) {
            const row = document.createElement("li");
            row.dataset.kind = ev.kind;
            const time = document.createElement("span");
            time.className = "log-time";
            time.textContent = ev.t;
            const tag = document.createElement("span");
            tag.className = "log-kind";
            tag.textContent = ev.kind;
            const txt = document.createElement("span");
            txt.className = "log-msg";
            txt.textContent = ev.msg;
            row.appendChild(time);
            row.appendChild(tag);
            row.appendChild(txt);
            this.logNode.appendChild(row);
        }
    }
}
