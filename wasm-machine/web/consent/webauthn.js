// WebAuthn ceremony logic for registration and login.
//
// The controld backend uses webauthn-rs 0.5, which serialises
// CreationChallengeResponse and RequestChallengeResponse in a specific JSON
// shape: base64url-encoded challenge, user.id, and any allow/excludeCredentials
// entries' id fields. The rest of the object is opaque to us and passes
// through untouched. On the way back, we build RegisterPublicKeyCredential /
// PublicKeyCredential with the same base64url encoding of the id/rawId and
// response fields.

import { b64urlToBuf, bufToB64url, postJSON } from "./app.js";

// -----------------------------------------------------------------------------
// PublicKeyCredentialCreationOptions decode / encode
// -----------------------------------------------------------------------------

/**
 * @param {any} ccr — CreationChallengeResponse from the server
 * @returns {PublicKeyCredentialCreationOptions}
 */
function decodeCreationOptions(ccr) {
    if (!ccr || !ccr.publicKey) {
        throw new Error("register/begin: missing publicKey in server response");
    }
    const pk = ccr.publicKey;
    const decoded = { ...pk };
    decoded.challenge = b64urlToBuf(pk.challenge);
    if (!pk.user || typeof pk.user.id !== "string") {
        throw new Error("register/begin: missing user.id");
    }
    decoded.user = { ...pk.user, id: b64urlToBuf(pk.user.id) };
    if (Array.isArray(pk.excludeCredentials)) {
        decoded.excludeCredentials = pk.excludeCredentials.map((c) => ({
            ...c,
            id: b64urlToBuf(c.id),
        }));
    }
    return decoded;
}

/**
 * Encode a PublicKeyCredential from navigator.credentials.create() into the
 * RegisterPublicKeyCredential shape webauthn-rs expects.
 * @param {PublicKeyCredential} cred
 */
function encodeAttestation(cred) {
    const r = /** @type {AuthenticatorAttestationResponse} */ (cred.response);
    const out = {
        id: cred.id,
        rawId: bufToB64url(cred.rawId),
        type: cred.type,
        response: {
            clientDataJSON: bufToB64url(r.clientDataJSON),
            attestationObject: bufToB64url(r.attestationObject),
        },
        // extensions echo — optional; webauthn-rs tolerates missing.
        extensions: cred.getClientExtensionResults
            ? cred.getClientExtensionResults()
            : {},
    };
    // authenticatorAttachment is optional and only present on some browsers.
    const att = /** @type {any} */ (cred).authenticatorAttachment;
    if (att) out.authenticatorAttachment = att;
    // Transports were added in level 3; forward when present.
    if (typeof r.getTransports === "function") {
        try {
            const t = r.getTransports();
            if (Array.isArray(t)) out.response.transports = t;
        } catch (_e) { /* best-effort */ }
    }
    return out;
}

// -----------------------------------------------------------------------------
// PublicKeyCredentialRequestOptions decode / encode
// -----------------------------------------------------------------------------

/**
 * @param {any} rcr — RequestChallengeResponse from the server
 * @returns {PublicKeyCredentialRequestOptions}
 */
function decodeRequestOptions(rcr) {
    if (!rcr || !rcr.publicKey) {
        throw new Error("assert/begin: missing publicKey in server response");
    }
    const pk = rcr.publicKey;
    const decoded = { ...pk };
    decoded.challenge = b64urlToBuf(pk.challenge);
    if (Array.isArray(pk.allowCredentials)) {
        decoded.allowCredentials = pk.allowCredentials.map((c) => ({
            ...c,
            id: b64urlToBuf(c.id),
        }));
    }
    return decoded;
}

/**
 * Encode a PublicKeyCredential from navigator.credentials.get() into the
 * PublicKeyCredential shape webauthn-rs expects for assert/finish.
 * @param {PublicKeyCredential} cred
 */
function encodeAssertion(cred) {
    const r = /** @type {AuthenticatorAssertionResponse} */ (cred.response);
    const out = {
        id: cred.id,
        rawId: bufToB64url(cred.rawId),
        type: cred.type,
        response: {
            clientDataJSON: bufToB64url(r.clientDataJSON),
            authenticatorData: bufToB64url(r.authenticatorData),
            signature: bufToB64url(r.signature),
            // userHandle is nullable per the spec — pass through only when present.
            userHandle:
                r.userHandle && r.userHandle.byteLength > 0
                    ? bufToB64url(r.userHandle)
                    : null,
        },
        extensions: cred.getClientExtensionResults
            ? cred.getClientExtensionResults()
            : {},
    };
    const att = /** @type {any} */ (cred).authenticatorAttachment;
    if (att) out.authenticatorAttachment = att;
    return out;
}

// -----------------------------------------------------------------------------
// Ceremonies
// -----------------------------------------------------------------------------

/**
 * Drive the two-step registration ceremony.
 * @param {string} username
 * @returns {Promise<{status: string, username: string}>}
 */
export async function register(username) {
    if (!username || typeof username !== "string") {
        throw new Error("username is required");
    }
    if (!window.PublicKeyCredential) {
        throw new Error("this browser does not support WebAuthn");
    }
    const begin = await postJSON("/v1/auth/register/begin", { username });
    const regChallengeId = begin.reg_challenge_id;
    if (!regChallengeId) {
        throw new Error("register/begin: missing reg_challenge_id");
    }
    const options = decodeCreationOptions(begin.challenge);
    /** @type {PublicKeyCredential} */
    let cred;
    try {
        cred = /** @type {PublicKeyCredential} */ (
            await navigator.credentials.create({ publicKey: options })
        );
    } catch (e) {
        // Map browser exceptions to a user-visible message.
        throw new Error("authenticator cancelled: " + (e && e.message || e));
    }
    if (!cred) throw new Error("no credential returned by authenticator");
    const credential = encodeAttestation(cred);
    const finish = await postJSON("/v1/auth/register/finish", {
        reg_challenge_id: regChallengeId,
        credential,
    });
    return finish;
}

/**
 * Drive the two-step assertion ceremony.
 * @param {string} username
 * @returns {Promise<{session_token: string, expires_at_ms: number, principal_id: string}>}
 */
export async function login(username) {
    if (!username || typeof username !== "string") {
        throw new Error("username is required");
    }
    if (!window.PublicKeyCredential) {
        throw new Error("this browser does not support WebAuthn");
    }
    const begin = await postJSON("/v1/auth/assert/begin", { username });
    const authChallengeId = begin.auth_challenge_id;
    if (!authChallengeId) {
        throw new Error("assert/begin: missing auth_challenge_id");
    }
    const options = decodeRequestOptions(begin.challenge);
    /** @type {PublicKeyCredential} */
    let cred;
    try {
        cred = /** @type {PublicKeyCredential} */ (
            await navigator.credentials.get({ publicKey: options })
        );
    } catch (e) {
        throw new Error("authenticator cancelled: " + (e && e.message || e));
    }
    if (!cred) throw new Error("no assertion returned by authenticator");
    const credential = encodeAssertion(cred);
    const finish = await postJSON("/v1/auth/assert/finish", {
        auth_challenge_id: authChallengeId,
        credential,
    });
    if (!finish || typeof finish.session_token !== "string") {
        throw new Error("assert/finish: missing session_token");
    }
    return finish;
}
