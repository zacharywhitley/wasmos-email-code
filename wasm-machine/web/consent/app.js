// Shared bootstrap for WebMachine consent UI.
// Session helpers, authed fetch, base64url <-> ArrayBuffer converters, tiny
// DOM helpers, top-nav rendering. Imported by every page.

const SESSION_KEY = "wm.session";

// -----------------------------------------------------------------------------
// Session
// -----------------------------------------------------------------------------

/**
 * @typedef {Object} Session
 * @property {string} session_token
 * @property {number} expires_at_ms
 * @property {string} principal_id
 */

/** @returns {Session | null} */
export function getSession() {
    try {
        const raw = sessionStorage.getItem(SESSION_KEY);
        if (!raw) return null;
        const parsed = JSON.parse(raw);
        if (typeof parsed !== "object" || parsed === null) return null;
        if (typeof parsed.session_token !== "string") return null;
        if (typeof parsed.expires_at_ms !== "number") return null;
        if (typeof parsed.principal_id !== "string") return null;
        return parsed;
    } catch (_e) {
        return null;
    }
}

/** @param {Session} s */
export function setSession(s) {
    sessionStorage.setItem(SESSION_KEY, JSON.stringify(s));
}

export function clearSession() {
    sessionStorage.removeItem(SESSION_KEY);
}

/** @returns {Session | null} — session if still valid, null (and cleared) if expired */
export function getLiveSession() {
    const s = getSession();
    if (!s) return null;
    if (s.expires_at_ms <= Date.now()) {
        clearSession();
        return null;
    }
    return s;
}

// -----------------------------------------------------------------------------
// Authed fetch
// -----------------------------------------------------------------------------

/**
 * fetch() wrapper that attaches Authorization: Bearer if a live session exists.
 * @param {RequestInfo | URL} input
 * @param {RequestInit} [init]
 * @returns {Promise<Response>}
 */
export function authedFetch(input, init = {}) {
    const s = getLiveSession();
    const headers = new Headers(init.headers || {});
    if (s) headers.set("Authorization", "Bearer " + s.session_token);
    if (!headers.has("Content-Type") && init.body != null) {
        headers.set("Content-Type", "application/json");
    }
    return fetch(input, { ...init, headers });
}

/**
 * POST JSON, returning parsed body plus status. Throws an Error with a message
 * suitable for surfacing to the user on non-2xx.
 * @param {string} url
 * @param {any} body
 */
export async function postJSON(url, body) {
    const resp = await authedFetch(url, {
        method: "POST",
        body: JSON.stringify(body),
    });
    let payload = null;
    const text = await resp.text();
    if (text) {
        try {
            payload = JSON.parse(text);
        } catch (_e) {
            payload = { error: text };
        }
    }
    if (!resp.ok) {
        const msg =
            (payload && (payload.error || payload.message)) ||
            `HTTP ${resp.status} ${resp.statusText}`;
        const err = new Error(msg);
        err.status = resp.status;
        err.payload = payload;
        throw err;
    }
    return payload;
}

// -----------------------------------------------------------------------------
// base64url <-> ArrayBuffer
// -----------------------------------------------------------------------------
// webauthn-rs 0.5 uses URL_SAFE_NO_PAD for its JSON serialization of
// CreationChallengeResponse / RequestChallengeResponse fields and expects the
// same variant on the way back in RegisterPublicKeyCredential /
// PublicKeyCredential. Anything with padding is stripped here so a lenient
// server that padded still round-trips.

/** @param {string} b64url @returns {ArrayBuffer} */
export function b64urlToBuf(b64url) {
    if (typeof b64url !== "string") {
        throw new TypeError("b64urlToBuf: expected string, got " + typeof b64url);
    }
    // Normalize URL-safe to standard base64, then decode.
    let s = b64url.replace(/-/g, "+").replace(/_/g, "/");
    // Add padding if the caller sent NO_PAD (canonical for webauthn-rs).
    const pad = s.length % 4;
    if (pad === 2) s += "==";
    else if (pad === 3) s += "=";
    else if (pad === 1) throw new Error("invalid base64url length");
    const bin = atob(s);
    const buf = new ArrayBuffer(bin.length);
    const view = new Uint8Array(buf);
    for (let i = 0; i < bin.length; i++) view[i] = bin.charCodeAt(i);
    return buf;
}

