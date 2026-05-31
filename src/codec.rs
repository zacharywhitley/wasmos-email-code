//! Wire codec for tegmentum:pkcs11-tunnel — mirror of
//! wasi-polyfill/src/wasip2/plugins/ws-gateway/pkcs11-codec.ts.
//!
//! Both sides MUST agree on this layout byte-for-byte. Everything is
//! little-endian. `bytes` = u32 length + N bytes. `list<T>` = u32
//! count + count*T. `option<T>` = u8 present (0/1) + T iff present.
//! `string` = bytes holding UTF-8.

#![allow(dead_code)]

use std::convert::TryFrom;

// ---------- fn-id table (keep in lockstep with Pkcs11Fn in TS) ----

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fn {
    // slot-manager
    GetSlotList         = 0x0000,
    GetSlotInfo         = 0x0001,
    GetTokenInfo        = 0x0002,
    InitToken           = 0x0003,
    OpenSession         = 0x0004,

    // session
    SessionLogin        = 0x0100,
    SessionLogout       = 0x0101,
    SessionClose        = 0x0102,
    SessionInitPin      = 0x0103,
    SessionFindInit     = 0x0104,
    SessionFindNext     = 0x0105,
    SessionFindFinal    = 0x0106,
    SessionGenKeyPair   = 0x0107,
    SessionSign         = 0x0108,
    SessionVerify       = 0x0109,
    SessionDecrypt      = 0x010a,
    SessionEncrypt      = 0x010b,

    // session (continued)
    SessionDigest       = 0x010c,   // (handle, Mechanism, bytes data) -> bytes
    SessionSeedRandom   = 0x010d,   // (handle, bytes seed) -> ()
    SessionGenerateRandom = 0x010e, // (handle, u32 len)    -> bytes
    SessionCancelFunc   = 0x010f,   // (handle) -> ()
    SessionSetPin       = 0x0110,   // (handle, bytes old, bytes new) -> ()
    SessionDigestKey    = 0x0111,   // (handle, handle(key)) -> ()
    SessionSignRecover  = 0x0112,   // (handle, Mechanism, handle(key), bytes, u32) -> bytes
    SessionVerifyRecover= 0x0113,   // (handle, Mechanism, handle(key), bytes, u32) -> bytes
    SessionCreateObject = 0x0114,   // (handle, list<Attribute>) -> handle(object)
    SessionGenerateKey  = 0x0116,   // (handle, Mechanism, list<Attribute>) -> handle(object)
    SessionDeriveKey    = 0x0117,   // (handle, handle(base), Mechanism, list<Attribute>) -> handle(object)
    SessionWrapKey      = 0x0118,   // (handle, Mechanism, handle(wrap), handle(key)) -> bytes
    SessionUnwrapKey    = 0x0119,   // (handle, Mechanism, handle(unwrap), bytes, list<Attribute>) -> handle(object)
    SessionCopyObject   = 0x011a,   // (handle, handle(src), list<Attribute>) -> handle(object)
    SessionGetOpState   = 0x011b,   // (handle, u32 max) -> bytes
    SessionSetOpState   = 0x011c,   // (handle, bytes, option<handle(enc)>, option<handle(auth)>) -> ()

    // slot-manager (continued)
    SlotMgrGetMechList  = 0x0005,   // (u64 slot) -> list<u64>
    SlotMgrInitialize   = 0x0006,   // (option<string> config) -> ()
    SlotMgrFinalize     = 0x0007,   // () -> ()
    SlotMgrCloseAllSessions = 0x0008, // (u64 slot) -> ()
    SlotMgrGetInfo          = 0x0009, // () -> ModuleInfo
    SlotMgrGetSlotInfo      = 0x000a, // (u64 slot) -> SlotInfo
    SlotMgrGetTokenInfo     = 0x000b, // (u64 slot) -> TokenInfo
    SlotMgrWaitForSlotEvent = 0x000c, // (u32 wait_flags) -> SlotEvent
    SlotMgrGetMechInfo      = 0x000d, // (u64 slot, u64 mech) -> MechanismInfo
    SessionGetInfo          = 0x011d, // (handle) -> SessionInfo

    // multipart crypto ops
    SessionEncryptInit   = 0x011e,
    SessionEncryptUpdate = 0x011f,
    SessionEncryptFinal  = 0x0120,
    SessionEncryptAbort  = 0x0121,
    SessionDecryptInit   = 0x0122,
    SessionDecryptUpdate = 0x0123,
    SessionDecryptFinal  = 0x0124,
    SessionDecryptAbort  = 0x0125,
    SessionSignInitMP    = 0x0126,
    SessionSignUpdate    = 0x0127,
    SessionSignFinal     = 0x0128,
    SessionSignAbort     = 0x0129,
    SessionVerifyInitMP  = 0x012a,
    SessionVerifyUpdate  = 0x012b,
    SessionVerifyFinal   = 0x012c,
    SessionVerifyAbort   = 0x012d,
    SessionDigestInitMP  = 0x012e,
    SessionDigestUpdate  = 0x012f,
    SessionDigestFinal   = 0x0130,
    SessionDigestAbort   = 0x0131,
    SessionLoginVendor   = 0x0132,

    // object
    ObjectGetAttributes = 0x0200,
    ObjectDestroy       = 0x0201,
    ObjectGetSize       = 0x0202,   // (handle) -> u64
    ObjectSetAttributes = 0x0203,   // (handle, list<Attribute>) -> ()
    ObjectBind          = 0x0204,   // (handle(sess), handle(obj)) -> handle(obj)  refcount++

    // cross-cutting
    HandleDrop          = 0xff00,
}

