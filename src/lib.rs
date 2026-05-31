//! pkcs11-webauthn-adapter — Layer-4 PKCS#11 backed by WebAuthn.
//!
//! Exports a *subset* of pkcs11:host suited to WebAuthn's narrow
//! assertion semantics:
//!
//!   - one virtual slot (id=0), one virtual session
//!   - `find-objects` enumerates the polyfill's registered-credential
//!     roster (one CKO_PRIVATE_KEY entry per credential)
//!   - `sign` calls `bridge.sign` -> `navigator.credentials.get`
//!   - `generate-key-pair` (opt-in) calls `bridge.register` ->
//!     `navigator.credentials.create`
//!   - `get-attributes` surfaces CKA_VALUE = SPKI, CKA_LABEL,
//!     CKA_KEY_TYPE, CKA_CLASS from the credential's metadata
//!
//! Everything else returns CKR_FUNCTION_NOT_SUPPORTED. WebAuthn has
//! no `decrypt` / `derive-key` / `wrap-key` / multipart / PIN ops.
//!
//! Slot/session state: a single virtual session per process — no
//! per-session bookkeeping needed because every bridge call is
//! stateless. The polyfill's registered-credential roster IS the
//! durable state (in IndexedDB on the browser side).

wit_bindgen::generate!({
    path: "wit",
    world: "adapter",
    generate_all,
});

use std::cell::RefCell;

use crate::pkcs11::core::core::{
    Attribute as CkAttribute, AttributeValue as CkAttrVal, AttributeTemplate,
    ErrorCode, Mechanism as CkMechanism, MechanismInfo, MechanismType,
    ModuleInfo, ObjectHandle, OutputBuffer, SessionFlags, SlotId, SlotInfo,
    TokenInfo, UserType, VendorUserType,
};
use crate::pkcs11::util::util::Credential;
use crate::tegmentum::webauthn_bridge::bridge as wa;
use exports::pkcs11::object::object as ex_object;
use exports::pkcs11::session::session as ex_session;
use exports::pkcs11::token::slot_manager as ex_slot;
use crate::exports::pkcs11::object::object::{Object as ObjectRes, Search as SearchRes};
use crate::exports::pkcs11::session::session::Session as SessionRes;

struct Component;

// ---------- CKA / CKO / CKK constants ----------
const CKA_CLASS:     u32 = 0x0000_0000;
const CKA_TOKEN:     u32 = 0x0000_0001;
const CKA_PRIVATE:   u32 = 0x0000_0002;
const CKA_LABEL:     u32 = 0x0000_0003;
const CKA_KEY_TYPE:  u32 = 0x0000_0100;
const CKA_ID:        u32 = 0x0000_0102;
const CKA_SIGN:      u32 = 0x0000_0108;
const CKA_VERIFY:    u32 = 0x0000_010a;
const CKA_EXTRACTABLE: u32 = 0x0000_0162;
const CKA_VALUE:     u32 = 0x0000_0011;

const CKO_PRIVATE_KEY: u32 = 0x0000_0003;

const CKK_RSA: u32 = 0x0000_0000;
const CKK_EC:  u32 = 0x0000_0003;

// CKM_*
const CKM_RSA_PKCS: u64 = 0x0000_0001;
const CKM_ECDSA:    u64 = 0x0000_1041;

// Default rp-id; the polyfill plugin overrides at construction time.
// Adapter-local default lets find-objects work even before the polyfill
// has supplied a host-specific rp-id (e.g., during smoke tests).
const DEFAULT_RP_ID: &str = "localhost";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn map_bridge_err(e: wa::BridgeError, ctx: &str) -> ErrorCode {
    // BackendError preserves diagnostic; ERR_R_INTERNAL_ERROR on the
    // OpenSSL side. The string is observable via the wit-bridge test
    // emit_pkey_error debug path.
    let _ = ctx;
    match e {
        wa::BridgeError::UnsupportedAlgorithm => ErrorCode::MechanismInvalid,
        _ => ErrorCode::FunctionFailed,
    }
}

fn cose_to_ck_mech(alg: wa::CoseAlg) -> MechanismType {
    match alg {
        wa::CoseAlg::Es256 | wa::CoseAlg::Eddsa | wa::CoseAlg::Ps256 => CKM_ECDSA,
        wa::CoseAlg::Rs256 => CKM_RSA_PKCS,
    }
}

fn cose_to_ck_keytype(alg: wa::CoseAlg) -> u32 {
    match alg {
        wa::CoseAlg::Es256 | wa::CoseAlg::Eddsa => CKK_EC,
        wa::CoseAlg::Rs256 | wa::CoseAlg::Ps256 => CKK_RSA,
    }
}

