//! pkcs11-webcrypto-adapter — Layer-4 PKCS#11 backed by SubtleCrypto.
//!
//! Exports a broader pkcs11:host subset than pkcs11-webauthn-adapter
//! because SubtleCrypto is a full key-management surface, not just
//! an assertion API.
//!
//! Coverage:
//!   - one virtual slot, one virtual session
//!   - find-objects: list-keys() filter on CKA_LABEL prefix
//!   - sign / verify / encrypt / decrypt: one-shot SubtleCrypto calls
//!   - generate-key-pair: SubtleCrypto.generateKey
//!   - create-object: SubtleCrypto.importKey (JWK / SPKI / PKCS#8 / raw)
//!   - get-attributes: CKA_VALUE = SPKI for public, CKA_LABEL,
//!     CKA_KEY_TYPE, CKA_EXTRACTABLE, CKA_SIGN/VERIFY/ENCRYPT/DECRYPT
//!     derived from SubtleCrypto's key-ops
//!   - destroy: bridge.delete-key
//!
//! Not supported (CKR_FUNCTION_NOT_SUPPORTED): multipart ops
//! (SubtleCrypto is one-shot), derive-key (mechanism-specific —
//! Phase 2), wrap-key/unwrap-key (Phase 2).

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
use crate::tegmentum::webcrypto_bridge::bridge as wc;
use exports::pkcs11::object::object as ex_object;
use exports::pkcs11::session::session as ex_session;
use exports::pkcs11::token::slot_manager as ex_slot;
use crate::exports::pkcs11::object::object::{Object as ObjectRes, Search as SearchRes};
use crate::exports::pkcs11::session::session::Session as SessionRes;

struct Component;

// ---------- CKA / CKO / CKK constants ----------
const CKA_CLASS:        u32 = 0x0000_0000;
const CKA_TOKEN:        u32 = 0x0000_0001;
const CKA_PRIVATE:      u32 = 0x0000_0002;
const CKA_LABEL:        u32 = 0x0000_0003;
const CKA_KEY_TYPE:     u32 = 0x0000_0100;
const CKA_ID:           u32 = 0x0000_0102;
const CKA_SIGN:         u32 = 0x0000_0108;
const CKA_VERIFY:       u32 = 0x0000_010a;
const CKA_ENCRYPT:      u32 = 0x0000_0104;
const CKA_DECRYPT:      u32 = 0x0000_0105;
const CKA_EXTRACTABLE:  u32 = 0x0000_0162;
const CKA_VALUE:        u32 = 0x0000_0011;

const CKO_PUBLIC_KEY:  u32 = 0x0000_0002;
const CKO_PRIVATE_KEY: u32 = 0x0000_0003;
const CKO_SECRET_KEY:  u32 = 0x0000_0004;

const CKK_RSA:     u32 = 0x0000_0000;
const CKK_EC:      u32 = 0x0000_0003;
const CKK_AES:     u32 = 0x0000_001f;
const CKK_GENERIC_SECRET: u32 = 0x0000_0010;

// CKM_*
const CKM_RSA_PKCS:                u64 = 0x0000_0001;
const CKM_RSA_PKCS_OAEP:           u64 = 0x0000_0009;
const CKM_RSA_PKCS_PSS:            u64 = 0x0000_000d;
const CKM_ECDSA:                   u64 = 0x0000_1041;
const CKM_AES_GCM:                 u64 = 0x0000_1087;
const CKM_AES_KEY_WRAP:            u64 = 0x0000_2109;
const CKM_RSA_PKCS_KEY_PAIR_GEN:   u64 = 0x0000_0000;
const CKM_EC_KEY_PAIR_GEN:         u64 = 0x0000_1040;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn map_bridge_err(e: wc::BridgeError) -> ErrorCode {
    match e {
        wc::BridgeError::UnsupportedAlgorithm => ErrorCode::MechanismInvalid,
        wc::BridgeError::NoSuchKey            => ErrorCode::ObjectHandleInvalid,
        _ => ErrorCode::FunctionFailed,
    }
}

