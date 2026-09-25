//! pkcs11-gateway-adapter — Layer-4 of the openssl-provider-wit stack
//! for browser deployments. Tunnels the pkcs11:host surface across a
//! ws-gateway via the tegmentum:pkcs11-tunnel WIT.
//!
//! Phase 4b status (in_progress): the `adapter` world is wired but
//! only `slot-manager.get-slot-list` is actually implemented across
//! the codec; every other method returns `error-code::function-not-
//! supported`. The full set the bridge needs (see codec::Fn) will
//! follow the same pattern: encode args via codec::Writer -> call
//! tunnel::send_request -> decode response via codec::Reader.
//!
//! Resource handles (Session / Object / Search): server-side u32
//! row-ids carried opaquely in our WIT resources. Drops translate
//! to Fn::HandleDrop calls on the tunnel.

mod codec;

wit_bindgen::generate!({
    path: "wit",
    world: "adapter",
    generate_all,
});

use crate::tegmentum::pkcs11_tunnel::tunnel;
use crate::codec::{Fn as RpcFn, Status as RpcStatus, Writer as RpcWriter, Reader as RpcReader, HandleKind};

use exports::pkcs11::object::object as ex_object;
use exports::pkcs11::session::session as ex_session;
use exports::pkcs11::token::slot_manager as ex_slot;

use pkcs11::core::core::{
    AttributeTemplate, ErrorCode, Mechanism as CkMechanism, MechanismFlags,
    MechanismInfo, MechanismType, ModuleInfo, ObjectHandle, OutputBuffer,
    SessionFlags, SessionState, SlotFlags, SlotId, SlotInfo, TokenFlags,
    TokenInfo, UserType, VendorUserType, Version,
};
use pkcs11::util::util::Credential;
// Resource types live under exports:: (we export the interfaces).
use crate::exports::pkcs11::object::object::{Object as ObjectRes, Search as SearchRes};
use crate::exports::pkcs11::session::session::Session as SessionRes;

struct Component;

// ---------------------------------------------------------------------------
// Helpers — RPC plumbing shared across method impls.
// ---------------------------------------------------------------------------

/// Send an RPC and inspect the status byte. Returns the response body
/// bytes on Status::Ok, or a mapped error-code otherwise. Callers
/// decode the body with codec::Reader.
fn rpc(fn_id: RpcFn, args: Vec<u8>) -> Result<Vec<u8>, ErrorCode> {
    let resp = tunnel::send_request(fn_id as u16, &args).map_err(map_tunnel_err)?;
    match RpcStatus::try_from(resp.status) {
        Ok(RpcStatus::Ok) => Ok(resp.body),
        Ok(RpcStatus::CkError) => {
            // body = u32 LE CKR + utf8 message; we'd ideally map CKR
            // back to ErrorCode, but the full table isn't built yet.
            // Surface as device-error for now.
            Err(ErrorCode::DeviceError)
        }
        Ok(RpcStatus::ProtocolError | RpcStatus::Internal) => Err(ErrorCode::FunctionFailed),
        Ok(RpcStatus::AuthDenied)                          => Err(ErrorCode::UserNotLoggedIn),
        Err(_) => Err(ErrorCode::GeneralError),
    }
}

fn map_tunnel_err(e: tunnel::TunnelError) -> ErrorCode {
    use tunnel::TunnelError as E;
    match e {
        E::NotConnected | E::FeatureUnavailable => ErrorCode::DeviceRemoved,
        E::TimedOut                              => ErrorCode::FunctionCanceled,
        E::Internal(_)                           => ErrorCode::FunctionFailed,
    }
}

// ---------------------------------------------------------------------------
// slot-manager (12 methods; only get-slot-list is wired)
// ---------------------------------------------------------------------------

impl ex_slot::Guest for Component {
    fn get_info() -> Result<ModuleInfo, ErrorCode> {
        let body = rpc(RpcFn::SlotMgrGetInfo, Vec::new())?;
        let mut r = RpcReader::new(&body);
        decode_module_info(&mut r)
    }
    /// Args: option<string> config
    fn initialize(config: Option<String>) -> Result<(), ErrorCode> {
        let mut w = RpcWriter::new();
        w.option(config.as_ref(), |w, s| w.str(s));
        let _ = rpc(RpcFn::SlotMgrInitialize, w.into_bytes())?;
        Ok(())
    }
    fn finalize() -> Result<(), ErrorCode> {
        let _ = rpc(RpcFn::SlotMgrFinalize, Vec::new())?;
        Ok(())
    }
    /// Args: u32 slot, option<string> so_pin, string label
    fn init_token(slot: SlotId, so_pin: Option<String>, label: String)
        -> Result<(), ErrorCode>
    {
        let mut w = RpcWriter::new();
        w.u32(slot);
        w.option(so_pin.as_ref(), |w, s| w.str(s));
        w.str(&label);
        let _body = rpc(RpcFn::InitToken, w.into_bytes())?;
        Ok(())
    }