// Thread-local handle table: maps u32 handles minted by find-objects
// back to the bridge-side credential-info. Per-component-instance.
thread_local! {
    static OBJECTS: RefCell<Vec<wa::CredentialInfo>> = RefCell::new(Vec::new());
    static SEARCH_QUEUE: RefCell<Vec<u32>> = RefCell::new(Vec::new());
}

fn register_credential(c: wa::CredentialInfo) -> u32 {
    OBJECTS.with(|o| {
        let mut o = o.borrow_mut();
        let handle = o.len() as u32;
        o.push(c);
        handle
    })
}

fn get_credential(handle: u32) -> Option<wa::CredentialInfo> {
    OBJECTS.with(|o| o.borrow().get(handle as usize).cloned())
}

// ---------------------------------------------------------------------------
// slot-manager
// ---------------------------------------------------------------------------
impl ex_slot::Guest for Component {
    fn get_info() -> Result<ModuleInfo, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn initialize(_c: Option<String>) -> Result<(), ErrorCode> { Ok(()) }
    fn finalize() -> Result<(), ErrorCode> { Ok(()) }
    fn init_token(_s: SlotId, _so: Option<String>, _l: String) -> Result<(), ErrorCode> {
        Err(ErrorCode::FunctionNotSupported)
    }
    fn get_slot_list(_present: bool) -> Result<Vec<SlotId>, ErrorCode> { Ok(vec![0]) }
    fn get_slot_info(_slot: SlotId) -> Result<SlotInfo, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn get_token_info(_slot: SlotId) -> Result<TokenInfo, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn wait_for_slot_event(_w: ex_slot::WaitFlags) -> Result<ex_slot::SlotEvent, ErrorCode> {
        Err(ErrorCode::FunctionNotSupported)
    }
    fn close_all_sessions(_slot: SlotId) -> Result<(), ErrorCode> { Ok(()) }
    fn get_mechanism_list(_slot: SlotId) -> Result<Vec<MechanismType>, ErrorCode> {
        Ok(vec![CKM_ECDSA, CKM_RSA_PKCS])
    }
    fn get_mechanism_info(_s: SlotId, _m: MechanismType) -> Result<MechanismInfo, ErrorCode> {
        Err(ErrorCode::FunctionNotSupported)
    }
    fn open_session(_slot: SlotId, _flags: SessionFlags) -> Result<SessionRes, ErrorCode> {
        Ok(SessionRes::new(AdapterSession {}))
    }
}

// ---------------------------------------------------------------------------
// session — WebAuthn-specific impls
// ---------------------------------------------------------------------------
pub struct AdapterSession {}

impl ex_session::Guest for Component {
    type Session = AdapterSession;
}

impl ex_session::GuestSession for AdapterSession {
    fn close(&self) -> Result<(), ErrorCode> { Ok(()) }
    fn get_info(&self) -> Result<ex_session::SessionInfo, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn get_operation_state(&self, _m: u32) -> Result<OutputBuffer, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn set_operation_state(&self, _s: Vec<u8>, _e: Option<ObjectHandle>, _a: Option<ObjectHandle>) -> Result<(), ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn login(&self, _k: UserType, _s: Credential) -> Result<(), ErrorCode> { Ok(()) }
    fn login_vendor(&self, _k: VendorUserType, _s: Credential) -> Result<(), ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn logout(&self) -> Result<(), ErrorCode> { Ok(()) }
    fn init_pin(&self, _p: Credential) -> Result<(), ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn set_pin(&self, _o: Credential, _n: Credential) -> Result<(), ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn cancel_function(&self) -> Result<(), ErrorCode> { Ok(()) }
    fn create_object(&self, _t: AttributeTemplate) -> Result<ObjectRes, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn copy_object(&self, _s: ex_session::ObjectBorrow<'_>, _t: AttributeTemplate) -> Result<ObjectRes, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }

    /// Query the polyfill's credential roster, stash results as a
    /// pending list; next() drains.
    fn find_objects_init(&self, template: AttributeTemplate) -> Result<SearchRes, ErrorCode> {
        // Use rp-id from CKA_LABEL if present (RFC 7512 `object=` maps
        // to CKA_LABEL); otherwise the polyfill default.
        let rp_id = template.iter().find_map(|a| {
            if a.tag == CKA_LABEL {
                if let CkAttrVal::ByteString(b) | CkAttrVal::VendorBytes(b) = &a.value {
                    return std::str::from_utf8(b).ok().map(|s| s.to_string());
                }
            }
            None
        }).unwrap_or_else(|| DEFAULT_RP_ID.to_string());

        let creds = wa::list_credentials(&rp_id).map_err(|e| map_bridge_err(e, "list_credentials"))?;
        let mut handles = Vec::with_capacity(creds.len());
        for c in creds {
            handles.push(register_credential(c));
        }
        SEARCH_QUEUE.with(|q| *q.borrow_mut() = handles);
        Ok(SearchRes::new(AdapterSearch {}))
    }

    fn bind_object(&self, _h: ObjectHandle) -> Result<ObjectRes, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn encrypt(&self, _m: CkMechanism, _k: ex_session::ObjectBorrow<'_>, _p: Vec<u8>, _x: u32) -> Result<OutputBuffer, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn decrypt(&self, _m: CkMechanism, _k: ex_session::ObjectBorrow<'_>, _c: Vec<u8>, _x: u32) -> Result<OutputBuffer, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }

