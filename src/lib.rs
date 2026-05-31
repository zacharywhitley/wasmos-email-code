//! pkcs11-store-adapter — Layer-2 OSSL_OP_STORE backend.
//!
//! Maps `pkcs11:` URIs (RFC 7512) to walks over an imported
//! `pkcs11:host` provider, emitting cert DER for X.509 objects and
//! opaque key-references (URI bytes) for private/public keys. The
//! `key-reference` path delegates key materialization back to
//! `keymgmt.load` (already implemented in pkcs11-bridge), so the
//! adapter never needs to extract private key material.
//!
//! URI handling (RFC 7512 subset):
//!   pkcs11:[<path-attrs>]?[<query-attrs>]
//!   path-attrs  = token=NAME | slot-id=N | label=L | object=L | id=HEX | type=cert|public|private
//!   query-attrs = pin-value=... | module-path=... | (ignored: pin-source)
//!
//! What this MVP does NOT do:
//!   - PEM URIs (file:, data:, ...): supported-schemes() only claims "pkcs11".
//!   - Cert chain enumeration: load() returns one object per call
//!     until the find-list is exhausted; SSL handshake typically
//!     needs both leaf cert + key, so the caller invokes load() once
//!     per URI with type=cert and type=private.
//!   - PKCS#11 set-ctx-params "expect" hints: accepted-and-ignored.
//!   - C_FindObjects across multiple slots: uses the first slot with
//!     a token present (or the slot specified by slot-id=N in the URI).

wit_bindgen::generate!({
    path: "wit",
    world: "adapter",
    generate_all,
});

use crate::pkcs11::core::core::{
    Attribute as CkAttribute, AttributeValue as CkAttrVal, ErrorCode as CkError,
    SessionFlags,
};
use crate::pkcs11::token::slot_manager;
use crate::pkcs11::session::session;
use crate::pkcs11::util::util::Credential;

use exports::openssl::store::store as ex_store;
use crate::exports::openssl::store::store::StoreObject;
use crate::openssl::pkey::pkey::{OsslParam, OsslParamDescriptor, PkeyError};

// ---------- CKA / CKO / CKK constants we actually use ----------
const CKA_CLASS:     u32 = 0x0000_0000;
const CKA_KEY_TYPE:  u32 = 0x0000_0100;
const CKA_LABEL:     u32 = 0x0000_0003;
const CKA_ID:        u32 = 0x0000_0102;
const CKA_VALUE:     u32 = 0x0000_0011;

const CKO_CERTIFICATE: u32 = 0x0000_0001;
const CKO_PUBLIC_KEY:  u32 = 0x0000_0002;
const CKO_PRIVATE_KEY: u32 = 0x0000_0003;

const CKK_RSA: u32 = 0x0000_0000;
const CKK_EC:  u32 = 0x0000_0003;

// ---------- URI parsing (RFC 7512 subset) ----------

#[derive(Debug, Default)]
struct Pkcs11Uri {
    raw:        String,
    #[allow(dead_code)]
    token:      Option<String>,
    slot_id:    Option<u32>,
    label:      Option<String>,
    id_hex:     Option<String>,
    /// "cert" | "public" | "private" (others rejected)
    obj_type:   Option<String>,
    pin_value:  Option<String>,
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_pkcs11_uri(uri: &str) -> Result<Pkcs11Uri, String> {
    let body = uri.strip_prefix("pkcs11:")
        .ok_or_else(|| format!("not a pkcs11: URI: {uri}"))?;
    let (path, query) = match body.find('?') {
        Some(i) => (&body[..i], &body[i + 1..]),
        None    => (body, ""),
    };
    let mut out = Pkcs11Uri { raw: uri.to_string(), ..Default::default() };
    for kv in path.split(';').chain(query.split('&')).filter(|s| !s.is_empty()) {
        let (k, v) = match kv.find('=') {
            Some(i) => (&kv[..i], percent_decode(&kv[i + 1..])),
            None    => (kv, String::new()),
        };
        match k {
            "token"     => out.token = Some(v),
            "slot-id"   => out.slot_id = v.parse().ok(),
            "label" | "object" => out.label = Some(v),
            "id"        => out.id_hex = Some(v),
            "type"      => out.obj_type = Some(v),
            "pin-value" => out.pin_value = Some(v),
            _           => { /* ignore unrecognized -- RFC 7512 forward-compat */ }
        }
    }
    Ok(out)
}

/// "00112233" -> bytes if all-hex even-length; otherwise percent-decoded raw.
fn decode_id(s: &str) -> Vec<u8> {
    if s.chars().all(|c| c.is_ascii_hexdigit()) && s.len() % 2 == 0 {
        let mut out = Vec::with_capacity(s.len() / 2);
        for i in (0..s.len()).step_by(2) {
            out.push(u8::from_str_radix(&s[i..i + 2], 16).unwrap_or(0));
        }
        out
    } else {
        percent_decode(s).into_bytes()
    }
}

// ---------- WIT export glue ----------

struct Component;

impl ex_store::Guest for Component {
    type Loader = AdapterLoader;