    /// Args:  u8 token_present
    /// Reply: list<u64> slot ids
    /// Args:  u8 token_present
    /// Reply: list<u64> slot ids (we narrow to u32 — slot-id is
    /// u32 in our WIT but the wire codec is u64 to match the WIT
    /// from pkcs11-wasm-host's session interface). Server-side
    /// dispatch decides which width it emits per fn.
    fn get_slot_list(token_present: bool) -> Result<Vec<SlotId>, ErrorCode> {
        let mut w = RpcWriter::new();
        w.bool(token_present);
        let body = rpc(RpcFn::GetSlotList, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let raw = r.list(|r| r.u64()).map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(raw.into_iter().map(|x| x as u32).collect())
    }

    fn get_slot_info(slot: SlotId) -> Result<SlotInfo, ErrorCode> {
        let mut w = RpcWriter::new(); w.u32(slot);
        let body = rpc(RpcFn::SlotMgrGetSlotInfo, w.into_bytes())?;
        decode_slot_info(&mut RpcReader::new(&body))
    }
    fn get_token_info(slot: SlotId) -> Result<TokenInfo, ErrorCode> {
        let mut w = RpcWriter::new(); w.u32(slot);
        let body = rpc(RpcFn::SlotMgrGetTokenInfo, w.into_bytes())?;
        decode_token_info(&mut RpcReader::new(&body))
    }
    fn wait_for_slot_event(wait_flags: ex_slot::WaitFlags)
        -> Result<ex_slot::SlotEvent, ErrorCode>
    {
        let mut w = RpcWriter::new();
        w.u32(wait_flags.bits().into());
        let body = rpc(RpcFn::SlotMgrWaitForSlotEvent, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let slot          = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
        let token_present = r.bool().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(ex_slot::SlotEvent { slot, token_present })
    }
    fn close_all_sessions(slot: SlotId) -> Result<(), ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(slot);
        let _ = rpc(RpcFn::SlotMgrCloseAllSessions, w.into_bytes())?;
        Ok(())
    }
    fn get_mechanism_list(slot: SlotId)
        -> Result<Vec<MechanismType>, ErrorCode>
    {
        let mut w = RpcWriter::new();
        w.u32(slot);
        let body = rpc(RpcFn::SlotMgrGetMechList, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        r.list(|r| r.u64()).map_err(|_| ErrorCode::FunctionFailed)
    }
    fn get_mechanism_info(slot: SlotId, mech: MechanismType)
        -> Result<MechanismInfo, ErrorCode>
    {
        let mut w = RpcWriter::new();
        w.u32(slot);
        w.u64(mech);
        let body = rpc(RpcFn::SlotMgrGetMechInfo, w.into_bytes())?;
        decode_mechanism_info(&mut RpcReader::new(&body))
    }

    /// Args:  u32 slot, u32 flags (bit layout per WIT flags decl)
    /// Reply: u32 server-side session row-id
    fn open_session(slot: SlotId, flags: SessionFlags)
        -> Result<SessionRes, ErrorCode>
    {
        let mut w = RpcWriter::new();
        w.u32(slot);
        w.u32(flags.bits().into());  // bitflags -> u32
        let body = rpc(RpcFn::OpenSession, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let handle = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(SessionRes::new(AdapterSession { handle }))
    }
}

// ---------------------------------------------------------------------------
// session — resource with ~30 methods. All stubbed for now; the
// real impls each encode args + call rpc(Fn::Session*, ...) and
// (where applicable) wrap returned u32 row-ids in Object/Search.
// ---------------------------------------------------------------------------

pub struct AdapterSession {
    /// Server-side handle (Fn::HandleDrop on drop).
    handle: u32,
}

impl Drop for AdapterSession {
    fn drop(&mut self) {
        let mut w = RpcWriter::new();
        w.u8(HandleKind::Session as u8);
        w.u32(self.handle);
        let _ = tunnel::send_request(RpcFn::HandleDrop as u16, &w.into_bytes());
    }
}

impl ex_session::Guest for Component {
    type Session = AdapterSession;
}

/// Encode a Credential as `bytes` -- we only carry inline PINs across
/// the wire. Provider variant requires host-side PIN UI that doesn't
/// translate to a remote gateway; reject.
fn encode_credential(c: &Credential, w: &mut RpcWriter) -> Result<(), ErrorCode> {
    match c {
        Credential::Inline(b)   => { w.bytes(b); Ok(()) }
        Credential::Provider(_) => Err(ErrorCode::FunctionNotSupported),
    }
}

/// Encode one Attribute (cka u32, tag u8, value per tag). Mirror of
/// writeAttribute in pkcs11-codec.ts.
fn encode_attribute(a: &pkcs11::core::core::Attribute, w: &mut RpcWriter) {
    use crate::codec::AttrTag as T;
    use pkcs11::core::core::AttributeValue as V;
    w.u32(a.tag);
    match &a.value {
        V::Boolean(b)        => { w.u8(T::Boolean as u8);       w.bool(*b); }
        V::Uint32(n)         => { w.u8(T::Uint32 as u8);        w.u32(*n); }
        V::Uint64(n)         => { w.u8(T::Uint64 as u8);        w.u64(*n); }
        V::ByteString(b)     => { w.u8(T::ByteString as u8);    w.bytes(b); }
        V::DateString(s)     => { w.u8(T::DateString as u8);    w.str(s); }
        V::MechanismType(m)  => { w.u8(T::MechanismType as u8); w.u64(*m); }
        V::KeyKind(k)        => { w.u8(T::KeyKind as u8);       w.u32(*k); }
        V::ObjectKind(k)     => { w.u8(T::ObjectClass as u8);   w.u32(*k); }
        V::VendorBytes(b)    => { w.u8(T::VendorBytes as u8);   w.bytes(b); }
    }
}

fn encode_attribute_template(tmpl: &[pkcs11::core::core::Attribute], w: &mut RpcWriter) {
    w.u32(tmpl.len() as u32);
    for a in tmpl { encode_attribute(a, w); }
}

/// Decode an Attribute from the wire (used by object.get-attributes
/// reply path). Returns the WIT variant.
fn decode_attribute(r: &mut RpcReader) -> Result<pkcs11::core::core::Attribute, ErrorCode> {
    use crate::codec::AttrTag as T;
    use pkcs11::core::core::AttributeValue as V;
    let cka = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
    let tag = r.u8().map_err(|_| ErrorCode::FunctionFailed)?;
    let value = match tag {
        x if x == T::Boolean as u8       => V::Boolean(r.bool().map_err(|_| ErrorCode::FunctionFailed)?),
        x if x == T::Uint32 as u8        => V::Uint32(r.u32().map_err(|_| ErrorCode::FunctionFailed)?),
        x if x == T::Uint64 as u8        => V::Uint64(r.u64().map_err(|_| ErrorCode::FunctionFailed)?),
        x if x == T::ByteString as u8    => V::ByteString(r.bytes().map_err(|_| ErrorCode::FunctionFailed)?),
        x if x == T::String as u8 || x == T::DateString as u8 =>
            V::DateString(r.str().map_err(|_| ErrorCode::FunctionFailed)?),
        x if x == T::MechanismType as u8 => V::MechanismType(r.u64().map_err(|_| ErrorCode::FunctionFailed)?),
        x if x == T::KeyKind as u8       => V::KeyKind(r.u32().map_err(|_| ErrorCode::FunctionFailed)?),
        x if x == T::ObjectClass as u8   => V::ObjectKind(r.u32().map_err(|_| ErrorCode::FunctionFailed)?),
        x if x == T::VendorBytes as u8   => V::VendorBytes(r.bytes().map_err(|_| ErrorCode::FunctionFailed)?),
        _ => return Err(ErrorCode::AttributeTypeInvalid),
    };
    Ok(pkcs11::core::core::Attribute { tag: cka, value })
}

/// Mechanism = (u64 kind, option<bytes> parameter)
fn encode_mechanism(m: &CkMechanism, w: &mut RpcWriter) {
    w.u64(m.kind);
    w.option(m.parameter.as_ref(), |w, p| w.bytes(p));
}

// ---------- info-struct decoders (read from gateway reply body) ----------
// Wire layouts pin a per-field encoding so the gateway can emit them
// without a serde dep; see makeInfoStructEncoders() in
// web/ws-gateway-pkcs11.mjs for the matching writers.

fn decode_version(r: &mut RpcReader) -> Result<Version, ErrorCode> {
    let major = r.u8().map_err(|_| ErrorCode::FunctionFailed)?;
    let minor = r.u8().map_err(|_| ErrorCode::FunctionFailed)?;
    Ok(Version { major, minor })
}

fn decode_module_info(r: &mut RpcReader) -> Result<ModuleInfo, ErrorCode> {
    let cryptoki_version    = decode_version(r)?;
    let manufacturer_id     = r.str().map_err(|_| ErrorCode::FunctionFailed)?;
    let module_flags        = r.u64().map_err(|_| ErrorCode::FunctionFailed)?;
    let library_description = r.str().map_err(|_| ErrorCode::FunctionFailed)?;
    let library_version     = decode_version(r)?;
    Ok(ModuleInfo {
        cryptoki_version, manufacturer_id, module_flags,
        library_description, library_version,
    })
}

fn decode_slot_info(r: &mut RpcReader) -> Result<SlotInfo, ErrorCode> {
    let slot_description = r.str().map_err(|_| ErrorCode::FunctionFailed)?;
    let manufacturer_id  = r.str().map_err(|_| ErrorCode::FunctionFailed)?;
    let bits             = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
    let slot_flags       = SlotFlags::from_bits_truncate(bits as u8);
    let hardware_version = decode_version(r)?;
    let firmware_version = decode_version(r)?;
    Ok(SlotInfo {
        slot_description, manufacturer_id, slot_flags,
        hardware_version, firmware_version,
    })
}

fn decode_token_info(r: &mut RpcReader) -> Result<TokenInfo, ErrorCode> {
    let label                = r.str().map_err(|_| ErrorCode::FunctionFailed)?;
    let manufacturer_id      = r.str().map_err(|_| ErrorCode::FunctionFailed)?;
    let model                = r.str().map_err(|_| ErrorCode::FunctionFailed)?;
    let serial_number        = r.str().map_err(|_| ErrorCode::FunctionFailed)?;
    let token_flags          = TokenFlags::from_bits_truncate(
        r.u32().map_err(|_| ErrorCode::FunctionFailed)?
    );
    let max_session_count    = r.u64().map_err(|_| ErrorCode::FunctionFailed)?;
    let session_count        = r.u64().map_err(|_| ErrorCode::FunctionFailed)?;
    let max_rw_session_count = r.u64().map_err(|_| ErrorCode::FunctionFailed)?;
    let rw_session_count     = r.u64().map_err(|_| ErrorCode::FunctionFailed)?;
    let max_pin_len          = r.u64().map_err(|_| ErrorCode::FunctionFailed)?;
    let min_pin_len          = r.u64().map_err(|_| ErrorCode::FunctionFailed)?;
    let total_public_memory  = r.option(|r| r.u64()).map_err(|_| ErrorCode::FunctionFailed)?;
    let free_public_memory   = r.option(|r| r.u64()).map_err(|_| ErrorCode::FunctionFailed)?;
    let total_private_memory = r.option(|r| r.u64()).map_err(|_| ErrorCode::FunctionFailed)?;
    let free_private_memory  = r.option(|r| r.u64()).map_err(|_| ErrorCode::FunctionFailed)?;
    let hardware_version     = decode_version(r)?;
    let firmware_version     = decode_version(r)?;
    let utc_time             = r.option(|r| r.str()).map_err(|_| ErrorCode::FunctionFailed)?;
    Ok(TokenInfo {
        label, manufacturer_id, model, serial_number, token_flags,
        max_session_count, session_count, max_rw_session_count, rw_session_count,
        max_pin_len, min_pin_len,
        total_public_memory, free_public_memory, total_private_memory, free_private_memory,
        hardware_version, firmware_version, utc_time,
    })
}

fn decode_mechanism_info(r: &mut RpcReader) -> Result<MechanismInfo, ErrorCode> {
    let min_key_size    = r.u64().map_err(|_| ErrorCode::FunctionFailed)?;
    let max_key_size    = r.u64().map_err(|_| ErrorCode::FunctionFailed)?;
    let bits            = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
    let mechanism_flags = MechanismFlags::from_bits_truncate(bits as u16);
    Ok(MechanismInfo { min_key_size, max_key_size, mechanism_flags })
}

fn decode_session_state(b: u8) -> Result<SessionState, ErrorCode> {
    Ok(match b {
        0 => SessionState::RoPublicSession,
        1 => SessionState::RoUserFunctions,
        2 => SessionState::RwPublicSession,
        3 => SessionState::RwUserFunctions,
        4 => SessionState::RwSoFunctions,
        _ => return Err(ErrorCode::FunctionFailed),
    })
}

impl ex_session::GuestSession for AdapterSession {
    /// Args: u32 handle
    fn close(&self) -> Result<(), ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        let _body = rpc(RpcFn::SessionClose, w.into_bytes())?;
        Ok(())
    }
    fn get_info(&self) -> Result<ex_session::SessionInfo, ErrorCode> {
        let mut w = RpcWriter::new(); w.u32(self.handle);
        let body = rpc(RpcFn::SessionGetInfo, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let slot         = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
        let state_b      = r.u8().map_err(|_| ErrorCode::FunctionFailed)?;
        let state        = decode_session_state(state_b)?;
        let flag_bits    = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
        let session_flags = SessionFlags::from_bits_truncate(flag_bits as u8);
        let device_error = r.u64().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(ex_session::SessionInfo { slot, state, session_flags, device_error })
    }
    /// Args:  u32 sess, u32 max
    /// Reply: bytes state
    fn get_operation_state(&self, max_size: u32) -> Result<OutputBuffer, ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        w.u32(max_size);
        let body = rpc(RpcFn::SessionGetOpState, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let data = r.bytes().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(OutputBuffer { data, truncated: false })
    }
    /// Args: u32 sess, bytes state, option<u32 enc>, option<u32 auth>
    fn set_operation_state(&self, state: Vec<u8>, enc: Option<ObjectHandle>, auth: Option<ObjectHandle>)
        -> Result<(), ErrorCode>
    {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        w.bytes(&state);
        w.option(enc.as_ref(),  |w, h| w.u32(*h));
        w.option(auth.as_ref(), |w, h| w.u32(*h));
        let _ = rpc(RpcFn::SessionSetOpState, w.into_bytes())?;
        Ok(())
    }
    /// Args: u32 handle, u32 user-type, bytes pin
    fn login(&self, kind: UserType, secret: Credential) -> Result<(), ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        w.u32(match kind {
            UserType::So               => 0,
            UserType::User             => 1,
            UserType::ContextSpecific  => 2,
        });
        encode_credential(&secret, &mut w)?;
        let _body = rpc(RpcFn::SessionLogin, w.into_bytes())?;
        Ok(())
    }
    /// Args: u32 sess, u32 vendor_user_type, bytes pin
    fn login_vendor(&self, kind: VendorUserType, secret: Credential) -> Result<(), ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        w.u32(kind);
        encode_credential(&secret, &mut w)?;
        let _ = rpc(RpcFn::SessionLoginVendor, w.into_bytes())?;
        Ok(())
    }
    fn logout(&self) -> Result<(), ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        let _body = rpc(RpcFn::SessionLogout, w.into_bytes())?;
        Ok(())
    }
    fn init_pin(&self, pin: Credential) -> Result<(), ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_credential(&pin, &mut w)?;
        let _body = rpc(RpcFn::SessionInitPin, w.into_bytes())?;
        Ok(())
    }
    fn set_pin(&self, old: Credential, new: Credential) -> Result<(), ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_credential(&old, &mut w)?;
        encode_credential(&new, &mut w)?;
        let _ = rpc(RpcFn::SessionSetPin, w.into_bytes())?;
        Ok(())
    }
    fn cancel_function(&self) -> Result<(), ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        let _ = rpc(RpcFn::SessionCancelFunc, w.into_bytes())?;
        Ok(())
    }
    /// Args: u32 sess, list<attribute> template
    /// Reply: u32 server-side object row-id
    fn create_object(&self, t: AttributeTemplate) -> Result<ObjectRes, ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_attribute_template(&t, &mut w);
        let body = rpc(RpcFn::SessionCreateObject, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let handle = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(ObjectRes::new(AdapterObject { handle }))
    }
    /// Args:  u32 sess, u32 src_obj, list<attribute> template
    /// Reply: u32 new object row-id
    fn copy_object(&self, src: ex_session::ObjectBorrow<'_>, t: AttributeTemplate)
        -> Result<ObjectRes, ErrorCode>
    {
        let src_obj = src.get::<AdapterObject>();
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        w.u32(src_obj.handle);
        encode_attribute_template(&t, &mut w);
        let body = rpc(RpcFn::SessionCopyObject, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let handle = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(ObjectRes::new(AdapterObject { handle }))
    }
    /// Args:  u32 handle, list<attribute> template
    /// Reply: u32 server-side search row-id
    fn find_objects_init(&self, t: AttributeTemplate) -> Result<SearchRes, ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_attribute_template(&t, &mut w);
        let body = rpc(RpcFn::SessionFindInit, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let handle = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(SearchRes::new(AdapterSearch { handle }))
    }
    /// Args:  u32 sess, u32 obj_row
    /// Reply: u32 bound object row-id (gateway has bumped its refcount)
    fn bind_object(&self, h: ObjectHandle) -> Result<ObjectRes, ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        w.u32(h);
        let body = rpc(RpcFn::ObjectBind, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let handle = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(ObjectRes::new(AdapterObject { handle }))
    }
    /// Args:  u32 sess, mechanism, u32 key_obj, bytes pt, u32 out_max
    /// Reply: bytes ciphertext
    fn encrypt(&self, m: CkMechanism, k: ex_session::ObjectBorrow<'_>, pt: Vec<u8>, max: u32)
        -> Result<OutputBuffer, ErrorCode>
    {
        let key = k.get::<AdapterObject>();
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        w.u32(key.handle);
        w.bytes(&pt);
        w.u32(max);
        let body = rpc(RpcFn::SessionEncrypt, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let data = r.bytes().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(OutputBuffer { data, truncated: false })
    }
    /// Args:  u32 sess, mechanism, u32 key_obj, bytes ct, u32 out_max
    /// Reply: bytes plaintext (we surface as OutputBuffer{data, false})
    fn decrypt(&self, m: CkMechanism, k: ex_session::ObjectBorrow<'_>, ct: Vec<u8>, max: u32)
        -> Result<OutputBuffer, ErrorCode>
    {
        let key = k.get::<AdapterObject>();
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        w.u32(key.handle);
        w.bytes(&ct);
        w.u32(max);
        let body = rpc(RpcFn::SessionDecrypt, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let data = r.bytes().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(OutputBuffer { data, truncated: false })
    }
    /// Args:  u32 sess, mechanism, u32 key_obj, bytes data
    /// Reply: bytes signature
    fn sign(&self, m: CkMechanism, k: ex_session::ObjectBorrow<'_>, msg: Vec<u8>)
        -> Result<Vec<u8>, ErrorCode>
    {
        let key = k.get::<AdapterObject>();
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        w.u32(key.handle);
        w.bytes(&msg);
        let body = rpc(RpcFn::SessionSign, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        r.bytes().map_err(|_| ErrorCode::FunctionFailed)
    }
    /// Args: u32 sess, mechanism, u32 key_obj, bytes data, bytes sig
    fn verify(&self, m: CkMechanism, k: ex_session::ObjectBorrow<'_>, msg: Vec<u8>, sig: Vec<u8>)
        -> Result<(), ErrorCode>
    {
        let key = k.get::<AdapterObject>();
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        w.u32(key.handle);
        w.bytes(&msg);
        w.bytes(&sig);
        let _body = rpc(RpcFn::SessionVerify, w.into_bytes())?;
        Ok(())
    }
    /// Args:  u32 sess, mechanism, u32 key_obj, bytes data, u32 out_max
    /// Reply: bytes recovered-signature
    fn sign_recover(&self, m: CkMechanism, k: ex_session::ObjectBorrow<'_>, data: Vec<u8>, max: u32)
        -> Result<OutputBuffer, ErrorCode>
    {
        let key = k.get::<AdapterObject>();
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        w.u32(key.handle);
        w.bytes(&data);
        w.u32(max);
        let body = rpc(RpcFn::SessionSignRecover, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let data = r.bytes().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(OutputBuffer { data, truncated: false })
    }
    /// Args:  u32 sess, mechanism, u32 key_obj, bytes sig, u32 out_max
    /// Reply: bytes recovered-plaintext
    fn verify_recover(&self, m: CkMechanism, k: ex_session::ObjectBorrow<'_>, sig: Vec<u8>, max: u32)
        -> Result<OutputBuffer, ErrorCode>
    {
        let key = k.get::<AdapterObject>();
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        w.u32(key.handle);
        w.bytes(&sig);
        w.u32(max);
        let body = rpc(RpcFn::SessionVerifyRecover, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let data = r.bytes().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(OutputBuffer { data, truncated: false })
    }
    fn digest(&self, m: CkMechanism, data: Vec<u8>) -> Result<Vec<u8>, ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        w.bytes(&data);
        let body = rpc(RpcFn::SessionDigest, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        r.bytes().map_err(|_| ErrorCode::FunctionFailed)
    }
    /// Multipart inits all share the same wire shape:
    /// (u32 sess, mechanism [, u32 key]) -> ()  via C_*Init server-side.
    /// The returned resource carries just (session_handle, op_tag) —
    /// PKCS#11 itself enforces single-op-per-session (CKR_OPERATION_ACTIVE),
    /// so the gateway needs no per-resource bookkeeping.
    fn encrypt_init(&self, m: CkMechanism, k: ex_session::ObjectBorrow<'_>)
        -> Result<ex_session::Encryptor, ErrorCode>
    {
        let key = k.get::<AdapterObject>();
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        w.u32(key.handle);
        let _ = rpc(RpcFn::SessionEncryptInit, w.into_bytes())?;
        Ok(ex_session::Encryptor::new(AdapterEncryptor { session: self.handle }))
    }
    fn decrypt_init(&self, m: CkMechanism, k: ex_session::ObjectBorrow<'_>)
        -> Result<ex_session::Decryptor, ErrorCode>
    {
        let key = k.get::<AdapterObject>();
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        w.u32(key.handle);
        let _ = rpc(RpcFn::SessionDecryptInit, w.into_bytes())?;
        Ok(ex_session::Decryptor::new(AdapterDecryptor { session: self.handle }))
    }
    fn sign_init(&self, m: CkMechanism, k: ex_session::ObjectBorrow<'_>)
        -> Result<ex_session::Signer, ErrorCode>
    {
        let key = k.get::<AdapterObject>();
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        w.u32(key.handle);
        let _ = rpc(RpcFn::SessionSignInitMP, w.into_bytes())?;
        Ok(ex_session::Signer::new(AdapterSigner { session: self.handle }))
    }
    fn verify_init(&self, m: CkMechanism, k: ex_session::ObjectBorrow<'_>)
        -> Result<ex_session::Verifier, ErrorCode>
    {
        let key = k.get::<AdapterObject>();
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        w.u32(key.handle);
        let _ = rpc(RpcFn::SessionVerifyInitMP, w.into_bytes())?;
        Ok(ex_session::Verifier::new(AdapterVerifier { session: self.handle }))
    }
    fn digest_init(&self, m: CkMechanism) -> Result<ex_session::Digester, ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        let _ = rpc(RpcFn::SessionDigestInitMP, w.into_bytes())?;
        Ok(ex_session::Digester::new(AdapterDigester { session: self.handle }))
    }
    /// Args:  u32 sess, mechanism, list<attribute> template
    /// Reply: u32 new object row-id
    fn generate_key(&self, m: CkMechanism, t: AttributeTemplate) -> Result<ObjectRes, ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        encode_attribute_template(&t, &mut w);
        let body = rpc(RpcFn::SessionGenerateKey, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let handle = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(ObjectRes::new(AdapterObject { handle }))
    }
    /// Args:  u32 sess, mechanism, list<attr> pub_template, list<attr> priv_template
    /// Reply: (u32 pub_handle, u32 priv_handle)
    fn generate_key_pair(&self, m: CkMechanism, pub_t: AttributeTemplate, priv_t: AttributeTemplate)
        -> Result<(ObjectRes, ObjectRes), ErrorCode>
    {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        encode_attribute_template(&pub_t, &mut w);
        encode_attribute_template(&priv_t, &mut w);
        let body = rpc(RpcFn::SessionGenKeyPair, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let ph = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
        let sh = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok((ObjectRes::new(AdapterObject { handle: ph }),
            ObjectRes::new(AdapterObject { handle: sh })))
    }
    /// Args:  u32 sess, u32 base_key, mechanism, list<attribute> template
    /// Reply: u32 derived-key row-id
    fn derive_key(&self, base: ex_session::ObjectBorrow<'_>, m: CkMechanism, t: AttributeTemplate)
        -> Result<ObjectRes, ErrorCode>
    {
        let base_key = base.get::<AdapterObject>();
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        w.u32(base_key.handle);
        encode_mechanism(&m, &mut w);
        encode_attribute_template(&t, &mut w);
        let body = rpc(RpcFn::SessionDeriveKey, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let handle = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(ObjectRes::new(AdapterObject { handle }))
    }
    /// Args: u32 sess, u32 key_obj
    fn digest_key(&self, k: ex_session::ObjectBorrow<'_>) -> Result<(), ErrorCode> {
        let key = k.get::<AdapterObject>();
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        w.u32(key.handle);
        let _ = rpc(RpcFn::SessionDigestKey, w.into_bytes())?;
        Ok(())
    }
    /// Args:  u32 sess, mechanism, u32 wrap_key, u32 key
    /// Reply: bytes wrapped-key blob
    fn wrap_key(&self, m: CkMechanism, wk: ex_session::ObjectBorrow<'_>, k: ex_session::ObjectBorrow<'_>)
        -> Result<Vec<u8>, ErrorCode>
    {
        let wrap_key = wk.get::<AdapterObject>();
        let key      = k.get::<AdapterObject>();
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        w.u32(wrap_key.handle);
        w.u32(key.handle);
        let body = rpc(RpcFn::SessionWrapKey, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        r.bytes().map_err(|_| ErrorCode::FunctionFailed)
    }
    /// Args:  u32 sess, mechanism, u32 unwrap_key, bytes wrapped, list<attribute> template
    /// Reply: u32 unwrapped-key row-id
    fn unwrap_key(&self, m: CkMechanism, wk: ex_session::ObjectBorrow<'_>, wrapped: Vec<u8>, t: AttributeTemplate)
        -> Result<ObjectRes, ErrorCode>
    {
        let unwrap_key = wk.get::<AdapterObject>();
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_mechanism(&m, &mut w);
        w.u32(unwrap_key.handle);
        w.bytes(&wrapped);
        encode_attribute_template(&t, &mut w);
        let body = rpc(RpcFn::SessionUnwrapKey, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let handle = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
        Ok(ObjectRes::new(AdapterObject { handle }))
    }
    fn seed_random(&self, seed: Vec<u8>) -> Result<(), ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        w.bytes(&seed);
        let _ = rpc(RpcFn::SessionSeedRandom, w.into_bytes())?;
        Ok(())
    }
    fn generate_random(&self, len: u32) -> Result<Vec<u8>, ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        w.u32(len);
        let body = rpc(RpcFn::SessionGenerateRandom, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        r.bytes().map_err(|_| ErrorCode::FunctionFailed)
    }
}

// ---------------------------------------------------------------------------
// object — two resources (object, search). All methods stubbed.
// ---------------------------------------------------------------------------

pub struct AdapterObject { handle: u32 }
impl Drop for AdapterObject {
    fn drop(&mut self) {
        let mut w = RpcWriter::new();
        w.u8(HandleKind::Object as u8);
        w.u32(self.handle);
        let _ = tunnel::send_request(RpcFn::HandleDrop as u16, &w.into_bytes());
    }
}

pub struct AdapterSearch { handle: u32 }
impl Drop for AdapterSearch {
    fn drop(&mut self) {
        let mut w = RpcWriter::new();
        w.u8(HandleKind::Cursor as u8);
        w.u32(self.handle);
        let _ = tunnel::send_request(RpcFn::HandleDrop as u16, &w.into_bytes());
    }
}

impl ex_object::Guest for Component {
    type Object = AdapterObject;
    type Search = AdapterSearch;
}

impl ex_object::GuestObject for AdapterObject {
    fn get_handle(&self) -> ObjectHandle { self.handle }
    fn get_size(&self) -> Result<u64, ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        let body = rpc(RpcFn::ObjectGetSize, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        r.u64().map_err(|_| ErrorCode::FunctionFailed)
    }
    /// Args:  u32 obj_handle, list<u32> tags
    /// Reply: list<attribute>
    fn get_attributes(&self, tags: Vec<ex_object::AttributeTag>)
        -> Result<Vec<ex_object::Attribute>, ErrorCode>
    {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        w.list(&tags, |w, t| w.u32(*t));
        let body = rpc(RpcFn::ObjectGetAttributes, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        let count = r.u32().map_err(|_| ErrorCode::FunctionFailed)?;
        let mut out = Vec::with_capacity(count as usize);
        for _ in 0..count { out.push(decode_attribute(&mut r)?); }
        Ok(out)
    }
    fn set_attributes(&self, t: ex_object::AttributeTemplate) -> Result<(), ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        encode_attribute_template(&t, &mut w);
        let _ = rpc(RpcFn::ObjectSetAttributes, w.into_bytes())?;
        Ok(())
    }
    fn destroy(&self) -> Result<(), ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        let _ = rpc(RpcFn::ObjectDestroy, w.into_bytes())?;
        Ok(())
    }
}

impl ex_object::GuestSearch for AdapterSearch {
    /// Args:  u32 cursor, u32 max
    /// Reply: list<u32> object handles (we just pass the server-side
    /// row-ids; bridge calls obj.get_handle() to recover them).
    fn next(&self, max: u32) -> Result<Vec<ObjectHandle>, ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        w.u32(max);
        let body = rpc(RpcFn::SessionFindNext, w.into_bytes())?;
        let mut r = RpcReader::new(&body);
        r.list(|r| r.u32()).map_err(|_| ErrorCode::FunctionFailed)
    }
    /// Args: u32 cursor
    fn finish(&self) -> Result<(), ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.handle);
        let _body = rpc(RpcFn::SessionFindFinal, w.into_bytes())?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Multipart crypto resources (encryptor / decryptor / signer / verifier
// / digester). Per Phase-3 design (option B): the resource carries
// only the session handle + an op-tag. Server-side state lives where
// PKCS#11 already keeps it (on the session). Concurrent ops on the
// same session are forbidden by CKR_OPERATION_ACTIVE, so we don't
// mint per-op row-ids.
//
// Drop: best-effort fire a *Abort RPC. PKCS#11 v2.40 has no
// C_*Abort; the gateway maps each Abort fn-id to "do nothing, return
// Ok". The next *Init on the same session will get CKR_OPERATION_ACTIVE
// if the caller leaked an init without final/abort -- matches PKCS#11
// semantics.
// ---------------------------------------------------------------------------

use crate::exports::pkcs11::crypto::crypto as ex_crypto;
use pkcs11::buffer::buffer::Chunk;

pub struct AdapterEncryptor { session: u32 }
pub struct AdapterDecryptor { session: u32 }
pub struct AdapterSigner    { session: u32 }
pub struct AdapterVerifier  { session: u32 }
pub struct AdapterDigester  { session: u32 }

macro_rules! abort_on_drop {
    ($ty:ty, $fn_id:expr) => {
        impl Drop for $ty {
            fn drop(&mut self) {
                let mut w = RpcWriter::new();
                w.u32(self.session);
                let _ = tunnel::send_request($fn_id as u16, &w.into_bytes());
            }
        }
    };
}
abort_on_drop!(AdapterEncryptor, RpcFn::SessionEncryptAbort);
abort_on_drop!(AdapterDecryptor, RpcFn::SessionDecryptAbort);
abort_on_drop!(AdapterSigner,    RpcFn::SessionSignAbort);
abort_on_drop!(AdapterVerifier,  RpcFn::SessionVerifyAbort);
abort_on_drop!(AdapterDigester,  RpcFn::SessionDigestAbort);

impl ex_crypto::Guest for Component {
    type Encryptor = AdapterEncryptor;
    type Decryptor = AdapterDecryptor;
    type Signer    = AdapterSigner;
    type Verifier  = AdapterVerifier;
    type Digester  = AdapterDigester;
}

/// Common chunk encode + RPC helper used by every multipart `update`
/// and `final_` call. `with_max=Some(n)` adds a trailing `u32` (used
/// by encrypt/decrypt final to advertise the max output buffer size).
fn mp_update_bytes(
    session: u32,
    fn_id: RpcFn,
    part: &Chunk,
) -> Result<Vec<u8>, ErrorCode> {
    let mut w = RpcWriter::new();
    w.u32(session);
    w.bytes(&part.data);
    w.bool(part.final_);
    let body = rpc(fn_id, w.into_bytes())?;
    let mut r = RpcReader::new(&body);
    r.bytes().map_err(|_| ErrorCode::FunctionFailed)
}

fn mp_update_unit(session: u32, fn_id: RpcFn, part: &Chunk) -> Result<(), ErrorCode> {
    let mut w = RpcWriter::new();
    w.u32(session);
    w.bytes(&part.data);
    w.bool(part.final_);
    let _ = rpc(fn_id, w.into_bytes())?;
    Ok(())
}

fn mp_final_bytes(session: u32, fn_id: RpcFn, max_size: Option<u32>) -> Result<Vec<u8>, ErrorCode> {
    let mut w = RpcWriter::new();
    w.u32(session);
    if let Some(n) = max_size { w.u32(n); }
    let body = rpc(fn_id, w.into_bytes())?;
    let mut r = RpcReader::new(&body);
    r.bytes().map_err(|_| ErrorCode::FunctionFailed)
}

fn mp_abort(session: u32, fn_id: RpcFn) -> Result<(), ErrorCode> {
    let mut w = RpcWriter::new();
    w.u32(session);
    let _ = rpc(fn_id, w.into_bytes())?;
    Ok(())
}

impl ex_crypto::GuestEncryptor for AdapterEncryptor {
    fn update(&self, part: Chunk) -> Result<Vec<u8>, ErrorCode> {
        mp_update_bytes(self.session, RpcFn::SessionEncryptUpdate, &part)
    }
    fn final_(&self, max_size: u32) -> Result<Vec<u8>, ErrorCode> {
        mp_final_bytes(self.session, RpcFn::SessionEncryptFinal, Some(max_size))
    }
    fn abort(&self) -> Result<(), ErrorCode> {
        mp_abort(self.session, RpcFn::SessionEncryptAbort)
    }
}

impl ex_crypto::GuestDecryptor for AdapterDecryptor {
    fn update(&self, part: Chunk) -> Result<Vec<u8>, ErrorCode> {
        mp_update_bytes(self.session, RpcFn::SessionDecryptUpdate, &part)
    }
    fn final_(&self, max_size: u32) -> Result<Vec<u8>, ErrorCode> {
        mp_final_bytes(self.session, RpcFn::SessionDecryptFinal, Some(max_size))
    }
    fn abort(&self) -> Result<(), ErrorCode> {
        mp_abort(self.session, RpcFn::SessionDecryptAbort)
    }
}

impl ex_crypto::GuestSigner for AdapterSigner {
    fn update(&self, part: Chunk) -> Result<(), ErrorCode> {
        mp_update_unit(self.session, RpcFn::SessionSignUpdate, &part)
    }
    fn final_(&self) -> Result<Vec<u8>, ErrorCode> {
        mp_final_bytes(self.session, RpcFn::SessionSignFinal, None)
    }
    fn abort(&self) -> Result<(), ErrorCode> {
        mp_abort(self.session, RpcFn::SessionSignAbort)
    }
}

impl ex_crypto::GuestVerifier for AdapterVerifier {
    fn update(&self, part: Chunk) -> Result<(), ErrorCode> {
        mp_update_unit(self.session, RpcFn::SessionVerifyUpdate, &part)
    }
    /// VerifyFinal takes the signature as its argument, not a max_size.
    fn final_(&self, signature: Vec<u8>) -> Result<(), ErrorCode> {
        let mut w = RpcWriter::new();
        w.u32(self.session);
        w.bytes(&signature);
        let _ = rpc(RpcFn::SessionVerifyFinal, w.into_bytes())?;
        Ok(())
    }
    fn abort(&self) -> Result<(), ErrorCode> {
        mp_abort(self.session, RpcFn::SessionVerifyAbort)
    }
}

impl ex_crypto::GuestDigester for AdapterDigester {
    fn update(&self, part: Chunk) -> Result<(), ErrorCode> {
        mp_update_unit(self.session, RpcFn::SessionDigestUpdate, &part)
    }
    fn final_(&self) -> Result<Vec<u8>, ErrorCode> {
        mp_final_bytes(self.session, RpcFn::SessionDigestFinal, None)
    }
    fn abort(&self) -> Result<(), ErrorCode> {
        mp_abort(self.session, RpcFn::SessionDigestAbort)
    }
}

export!(Component);