    /// Trigger WebAuthn assertion. `data` is the challenge.
    fn sign(&self, _m: CkMechanism, k: ex_session::ObjectBorrow<'_>, data: Vec<u8>) -> Result<Vec<u8>, ErrorCode> {
        let obj = k.get::<AdapterObject>();
        let cred = get_credential(obj.handle).ok_or(ErrorCode::ObjectHandleInvalid)?;
        wa::sign(&cred.credential_id, &data).map_err(|e| map_bridge_err(e, "sign"))
    }

    fn verify(&self, _m: CkMechanism, _k: ex_session::ObjectBorrow<'_>, _d: Vec<u8>, _s: Vec<u8>) -> Result<(), ErrorCode> {
        // WebAuthn doesn't expose a verify op; consumers should use the
        // SPKI from get-attributes and verify via a separate path
        // (openssl-wasm signature.verify against the parsed pubkey).
        Err(ErrorCode::FunctionNotSupported)
    }
    fn sign_recover(&self, _m: CkMechanism, _k: ex_session::ObjectBorrow<'_>, _d: Vec<u8>, _x: u32) -> Result<OutputBuffer, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn verify_recover(&self, _m: CkMechanism, _k: ex_session::ObjectBorrow<'_>, _s: Vec<u8>, _x: u32) -> Result<OutputBuffer, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn digest(&self, _m: CkMechanism, _d: Vec<u8>) -> Result<Vec<u8>, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn encrypt_init(&self, _m: CkMechanism, _k: ex_session::ObjectBorrow<'_>) -> Result<ex_session::Encryptor, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn decrypt_init(&self, _m: CkMechanism, _k: ex_session::ObjectBorrow<'_>) -> Result<ex_session::Decryptor, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn sign_init(&self, _m: CkMechanism, _k: ex_session::ObjectBorrow<'_>) -> Result<ex_session::Signer, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn verify_init(&self, _m: CkMechanism, _k: ex_session::ObjectBorrow<'_>) -> Result<ex_session::Verifier, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn digest_init(&self, _m: CkMechanism) -> Result<ex_session::Digester, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn generate_key(&self, _m: CkMechanism, _t: AttributeTemplate) -> Result<ObjectRes, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }

    /// Opt-in WebAuthn registration via PKCS#11. The mechanism's CK
    /// type picks the COSE alg (CKM_ECDSA_KEY_PAIR_GEN -> ES256,
    /// CKM_RSA_PKCS_KEY_PAIR_GEN -> RS256). rp-id + label + user-name
    /// come from CKA_LABEL in the templates (Phase B simplification:
    /// caller supplies rp-id as label).
    fn generate_key_pair(&self, m: CkMechanism, pub_t: AttributeTemplate, _priv_t: AttributeTemplate)
        -> Result<(ObjectRes, ObjectRes), ErrorCode>
    {
        let alg = match m.kind {
            0x0000_1040 => wa::CoseAlg::Es256,  // CKM_ECDSA_KEY_PAIR_GEN
            0x0000_0000 => wa::CoseAlg::Rs256,  // CKM_RSA_PKCS_KEY_PAIR_GEN
            _ => return Err(ErrorCode::MechanismInvalid),
        };
        let label = pub_t.iter().find_map(|a| {
            if a.tag == CKA_LABEL {
                if let CkAttrVal::ByteString(b) | CkAttrVal::VendorBytes(b) = &a.value {
                    return std::str::from_utf8(b).ok().map(|s| s.to_string());
                }
            }
            None
        }).unwrap_or_else(|| "pkcs11-webauthn-key".to_string());
        let rp_id = DEFAULT_RP_ID.to_string();
        let user_name = label.clone();
        let challenge = vec![0u8; 32];  // dummy; the platform refreshes per-op

        let cred = wa::register(&rp_id, &user_name, &label, alg, &challenge)
            .map_err(|e| map_bridge_err(e, "register"))?;
        let priv_handle = register_credential(cred.clone());
        // Return the same handle for both halves; pubkey is reachable
        // via get-attributes(CKA_VALUE) on the same object.
        let pub_handle = priv_handle;
        Ok((
            ObjectRes::new(AdapterObject { handle: pub_handle }),
            ObjectRes::new(AdapterObject { handle: priv_handle }),
        ))
    }

    fn derive_key(&self, _b: ex_session::ObjectBorrow<'_>, _m: CkMechanism, _t: AttributeTemplate) -> Result<ObjectRes, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn digest_key(&self, _k: ex_session::ObjectBorrow<'_>) -> Result<(), ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn wrap_key(&self, _m: CkMechanism, _wk: ex_session::ObjectBorrow<'_>, _k: ex_session::ObjectBorrow<'_>) -> Result<Vec<u8>, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn unwrap_key(&self, _m: CkMechanism, _wk: ex_session::ObjectBorrow<'_>, _w: Vec<u8>, _t: AttributeTemplate) -> Result<ObjectRes, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn seed_random(&self, _s: Vec<u8>) -> Result<(), ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn generate_random(&self, _l: u32) -> Result<Vec<u8>, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
}