    fn settable_ctx_params() -> Vec<OsslParamDescriptor> { Vec::new() }
    fn supported_schemes() -> Vec<String> { vec!["pkcs11".into()] }
    fn delete(_uri: String) -> Result<(), PkeyError> {
        Err(PkeyError::NotSupported("store.delete".into()))
    }
}

// ---------- Loader state ----------

/// Materialized object ready to hand back via load(). Pre-walk in the
/// constructor so load() is a trivial pop().
enum LoadedObject {
    Cert(Vec<u8>),
    KeyReference { data_type: String, reference: Vec<u8> },
}

pub struct AdapterLoader {
    state: core::cell::RefCell<LoaderState>,
}

struct LoaderState {
    pending:  Vec<LoadedObject>,
    eof:      bool,
    /// First error captured during open; surfaced on next load().
    open_err: Option<PkeyError>,
}

impl ex_store::GuestLoader for AdapterLoader {
    fn new(uri: String) -> Self {
        // Note: eof is set to FALSE on construction errors so OpenSSL's
        // `while (!eof) { load() }` loop reaches the load() call, which
        // surfaces open_err. If we set eof=true here, the loop short-
        // circuits and the error vanishes silently.
        let state = match parse_pkcs11_uri(&uri) {
            Ok(parsed) => match enumerate_objects(parsed) {
                Ok(pending) => LoaderState { pending, eof: false, open_err: None },
                Err(err)    => LoaderState { pending: vec![], eof: false, open_err: Some(err) },
            },
            Err(msg) => LoaderState {
                pending: vec![], eof: false,
                open_err: Some(PkeyError::InvalidArgument(msg)),
            },
        };
        AdapterLoader { state: core::cell::RefCell::new(state) }
    }

    fn set_ctx_params(&self, _params: Vec<OsslParam>) -> Result<(), PkeyError> {
        // MVP: accept-and-ignore. Future: honor "expect" to skip
        // non-matching objects during enumeration.
        Ok(())
    }

    fn load(&self) -> Result<Option<StoreObject>, PkeyError> {
        let mut s = self.state.borrow_mut();
        if let Some(err) = s.open_err.take() {
            // After surfacing the construction error once, flip eof
            // so OpenSSL's `while (!eof) load()` loop exits.
            s.eof = true;
            return Err(err);
        }
        let next = if s.pending.is_empty() { None } else { Some(s.pending.remove(0)) };
        if s.pending.is_empty() { s.eof = true; }
        Ok(next.map(|obj| match obj {
            LoadedObject::Cert(bytes) => StoreObject::Cert(bytes),
            LoadedObject::KeyReference { data_type, reference } =>
                StoreObject::KeyReference((data_type, reference)),
        }))
    }