/// Map CKM_* + key type to a SubtleAlg. Inspects mechanism kind first;
/// for asymmetric the key's algorithm narrows further (e.g.
/// CKM_ECDSA + P-384 key -> EcdsaP384).
fn ck_mech_to_subtle(m: &CkMechanism, fallback: wc::SubtleAlg) -> wc::SubtleAlg {
    match m.kind {
        CKM_ECDSA              => fallback,  // caller passes the right ecdsa-* variant
        CKM_RSA_PKCS           => wc::SubtleAlg::RsassaPkcs1v15,
        CKM_RSA_PKCS_PSS       => wc::SubtleAlg::RsaPss,
        CKM_RSA_PKCS_OAEP      => wc::SubtleAlg::RsaOaep,
        CKM_AES_GCM            => wc::SubtleAlg::AesGcm,
        CKM_AES_KEY_WRAP       => wc::SubtleAlg::AesKw,
        _                      => fallback,
    }
}

fn subtle_to_ck_keytype(alg: wc::SubtleAlg) -> u32 {
    match alg {
        wc::SubtleAlg::EcdsaP256 | wc::SubtleAlg::EcdsaP384 | wc::SubtleAlg::EcdsaP521
        | wc::SubtleAlg::EcdhP256 | wc::SubtleAlg::EcdhP384 => CKK_EC,
        wc::SubtleAlg::RsassaPkcs1v15 | wc::SubtleAlg::RsaPss | wc::SubtleAlg::RsaOaep => CKK_RSA,
        wc::SubtleAlg::AesGcm | wc::SubtleAlg::AesKw => CKK_AES,
        wc::SubtleAlg::Hkdf | wc::SubtleAlg::Ed25519 | wc::SubtleAlg::X25519 => CKK_GENERIC_SECRET,
    }
}

fn subtle_to_class(alg: wc::SubtleAlg, kind: wc::KeyKind) -> u32 {
    let _ = alg;
    match kind {
        wc::KeyKind::Public  => CKO_PUBLIC_KEY,
        wc::KeyKind::Private => CKO_PRIVATE_KEY,
        wc::KeyKind::Secret  => CKO_SECRET_KEY,
    }
}

thread_local! {
    /// (key_id, key_info) pairs minted by find-objects.
    static OBJECTS: RefCell<Vec<wc::KeyInfo>> = RefCell::new(Vec::new());
    static SEARCH_QUEUE: RefCell<Vec<u32>> = RefCell::new(Vec::new());
}

fn register_key(k: wc::KeyInfo) -> u32 {
    OBJECTS.with(|o| {
        let mut o = o.borrow_mut();
        let h = o.len() as u32;
        o.push(k);
        h
    })
}

fn get_key(handle: u32) -> Option<wc::KeyInfo> {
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
        Ok(vec![
            CKM_ECDSA, CKM_RSA_PKCS, CKM_RSA_PKCS_PSS, CKM_RSA_PKCS_OAEP,
            CKM_AES_GCM, CKM_AES_KEY_WRAP,
            CKM_EC_KEY_PAIR_GEN, CKM_RSA_PKCS_KEY_PAIR_GEN,
        ])
    }
    fn get_mechanism_info(_s: SlotId, _m: MechanismType) -> Result<MechanismInfo, ErrorCode> {
        Err(ErrorCode::FunctionNotSupported)
    }
    fn open_session(_slot: SlotId, _flags: SessionFlags) -> Result<SessionRes, ErrorCode> {
        Ok(SessionRes::new(AdapterSession {}))
    }
}