// ---------------------------------------------------------------------------
// object
// ---------------------------------------------------------------------------
pub struct AdapterObject { handle: u32 }
pub struct AdapterSearch {}

impl ex_object::Guest for Component {
    type Object = AdapterObject;
    type Search = AdapterSearch;
}

impl ex_object::GuestObject for AdapterObject {
    fn get_handle(&self) -> ObjectHandle { self.handle }
    fn get_size(&self) -> Result<u64, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn get_attributes(&self, tags: Vec<ex_object::AttributeTag>) -> Result<Vec<ex_object::Attribute>, ErrorCode> {
        let cred = get_credential(self.handle).ok_or(ErrorCode::ObjectHandleInvalid)?;
        let mut out = Vec::with_capacity(tags.len());
        for t in tags {
            let value = match t {
                CKA_CLASS    => CkAttrVal::ObjectKind(CKO_PRIVATE_KEY),
                CKA_KEY_TYPE => CkAttrVal::KeyKind(cose_to_ck_keytype(cred.algorithm)),
                CKA_LABEL    => CkAttrVal::ByteString(cred.label.as_bytes().to_vec()),
                CKA_ID       => CkAttrVal::ByteString(cred.credential_id.clone()),
                CKA_VALUE    => CkAttrVal::ByteString(cred.public_key_spki.clone()),
                CKA_TOKEN    => CkAttrVal::Boolean(true),
                CKA_PRIVATE  => CkAttrVal::Boolean(true),
                CKA_SIGN     => CkAttrVal::Boolean(true),
                CKA_VERIFY   => CkAttrVal::Boolean(true),
                CKA_EXTRACTABLE => CkAttrVal::Boolean(false),  // WebAuthn private keys never leave the authenticator
                _ => return Err(ErrorCode::AttributeTypeInvalid),
            };
            out.push(CkAttribute { tag: t, value });
        }
        Ok(out)
    }
    fn set_attributes(&self, _t: ex_object::AttributeTemplate) -> Result<(), ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn destroy(&self) -> Result<(), ErrorCode> {
        // WebAuthn doesn't expose a "delete credential" API. The
        // authenticator UI is the only way to remove one. Surface as
        // not-supported so callers don't expect deletion semantics.
        Err(ErrorCode::FunctionNotSupported)
    }
}

impl ex_object::GuestSearch for AdapterSearch {
    fn next(&self, max: u32) -> Result<Vec<ObjectHandle>, ErrorCode> {
        SEARCH_QUEUE.with(|q| {
            let mut q = q.borrow_mut();
            let n = std::cmp::min(q.len(), max as usize);
            let out: Vec<ObjectHandle> = q.drain(..n).collect();
            Ok(out)
        })
    }
    fn finish(&self) -> Result<(), ErrorCode> {
        SEARCH_QUEUE.with(|q| q.borrow_mut().clear());
        Ok(())
    }
}

export!(Component);