    fn eof(&self) -> bool { self.state.borrow().eof }
}

// ---------- Enumeration helpers ----------

fn map_ck_error(e: CkError, ctx: &str) -> PkeyError {
    PkeyError::BackendError(format!("{ctx}: {e:?}"))
}

/// Pick the first slot matching the URI selectors. URI `slot-id=N`
/// takes precedence; otherwise the first slot with token-present.
fn pick_slot(uri: &Pkcs11Uri) -> Result<u32, PkeyError> {
    if let Some(id) = uri.slot_id { return Ok(id); }
    let slots = slot_manager::get_slot_list(true)
        .map_err(|e| map_ck_error(e, "get_slot_list"))?;
    slots.into_iter().next()
        .ok_or_else(|| PkeyError::Internal("no slots with token present".into()))
}

fn enumerate_objects(uri: Pkcs11Uri) -> Result<Vec<LoadedObject>, PkeyError> {
    let slot = pick_slot(&uri)?;

    let flags = SessionFlags::RW_SESSION | SessionFlags::SERIAL_SESSION;
    let session_res = slot_manager::open_session(slot, flags)
        .map_err(|e| map_ck_error(e, "open_session"))?;

    if let Some(pin) = uri.pin_value.as_ref() {
        let cred = Credential::Inline(pin.as_bytes().to_vec());
        // SoftHSM treats login state as per-token, not per-session;
        // if another adapter (pkcs11-bridge in the same composed
        // wasm) logged in first, our fresh session sees
        // CKR_USER_ALREADY_LOGGED_IN (= 256). Tolerate it — the
        // session is still logged in.
        match session_res.login(crate::pkcs11::core::core::UserType::User, cred) {
            Ok(()) => {}
            Err(CkError::Unknown(256)) => {}  // CKR_USER_ALREADY_LOGGED_IN
            Err(CkError::UserAlreadyLoggedIn) => {}
            Err(e) => return Err(map_ck_error(e, "session_login")),
        }
    }

    // Build search template from URI selectors.
    let want_class = match uri.obj_type.as_deref() {
        Some("cert")    => Some(CKO_CERTIFICATE),
        Some("public")  => Some(CKO_PUBLIC_KEY),
        Some("private") => Some(CKO_PRIVATE_KEY),
        _               => None,
    };
    let mut template: Vec<CkAttribute> = Vec::new();
    if let Some(c) = want_class {
        template.push(CkAttribute { tag: CKA_CLASS, value: CkAttrVal::ObjectKind(c) });
    }
    if let Some(label) = uri.label.as_ref() {
        template.push(CkAttribute { tag: CKA_LABEL, value: CkAttrVal::ByteString(label.as_bytes().to_vec()) });
    }
    if let Some(id_hex) = uri.id_hex.as_ref() {
        template.push(CkAttribute { tag: CKA_ID, value: CkAttrVal::ByteString(decode_id(id_hex)) });
    }

    let search = session_res.find_objects_init(&template)
        .map_err(|e| map_ck_error(e, "find_objects_init"))?;
    let handles = search.next(64).map_err(|e| map_ck_error(e, "find_objects_next"))?;
    let _ = search.finish();

    let mut out = Vec::new();
    for h in handles {
        if let Some(obj) = read_object(&session_res, h, &uri)? {
            out.push(obj);
        }
    }
    Ok(out)
}

/// Convert a single object's class + bytes (or key-type) into a
/// LoadedObject. Returns None for unrecognized classes.
fn read_object(
    sess: &session::Session,
    handle: u32,
    uri: &Pkcs11Uri,
) -> Result<Option<LoadedObject>, PkeyError> {
    let obj = sess.bind_object(handle).map_err(|e| map_ck_error(e, "bind_object"))?;

    let attrs = obj.get_attributes(&[CKA_CLASS, CKA_KEY_TYPE])
        .map_err(|e| map_ck_error(e, "get_attributes(class,key-type)"))?;
    let mut class = 0u32;
    let mut key_type = 0u32;
    // CKA_CLASS / CKA_KEY_TYPE arrive as different variants depending on
    // the upstream pkcs11:host implementation. pkcs11-provider returns
    // a raw 4-byte ByteString (CK_ULONG = u32 LE on wasm32); others may
    // use ObjectKind / KeyKind / Uint32 variants. Handle all paths.
    let as_u32 = |v: &CkAttrVal| -> Option<u32> {
        match v {
            CkAttrVal::ObjectKind(c) => Some(*c),
            CkAttrVal::KeyKind(c)    => Some(*c),
            CkAttrVal::Uint32(c)     => Some(*c),
            CkAttrVal::ByteString(b) if b.len() >= 4 =>
                Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            _ => None,
        }
    };
    for a in &attrs {
        match a.tag {
            CKA_CLASS    => if let Some(v) = as_u32(&a.value) { class    = v; },
            CKA_KEY_TYPE => if let Some(v) = as_u32(&a.value) { key_type = v; },
            _ => {}
        }
    }

    match class {
        CKO_CERTIFICATE => {
            let val_attrs = obj.get_attributes(&[CKA_VALUE])
                .map_err(|e| map_ck_error(e, "get_attributes(value)"))?;
            for a in val_attrs {
                if a.tag == CKA_VALUE {
                    if let CkAttrVal::ByteString(b) | CkAttrVal::VendorBytes(b) = a.value {
                        return Ok(Some(LoadedObject::Cert(b)));
                    }
                }
            }
            Ok(None)
        }
        CKO_PUBLIC_KEY | CKO_PRIVATE_KEY => {
            let data_type = match key_type {
                CKK_RSA => "RSA",
                CKK_EC  => "EC",
                _       => "RSA",  // safe default; keymgmt.load reparses the URI
            }.to_string();
            Ok(Some(LoadedObject::KeyReference {
                data_type,
                reference: uri.raw.as_bytes().to_vec(),
            }))
        }
        _ => Ok(None),
    }
}

export!(Component);