/** @param {ArrayBuffer | ArrayBufferView} buf @returns {string} base64url without padding */
export function bufToB64url(buf) {
    let bytes;
    if (buf instanceof ArrayBuffer) {
        bytes = new Uint8Array(buf);
    } else if (ArrayBuffer.isView(buf)) {
        bytes = new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
    } else {
        throw new TypeError("bufToB64url: expected ArrayBuffer/View");
    }
    let bin = "";
    // btoa handles a raw binary string; chunk to avoid call-stack blowups.
    const chunk = 0x8000;
    for (let i = 0; i < bytes.length; i += chunk) {
        bin += String.fromCharCode.apply(
            null,
            bytes.subarray(i, i + chunk),
        );
    }
    return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

// -----------------------------------------------------------------------------
// DOM helpers
// -----------------------------------------------------------------------------

/** @param {string} sel @param {ParentNode} [root] */
export function $(sel, root = document) {
    return root.querySelector(sel);
}

/** @param {string} sel @param {ParentNode} [root] */
export function qs(sel, root = document) {
    return Array.from(root.querySelectorAll(sel));
}

/**
 * Set the text content of a status region and pick a color class.
 * @param {Element} node
 * @param {"idle"|"info"|"ok"|"error"|"warn"} kind
 * @param {string} msg
 */
export function setStatus(node, kind, msg) {
    if (!node) return;
    node.textContent = msg || "";
    node.dataset.kind = kind;
}

// -----------------------------------------------------------------------------
// Top-nav
// -----------------------------------------------------------------------------

/**
 * Render a tiny top nav into #nav on every page. Shows principal + logout when
 * signed in; otherwise Register / Login links.
 */
export function renderNav() {
    const host = $("#nav");
    if (!host) return;
    host.replaceChildren();
    const s = getLiveSession();
    const brand = document.createElement("a");
    brand.href = "./index.html";
    brand.className = "brand";
    brand.textContent = "WebMachine Consent";
    host.appendChild(brand);
    const spacer = document.createElement("div");
    spacer.className = "spacer";
    host.appendChild(spacer);
    if (s) {
        const who = document.createElement("span");
        who.className = "who";
        who.textContent = s.principal_id;
        host.appendChild(who);
        const consent = document.createElement("a");
        consent.href = "./consent.html";
        consent.textContent = "Consent";
        host.appendChild(consent);
        const logout = document.createElement("button");
        logout.type = "button";
        logout.className = "linklike";
        logout.textContent = "Log out";
        logout.addEventListener("click", () => {
            clearSession();
            window.location.href = "./index.html";
        });
        host.appendChild(logout);
    } else {
        const reg = document.createElement("a");
        reg.href = "./register.html";
        reg.textContent = "Register";
        host.appendChild(reg);
        const login = document.createElement("a");
        login.href = "./login.html";
        login.textContent = "Log in";
        host.appendChild(login);
    }
}

// -----------------------------------------------------------------------------
// Misc
// -----------------------------------------------------------------------------

/** @param {number} ms @returns {string} mm:ss */
export function fmtCountdown(ms) {
    if (ms < 0) ms = 0;
    const total = Math.ceil(ms / 1000);
    const m = Math.floor(total / 60).toString().padStart(1, "0");
    const s = (total % 60).toString().padStart(2, "0");
    return `${m}:${s}`;
}

/** @param {string} full @param {number} keep */
export function truncateId(full, keep = 12) {
    if (typeof full !== "string" || full.length <= keep + 3) return full;
    return full.slice(0, keep) + "…";
}