/// Handle kinds for HandleDrop.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleKind {
    Session = 1,
    Object  = 2,
    Cursor  = 3,
}

/// Status code from the gateway. First byte of every response body.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok            = 0,
    ProtocolError = 1,
    CkError       = 2,
    Internal      = 3,
    AuthDenied    = 4,
}

impl TryFrom<u8> for Status {
    type Error = ();
    fn try_from(v: u8) -> Result<Self, ()> {
        match v {
            0 => Ok(Status::Ok),
            1 => Ok(Status::ProtocolError),
            2 => Ok(Status::CkError),
            3 => Ok(Status::Internal),
            4 => Ok(Status::AuthDenied),
            _ => Err(()),
        }
    }
}

// ---------- AttributeValue tag ----------

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttrTag {
    Boolean       = 1,
    Uint32        = 2,
    Uint64        = 3,
    ByteString    = 4,
    String        = 5,
    KeyKind       = 6,    // u32, alias of Uint32 with typed semantics
    ObjectClass   = 7,    // u32, ditto
    MechanismType = 8,    // u64
    DateString    = 9,    // utf8 (alias of String)
    VendorBytes   = 10,   // bytes (alias of ByteString)
}

// ---------- Writer ----------

pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self { Self { buf: Vec::new() } }
    pub fn with_capacity(n: usize) -> Self { Self { buf: Vec::with_capacity(n) } }
    pub fn into_bytes(self) -> Vec<u8> { self.buf }

    pub fn u8(&mut self, n: u8)         { self.buf.push(n) }
    pub fn u16(&mut self, n: u16)       { self.buf.extend_from_slice(&n.to_le_bytes()) }
    pub fn u32(&mut self, n: u32)       { self.buf.extend_from_slice(&n.to_le_bytes()) }
    pub fn u64(&mut self, n: u64)       { self.buf.extend_from_slice(&n.to_le_bytes()) }
    pub fn bool(&mut self, v: bool)     { self.u8(if v { 1 } else { 0 }) }
    pub fn bytes(&mut self, b: &[u8])   { self.u32(b.len() as u32); self.buf.extend_from_slice(b) }
    pub fn str(&mut self, s: &str)      { self.bytes(s.as_bytes()) }
    pub fn option<T, F: FnOnce(&mut Self, &T)>(&mut self, v: Option<&T>, f: F) {
        match v {
            None => self.u8(0),
            Some(t) => { self.u8(1); f(self, t) }
        }
    }
    pub fn list<T, F: FnMut(&mut Self, &T)>(&mut self, items: &[T], mut f: F) {
        self.u32(items.len() as u32);
        for it in items { f(self, it); }
    }
}