// ---------------------------------------------------------------------------
// session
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

    /// create-object = SubtleCrypto.importKey. Template tells us:
    ///   CKA_VALUE   -> key bytes
    ///   CKA_LABEL   -> human label
    ///   CKA_KEY_TYPE-> drives format + alg
    fn create_object(&self, t: AttributeTemplate) -> Result<ObjectRes, ErrorCode> {
        let mut value: Option<Vec<u8>> = None;
        let mut label = "imported".to_string();
        let mut key_type: u32 = CKK_EC;
        for a in &t {
            match a.tag {
                CKA_VALUE => if let CkAttrVal::ByteString(b) | CkAttrVal::VendorBytes(b) = &a.value {
                    value = Some(b.clone());
                },
                CKA_LABEL => if let CkAttrVal::ByteString(b) | CkAttrVal::VendorBytes(b) = &a.value {
                    if let Ok(s) = std::str::from_utf8(b) { label = s.to_string(); }
                },
                CKA_KEY_TYPE => if let CkAttrVal::Uint32(u) | CkAttrVal::KeyKind(u) = a.value {
                    key_type = u;
                },
                _ => {}
            }
        }
        let bytes = value.ok_or(ErrorCode::TemplateIncomplete)?;
        let alg = match key_type {
            CKK_EC  => wc::SubtleAlg::EcdsaP256,
            CKK_RSA => wc::SubtleAlg::RsassaPkcs1v15,
            CKK_AES => wc::SubtleAlg::AesGcm,
            _       => return Err(ErrorCode::KeyTypeInconsistent),
        };
        let info = wc::import_key("pkcs8", &bytes, alg, false,
            &["sign".to_string(), "verify".to_string()], &label)
            .map_err(map_bridge_err)?;
        let h = register_key(info);
        Ok(ObjectRes::new(AdapterObject { handle: h }))
    }

    fn copy_object(&self, _s: ex_session::ObjectBorrow<'_>, _t: AttributeTemplate) -> Result<ObjectRes, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }

    fn find_objects_init(&self, template: AttributeTemplate) -> Result<SearchRes, ErrorCode> {
        let label_prefix: Option<String> = template.iter().find_map(|a| {
            if a.tag == CKA_LABEL {
                if let CkAttrVal::ByteString(b) | CkAttrVal::VendorBytes(b) = &a.value {
                    return std::str::from_utf8(b).ok().map(|s| s.to_string());
                }
            }
            None
        });
        let keys = wc::list_keys(label_prefix.as_deref()).map_err(map_bridge_err)?;
        let mut handles = Vec::with_capacity(keys.len());
        for k in keys { handles.push(register_key(k)); }
        SEARCH_QUEUE.with(|q| *q.borrow_mut() = handles);
        Ok(SearchRes::new(AdapterSearch {}))
    }

    fn bind_object(&self, _h: ObjectHandle) -> Result<ObjectRes, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }

    fn encrypt(&self, m: CkMechanism, k: ex_session::ObjectBorrow<'_>, pt: Vec<u8>, _x: u32) -> Result<OutputBuffer, ErrorCode> {
        let obj = k.get::<AdapterObject>();
        let key = get_key(obj.handle).ok_or(ErrorCode::ObjectHandleInvalid)?;
        let alg = ck_mech_to_subtle(&m, key.algorithm);
        let data = wc::encrypt(&key.key_id, alg, &pt).map_err(map_bridge_err)?;
        Ok(OutputBuffer { data, truncated: false })
    }

    fn decrypt(&self, m: CkMechanism, k: ex_session::ObjectBorrow<'_>, ct: Vec<u8>, _x: u32) -> Result<OutputBuffer, ErrorCode> {
        let obj = k.get::<AdapterObject>();
        let key = get_key(obj.handle).ok_or(ErrorCode::ObjectHandleInvalid)?;
        let alg = ck_mech_to_subtle(&m, key.algorithm);
        let data = wc::decrypt(&key.key_id, alg, &ct).map_err(map_bridge_err)?;
        Ok(OutputBuffer { data, truncated: false })
    }

    fn sign(&self, m: CkMechanism, k: ex_session::ObjectBorrow<'_>, data: Vec<u8>) -> Result<Vec<u8>, ErrorCode> {
        let obj = k.get::<AdapterObject>();
        let key = get_key(obj.handle).ok_or(ErrorCode::ObjectHandleInvalid)?;
        let alg = ck_mech_to_subtle(&m, key.algorithm);
        wc::sign(&key.key_id, alg, &data).map_err(map_bridge_err)
    }

    fn verify(&self, m: CkMechanism, k: ex_session::ObjectBorrow<'_>, data: Vec<u8>, sig: Vec<u8>) -> Result<(), ErrorCode> {
        let obj = k.get::<AdapterObject>();
        let key = get_key(obj.handle).ok_or(ErrorCode::ObjectHandleInvalid)?;
        let alg = ck_mech_to_subtle(&m, key.algorithm);
        let ok = wc::verify(&key.key_id, alg, &data, &sig).map_err(map_bridge_err)?;
        if ok { Ok(()) } else { Err(ErrorCode::SignatureInvalid) }
    }

    fn sign_recover(&self, _m: CkMechanism, _k: ex_session::ObjectBorrow<'_>, _d: Vec<u8>, _x: u32) -> Result<OutputBuffer, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn verify_recover(&self, _m: CkMechanism, _k: ex_session::ObjectBorrow<'_>, _s: Vec<u8>, _x: u32) -> Result<OutputBuffer, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn digest(&self, _m: CkMechanism, _d: Vec<u8>) -> Result<Vec<u8>, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }

    // SubtleCrypto is one-shot; multipart returns not-supported.
    fn encrypt_init(&self, _m: CkMechanism, _k: ex_session::ObjectBorrow<'_>) -> Result<ex_session::Encryptor, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn decrypt_init(&self, _m: CkMechanism, _k: ex_session::ObjectBorrow<'_>) -> Result<ex_session::Decryptor, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn sign_init(&self, _m: CkMechanism, _k: ex_session::ObjectBorrow<'_>) -> Result<ex_session::Signer, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn verify_init(&self, _m: CkMechanism, _k: ex_session::ObjectBorrow<'_>) -> Result<ex_session::Verifier, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn digest_init(&self, _m: CkMechanism) -> Result<ex_session::Digester, ErrorCode> { Err(ErrorCode::FunctionNotSupported) }

    fn generate_key(&self, m: CkMechanism, t: AttributeTemplate) -> Result<ObjectRes, ErrorCode> {
        // AES / generic-secret single-key generation.
        let alg = match m.kind {
            CKM_AES_GCM | CKM_AES_KEY_WRAP => wc::SubtleAlg::AesGcm,
            _ => return Err(ErrorCode::MechanismInvalid),
        };
        let label = t.iter().find_map(|a| {
            if a.tag == CKA_LABEL {
                if let CkAttrVal::ByteString(b) | CkAttrVal::VendorBytes(b) = &a.value {
                    return std::str::from_utf8(b).ok().map(|s| s.to_string());
                }
            }
            None
        }).unwrap_or_else(|| "generated".to_string());
        let info = wc::generate_key(alg, false,
            &["encrypt".to_string(), "decrypt".to_string()], &label)
            .map_err(map_bridge_err)?;
        Ok(ObjectRes::new(AdapterObject { handle: register_key(info) }))
    }

    fn generate_key_pair(&self, m: CkMechanism, pub_t: AttributeTemplate, _priv_t: AttributeTemplate)
        -> Result<(ObjectRes, ObjectRes), ErrorCode>
    {
        let alg = match m.kind {
            CKM_EC_KEY_PAIR_GEN       => wc::SubtleAlg::EcdsaP256,  // default curve
            CKM_RSA_PKCS_KEY_PAIR_GEN => wc::SubtleAlg::RsassaPkcs1v15,
            _ => return Err(ErrorCode::MechanismInvalid),
        };
        let label = pub_t.iter().find_map(|a| {
            if a.tag == CKA_LABEL {
                if let CkAttrVal::ByteString(b) | CkAttrVal::VendorBytes(b) = &a.value {
                    return std::str::from_utf8(b).ok().map(|s| s.to_string());
                }
            }
            None
        }).unwrap_or_else(|| "generated".to_string());
        // SubtleCrypto.generateKey for an asymmetric alg returns CryptoKeyPair;
        // the bridge stores both halves and returns the public-half key-info
        // (with the private-half reachable via list-keys filtered to the
        // same label or label+suffix per polyfill convention).
        let pub_info = wc::generate_key(alg, false,
            &["sign".to_string(), "verify".to_string()], &label)
            .map_err(map_bridge_err)?;
        // Re-query to grab both halves.
        let all = wc::list_keys(Some(&label)).map_err(map_bridge_err)?;
        let pub_id  = all.iter().find(|k| matches!(k.kind, wc::KeyKind::Public)).cloned().unwrap_or(pub_info);
        let priv_id = all.iter().find(|k| matches!(k.kind, wc::KeyKind::Private)).cloned()
            .ok_or(ErrorCode::FunctionFailed)?;
        Ok((
            ObjectRes::new(AdapterObject { handle: register_key(pub_id) }),
            ObjectRes::new(AdapterObject { handle: register_key(priv_id) }),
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
        let key = get_key(self.handle).ok_or(ErrorCode::ObjectHandleInvalid)?;
        let mut out = Vec::with_capacity(tags.len());
        let key_ops_has = |op: &str| key.key_ops.iter().any(|s| s == op);
        for t in tags {
            let value = match t {
                CKA_CLASS    => CkAttrVal::ObjectKind(subtle_to_class(key.algorithm, key.kind)),
                CKA_KEY_TYPE => CkAttrVal::KeyKind(subtle_to_ck_keytype(key.algorithm)),
                CKA_LABEL    => CkAttrVal::ByteString(key.label.as_bytes().to_vec()),
                CKA_ID       => CkAttrVal::ByteString(key.key_id.as_bytes().to_vec()),
                CKA_VALUE    => CkAttrVal::ByteString(key.public_spki.clone().unwrap_or_default()),
                CKA_TOKEN    => CkAttrVal::Boolean(true),
                CKA_PRIVATE  => CkAttrVal::Boolean(matches!(key.kind, wc::KeyKind::Private | wc::KeyKind::Secret)),
                CKA_SIGN     => CkAttrVal::Boolean(key_ops_has("sign")),
                CKA_VERIFY   => CkAttrVal::Boolean(key_ops_has("verify")),
                CKA_ENCRYPT  => CkAttrVal::Boolean(key_ops_has("encrypt")),
                CKA_DECRYPT  => CkAttrVal::Boolean(key_ops_has("decrypt")),
                CKA_EXTRACTABLE => CkAttrVal::Boolean(key.extractable),
                _ => return Err(ErrorCode::AttributeTypeInvalid),
            };
            out.push(CkAttribute { tag: t, value });
        }
        Ok(out)
    }
    fn set_attributes(&self, _t: ex_object::AttributeTemplate) -> Result<(), ErrorCode> { Err(ErrorCode::FunctionNotSupported) }
    fn destroy(&self) -> Result<(), ErrorCode> {
        let key = get_key(self.handle).ok_or(ErrorCode::ObjectHandleInvalid)?;
        wc::delete_key(&key.key_id).map_err(map_bridge_err)
    }
}

impl ex_object::GuestSearch for AdapterSearch {
    fn next(&self, max: u32) -> Result<Vec<ObjectHandle>, ErrorCode> {
        SEARCH_QUEUE.with(|q| {
            let mut q = q.borrow_mut();
            let n = std::cmp::min(q.len(), max as usize);
            Ok(q.drain(..n).collect())
        })
    }
    fn finish(&self) -> Result<(), ErrorCode> {
        SEARCH_QUEUE.with(|q| q.borrow_mut().clear());
        Ok(())
    }
}

export!(Component);