// ---------- Reader ----------

#[derive(Debug)]
pub enum ReadError {
    Eof,
    BadTag(&'static str, u8),
    BadUtf8,
}

pub struct Reader<'a> {
    buf: &'a [u8],
    off: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self { Self { buf, off: 0 } }
    pub fn remaining(&self) -> usize { self.buf.len() - self.off }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ReadError> {
        if self.off + n > self.buf.len() { return Err(ReadError::Eof); }
        let s = &self.buf[self.off..self.off + n];
        self.off += n;
        Ok(s)
    }

    pub fn u8(&mut self)  -> Result<u8,  ReadError> { Ok(self.take(1)?[0]) }
    pub fn u16(&mut self) -> Result<u16, ReadError> {
        let s = self.take(2)?; Ok(u16::from_le_bytes([s[0], s[1]]))
    }
    pub fn u32(&mut self) -> Result<u32, ReadError> {
        let s = self.take(4)?; Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    pub fn u64(&mut self) -> Result<u64, ReadError> {
        let s = self.take(8)?;
        Ok(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
    }
    pub fn bool(&mut self) -> Result<bool, ReadError> { Ok(self.u8()? != 0) }
    pub fn bytes(&mut self) -> Result<Vec<u8>, ReadError> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    pub fn str(&mut self) -> Result<String, ReadError> {
        let b = self.bytes()?;
        String::from_utf8(b).map_err(|_| ReadError::BadUtf8)
    }
    pub fn option<T, F: FnOnce(&mut Self) -> Result<T, ReadError>>(
        &mut self, f: F,
    ) -> Result<Option<T>, ReadError> {
        if self.u8()? == 0 { Ok(None) } else { Ok(Some(f(self)?)) }
    }
    pub fn list<T, F: FnMut(&mut Self) -> Result<T, ReadError>>(
        &mut self, mut f: F,
    ) -> Result<Vec<T>, ReadError> {
        let n = self.u32()? as usize;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n { out.push(f(self)?); }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_primitives() {
        let mut w = Writer::new();
        w.u8(0x42);
        w.u16(0xdead);
        w.u32(0xcafef00d);
        w.u64(0x0123_4567_89ab_cdef);
        w.bool(true);
        w.bool(false);
        w.bytes(&[1, 2, 3, 4, 5]);
        w.str("hello πkcs11");
        w.option(Some(&42u32), |w, v| w.u32(*v));
        w.option::<u32, _>(None, |_, _| unreachable!());
        w.list(&[10u8, 20, 30], |w, v| w.u8(*v));
        let bytes = w.into_bytes();

        let mut r = Reader::new(&bytes);
        assert_eq!(r.u8().unwrap(),   0x42);
        assert_eq!(r.u16().unwrap(),  0xdead);
        assert_eq!(r.u32().unwrap(),  0xcafef00d);
        assert_eq!(r.u64().unwrap(),  0x0123_4567_89ab_cdef);
        assert!( r.bool().unwrap());
        assert!(!r.bool().unwrap());
        assert_eq!(r.bytes().unwrap(), vec![1, 2, 3, 4, 5]);
        assert_eq!(r.str().unwrap(),   "hello πkcs11");
        assert_eq!(r.option(|r| r.u32()).unwrap(), Some(42));
        assert_eq!(r.option(|r| r.u32()).unwrap(), None);
        assert_eq!(r.list(|r| r.u8()).unwrap(), vec![10, 20, 30]);
        assert_eq!(r.remaining(), 0);
    }

    /// Byte-for-byte agreement with the TS Pkcs11Writer (the gateway
    /// side). Pin the exact layout so a drift between codecs surfaces
    /// in CI rather than at runtime.
    #[test]
    fn primitive_layout() {
        let mut w = Writer::new();
        w.u32(0xdeadbeef);
        w.str("hello");
        assert_eq!(w.into_bytes(), vec![
            // u32 little-endian
            0xef, 0xbe, 0xad, 0xde,
            // str: u32 length (5) + utf8 bytes
            5, 0, 0, 0,
            b'h', b'e', b'l', b'l', b'o',
        ]);
    }
}
