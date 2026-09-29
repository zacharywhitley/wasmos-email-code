//! Minimal TPM 2.0 command marshalling.
//!
//! This crate builds and parses the exact byte sequences that a TPM 2.0
//! device (or a software TPM like libtpms) expects on its command
//! channel. It intentionally covers only the subset needed to
//! bootstrap a signing key and produce a signature:
//!
//!   * `TPM2_Startup(TPM_SU_CLEAR)`         — one-time boot
//!   * `TPM2_CreatePrimary` (owner + ECC P-256 sign key)
//!   * `TPM2_Sign`          (ECDSA-SHA256)
//!
//! Transport is caller-supplied — hand the command bytes to
//! `vtpm-wasm`'s `VtpmEngine::process`, `/dev/tpm0`, `tabrmd`, or any
//! other transmit surface.
//!
//! References throughout follow the *TCG TPM 2.0 Library
//! Specification, Family 2.0, Level 00 Revision 01.59* (Part 2:
//! Structures, Part 3: Commands).
//!
//! ## Wire discipline
//!
//! * All multi-byte integers are big-endian.
//! * `TPM2B_*` structures are `size:u16` followed by `size` bytes.
//! * The command header is `tag:u16 || size:u32 || commandCode:u32`
//!   (Part 3 §5.2). Response header is the same shape with
//!   `responseCode:u32` in place of `commandCode`.
//! * The password session (`TPM_RS_PW = 0x40000009`) uses empty
//!   nonces and empty HMAC with `continueSession = 0x01`.

use thiserror::Error;

// --- Constants (Part 2 §6, §7, §11) -----------------------------------------

/// `TPM_ST_NO_SESSIONS` — command has no authorization area (§6.9).
pub const TPM_ST_NO_SESSIONS: u16 = 0x8001;
/// `TPM_ST_SESSIONS` — command has an authorization area (§6.9).
pub const TPM_ST_SESSIONS: u16 = 0x8002;
/// `TPM_ST_HASHCHECK` — validation ticket tag (§6.9).
pub const TPM_ST_HASHCHECK: u16 = 0x8024;

/// `TPM_RH_OWNER` — the storage-hierarchy root (§7.4).
pub const TPM_RH_OWNER: u32 = 0x4000_0001;
/// `TPM_RH_NULL` — the null hierarchy (§7.4).
pub const TPM_RH_NULL: u32 = 0x4000_0007;
/// `TPM_RS_PW` — password session (§7.4).
pub const TPM_RS_PW: u32 = 0x4000_0009;

/// `TPM_SU_CLEAR` — Startup initialization type (§6.10).
pub const TPM_SU_CLEAR: u16 = 0x0000;

/// Command codes (Part 2 §6.5.2).
pub const TPM_CC_STARTUP: u32 = 0x0000_0144;
pub const TPM_CC_SELF_TEST: u32 = 0x0000_0143;
pub const TPM_CC_CREATE_PRIMARY: u32 = 0x0000_0131;
pub const TPM_CC_SIGN: u32 = 0x0000_016D;

/// Algorithm identifiers (Part 2 §6.3).
pub const TPM_ALG_ERROR: u16 = 0x0000;
pub const TPM_ALG_RSA: u16 = 0x0001;
pub const TPM_ALG_SHA256: u16 = 0x000B;
pub const TPM_ALG_NULL: u16 = 0x0010;
pub const TPM_ALG_ECDSA: u16 = 0x0018;
pub const TPM_ALG_ECC: u16 = 0x0023;

/// ECC curve identifiers (Part 2 §6.4).
pub const TPM_ECC_NIST_P256: u16 = 0x0003;

/// `TPMA_OBJECT` attribute bits (Part 2 §8.3.1).
pub const TPMA_OBJECT_FIXED_TPM: u32 = 1 << 1;
pub const TPMA_OBJECT_FIXED_PARENT: u32 = 1 << 4;
pub const TPMA_OBJECT_SENSITIVE_DATA_ORIGIN: u32 = 1 << 5;
pub const TPMA_OBJECT_USER_WITH_AUTH: u32 = 1 << 6;
pub const TPMA_OBJECT_NO_DA: u32 = 1 << 10;
pub const TPMA_OBJECT_SIGN: u32 = 1 << 18;

/// A TPM handle (§7.3). Transient object handles usually start at
/// `0x8000_0000`; permanent handles are the `TPM_RH_*` constants above.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TpmHandle(pub u32);

/// A TPM response code (Part 2 §6.6). `0` is success.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TpmRc(pub u32);

impl TpmRc {
    /// `TPM_RC_SUCCESS`.
    pub fn is_success(&self) -> bool {
        self.0 == 0
    }
}

/// Errors produced by marshalling or parsing.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum TpmError {
    /// Response was too short for the expected structure.
    #[error("response truncated: needed {needed} bytes, got {got}")]
    Truncated { needed: usize, got: usize },
    /// Response header carried a non-zero response code.
    #[error("TPM response code: 0x{:08x}", .0.0)]
    Rc(TpmRc),
    /// Response header tag was not what we expected.
    #[error("unexpected response tag: 0x{tag:04x}")]
    UnexpectedTag { tag: u16 },
    /// Response size claimed in the header disagrees with buffer length.
    #[error("response size mismatch: header claimed {header}, buffer is {actual}")]
    SizeMismatch { header: usize, actual: usize },
    /// A TPM2B field was internally inconsistent.
    #[error("malformed TPM2B: {reason}")]
    Malformed { reason: String },
}

// --- Encoding primitives -----------------------------------------------------

fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_be_bytes());
}
fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_be_bytes());
}
fn push_tpm2b(buf: &mut Vec<u8>, data: &[u8]) {
    push_u16(buf, data.len() as u16);
    buf.extend_from_slice(data);
}
fn push_empty_tpm2b(buf: &mut Vec<u8>) {
    push_u16(buf, 0);
}

/// Patch the command header's size field at offset 2..6 to match the
/// final length of the buffer. Used after building the entire command
/// so the caller doesn't have to bookkeep the length up front.
fn patch_size(buf: &mut [u8]) {
    let size = buf.len() as u32;
    buf[2..6].copy_from_slice(&size.to_be_bytes());
}

// --- Decoding primitives -----------------------------------------------------

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}
impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }
    fn need(&self, n: usize) -> Result<(), TpmError> {
        if self.remaining() < n {
            Err(TpmError::Truncated {
                needed: n,
                got: self.remaining(),
            })
        } else {
            Ok(())
        }
    }
    fn read_u8(&mut self) -> Result<u8, TpmError> {
        self.need(1)?;
        let v = self.buf[self.pos];
        self.pos += 1;
        Ok(v)
    }
    fn read_u16(&mut self) -> Result<u16, TpmError> {
        self.need(2)?;
        let v = u16::from_be_bytes([self.buf[self.pos], self.buf[self.pos + 1]]);
        self.pos += 2;
        Ok(v)
    }
    fn read_u32(&mut self) -> Result<u32, TpmError> {
        self.need(4)?;
        let v = u32::from_be_bytes([
            self.buf[self.pos],
            self.buf[self.pos + 1],
            self.buf[self.pos + 2],
            self.buf[self.pos + 3],
        ]);
        self.pos += 4;
        Ok(v)
    }
    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], TpmError> {
        self.need(n)?;
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    /// Read a `TPM2B` (size-prefixed byte string).
    fn read_tpm2b(&mut self) -> Result<&'a [u8], TpmError> {
        let size = self.read_u16()? as usize;
        self.read_bytes(size)
    }
    /// Skip a `TPM2B` without materialising the body.
    fn skip_tpm2b(&mut self) -> Result<(), TpmError> {
        let size = self.read_u16()? as usize;
        self.need(size)?;
        self.pos += size;
        Ok(())
    }
}

/// Parse and validate a response header. Returns the body slice (the
/// bytes after the 10-byte header) on success.
fn parse_response_header<'a>(bytes: &'a [u8]) -> Result<&'a [u8], TpmError> {
    if bytes.len() < 10 {
        return Err(TpmError::Truncated {
            needed: 10,
            got: bytes.len(),
        });
    }
    let tag = u16::from_be_bytes([bytes[0], bytes[1]]);
    if tag != TPM_ST_NO_SESSIONS && tag != TPM_ST_SESSIONS {
        return Err(TpmError::UnexpectedTag { tag });
    }
    let size = u32::from_be_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]) as usize;
    if size != bytes.len() {
        return Err(TpmError::SizeMismatch {
            header: size,
            actual: bytes.len(),
        });
    }
    let rc = TpmRc(u32::from_be_bytes([
        bytes[6], bytes[7], bytes[8], bytes[9],
    ]));
    if !rc.is_success() {
        return Err(TpmError::Rc(rc));
    }
    Ok(&bytes[10..])
}

// --- Command: TPM2_Startup (Part 3 §9.3) ------------------------------------

/// Build the `TPM2_Startup(TPM_SU_CLEAR)` command. 12 bytes total.
pub fn startup_clear() -> Vec<u8> {
    let mut buf = Vec::with_capacity(12);
    push_u16(&mut buf, TPM_ST_NO_SESSIONS);
    push_u32(&mut buf, 0); // size placeholder
    push_u32(&mut buf, TPM_CC_STARTUP);
    push_u16(&mut buf, TPM_SU_CLEAR);
    patch_size(&mut buf);
    buf
}

/// Parse a `TPM2_Startup` response. Success has an empty body.
pub fn parse_startup(bytes: &[u8]) -> Result<(), TpmError> {
    let _body = parse_response_header(bytes)?;
    Ok(())
}

/// Build a `TPM2_SelfTest(fullTest=YES)` command (Part 3 §10.1). Some
/// libtpms configurations require self-test before crypto operations.
pub fn self_test_full() -> Vec<u8> {
    let mut buf = Vec::with_capacity(11);
    push_u16(&mut buf, TPM_ST_NO_SESSIONS);
    push_u32(&mut buf, 0);
    push_u32(&mut buf, TPM_CC_SELF_TEST);
    buf.push(0x01); // fullTest = YES
    patch_size(&mut buf);
    buf
}

/// Parse a `TPM2_SelfTest` response. Success has an empty body.
pub fn parse_self_test(bytes: &[u8]) -> Result<(), TpmError> {
    let _body = parse_response_header(bytes)?;
    Ok(())
}

// --- Command: TPM2_CreatePrimary (Part 3 §24.1) -----------------------------

/// Object attributes for a primary ECC-P256 signing key.
fn primary_sign_attributes() -> u32 {
    TPMA_OBJECT_USER_WITH_AUTH
        | TPMA_OBJECT_SENSITIVE_DATA_ORIGIN
        | TPMA_OBJECT_SIGN
        | TPMA_OBJECT_FIXED_TPM
        | TPMA_OBJECT_FIXED_PARENT
        | TPMA_OBJECT_NO_DA
}

/// Build a `TPM2_CreatePrimary` command for an ECC P-256 signing key
/// in the storage (owner) hierarchy with empty auth. Scheme is
/// ECDSA-SHA256.
pub fn create_primary_ecdsa_p256_owner() -> Vec<u8> {
    let mut buf = Vec::with_capacity(96);

    // Header: tag, size (placeholder), commandCode.
    push_u16(&mut buf, TPM_ST_SESSIONS);
    push_u32(&mut buf, 0);
    push_u32(&mut buf, TPM_CC_CREATE_PRIMARY);

    // Handle area: authHandle = TPM_RH_OWNER.
    push_u32(&mut buf, TPM_RH_OWNER);

    // Authorization area: sessionHandle(4) + nonce.size(2)=0 +
    // attrs(1)=0x01 + hmac.size(2)=0 == 9 bytes.
    push_u32(&mut buf, 9);
    push_u32(&mut buf, TPM_RS_PW);
    push_empty_tpm2b(&mut buf); // nonce
    buf.push(0x01); // sessionAttributes.continueSession
    push_empty_tpm2b(&mut buf); // hmac

    // inSensitive: TPM2B_SENSITIVE_CREATE (empty auth + empty seed).
    let inner_sensitive: [u8; 4] = [0; 4];
    push_tpm2b(&mut buf, &inner_sensitive);

    // inPublic: TPM2B_PUBLIC. Build TPMT_PUBLIC first, then wrap in TPM2B.
    let mut public = Vec::with_capacity(64);
    push_u16(&mut public, TPM_ALG_ECC); // type
    push_u16(&mut public, TPM_ALG_SHA256); // nameAlg
    push_u32(&mut public, primary_sign_attributes()); // objectAttributes
    push_empty_tpm2b(&mut public); // authPolicy (empty)

    // parameters: TPMS_ECC_PARMS
    //   symmetric: TPMT_SYM_DEF_OBJECT (algorithm=TPM_ALG_NULL only)
    push_u16(&mut public, TPM_ALG_NULL);
    //   scheme: TPMT_ECC_SCHEME { scheme=TPM_ALG_ECDSA, details.hashAlg=SHA256 }
    push_u16(&mut public, TPM_ALG_ECDSA);
    push_u16(&mut public, TPM_ALG_SHA256);
    //   curveID: NIST P-256
    push_u16(&mut public, TPM_ECC_NIST_P256);
    //   kdf: TPMT_KDF_SCHEME (scheme=TPM_ALG_NULL only)
    push_u16(&mut public, TPM_ALG_NULL);

    // unique: TPMS_ECC_POINT { x: empty TPM2B, y: empty TPM2B }
    push_empty_tpm2b(&mut public); // x
    push_empty_tpm2b(&mut public); // y

    push_tpm2b(&mut buf, &public);

    // outsideInfo: TPM2B_DATA (empty).
    push_empty_tpm2b(&mut buf);

    // creationPCR: TPML_PCR_SELECTION { count = 0 }.
    push_u32(&mut buf, 0);

    patch_size(&mut buf);
    buf
}

/// Result of parsing a successful `TPM2_CreatePrimary` response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatePrimaryResult {
    /// Transient handle for the created primary object.
    pub handle: TpmHandle,
    /// X coordinate of the ECC public point (32 bytes for P-256).
    pub public_x: Vec<u8>,
    /// Y coordinate of the ECC public point (32 bytes for P-256).
    pub public_y: Vec<u8>,
}

/// Parse a `TPM2_CreatePrimary` response.
///
/// Response structure per Part 3 §24.1:
///   header (10) || objectHandle:UINT32 ||
///   parameterSize:UINT32 (only when tag == SESSIONS) ||
///   outPublic: TPM2B_PUBLIC ||
///   creationData: TPM2B_CREATION_DATA ||
///   creationHash: TPM2B_DIGEST ||
///   creationTicket: TPMT_TK_CREATION ||
///   name: TPM2B_NAME ||
///   authArea trailer (when tag == SESSIONS).
pub fn parse_create_primary(bytes: &[u8]) -> Result<CreatePrimaryResult, TpmError> {
    let body = parse_response_header(bytes)?;
    let mut cur = Cursor::new(body);

    let handle = TpmHandle(cur.read_u32()?);

    // parameterSize field is only present when tag == SESSIONS. We
    // sent SESSIONS so it is present.
    let _param_size = cur.read_u32()?;

    // outPublic: TPM2B_PUBLIC
    let public_body = cur.read_tpm2b()?;

    // Parse TPMT_PUBLIC { type, nameAlg, objectAttributes, authPolicy,
    // parameters, unique }. We only care about `unique` (the ECC point).
    let mut inner = Cursor::new(public_body);
    let ty = inner.read_u16()?;
    let _name_alg = inner.read_u16()?;
    let _attrs = inner.read_u32()?;
    inner.skip_tpm2b()?; // authPolicy

    if ty != TPM_ALG_ECC {
        return Err(TpmError::Malformed {
            reason: format!("expected ECC public, got alg 0x{:04x}", ty),
        });
    }

    // ECC parameters: TPMS_ECC_PARMS = symmetric + scheme + curveID + kdf.
    //   symmetric: TPMT_SYM_DEF_OBJECT — alg (u16). If NULL, that's it.
    let sym_alg = inner.read_u16()?;
    if sym_alg != TPM_ALG_NULL {
        return Err(TpmError::Malformed {
            reason: format!("expected TPM_ALG_NULL symmetric, got 0x{:04x}", sym_alg),
        });
    }
    // scheme: TPMT_ECC_SCHEME — scheme (u16) then hashAlg iff scheme != NULL.
    let scheme = inner.read_u16()?;
    if scheme != TPM_ALG_NULL {
        let _hash_alg = inner.read_u16()?;
    }
    let _curve = inner.read_u16()?;
    // kdf: TPMT_KDF_SCHEME — scheme (u16); no details when NULL.
    let kdf = inner.read_u16()?;
    if kdf != TPM_ALG_NULL {
        let _hash_alg = inner.read_u16()?;
    }

    // unique: TPMS_ECC_POINT { x: TPM2B, y: TPM2B }
    let x = inner.read_tpm2b()?.to_vec();
    let y = inner.read_tpm2b()?.to_vec();

    Ok(CreatePrimaryResult {
        handle,
        public_x: x,
        public_y: y,
    })
}

// --- Command: TPM2_Sign (Part 3 §20.1) --------------------------------------

/// Build a `TPM2_Sign` command for ECDSA-SHA256. The caller must have
/// already SHA-256-hashed the message; TPM2_Sign takes a digest, not
/// the raw message. Uses password authorization for the key with
/// empty auth. Validation is `TPMT_TK_HASHCHECK { tag=NULL,
/// hierarchy=TPM_RH_NULL, digest=empty }` — required by the spec even
/// for hashes computed outside the TPM (Part 3 §20.1.1).
pub fn sign_ecdsa_p256(key: TpmHandle, digest_sha256: &[u8; 32]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(96);

    push_u16(&mut buf, TPM_ST_SESSIONS);
    push_u32(&mut buf, 0);
    push_u32(&mut buf, TPM_CC_SIGN);

    // Handle: key.
    push_u32(&mut buf, key.0);

    // Authorization area (empty-password session, same as CreatePrimary).
    push_u32(&mut buf, 9);
    push_u32(&mut buf, TPM_RS_PW);
    push_empty_tpm2b(&mut buf); // nonce
    buf.push(0x01); // continueSession
    push_empty_tpm2b(&mut buf); // hmac

    // digest: TPM2B_DIGEST.
    push_tpm2b(&mut buf, digest_sha256);

    // inScheme: TPMT_SIG_SCHEME_ECDSA — must match the key's
    // baked-in scheme exactly. The key was created with
    // scheme = ECDSA, hashAlg = SHA256.
    push_u16(&mut buf, TPM_ALG_ECDSA);
    push_u16(&mut buf, TPM_ALG_SHA256);

    // validation: TPMT_TK_HASHCHECK. Required by TPM2_Sign even for
    // hashes computed outside the TPM (Part 3 §20.1.1). For a
    // caller-computed digest with no ticket, use hierarchy=NULL and
    // an empty digest — libtpms accepts this as "no ticket" and
    // skips the hierarchy-safety check.
    push_u16(&mut buf, TPM_ST_HASHCHECK);
    push_u32(&mut buf, TPM_RH_NULL);
    push_empty_tpm2b(&mut buf);
    // Trailing session area: an authorized command with a password
    // session has NO session response area in the command (that's
    // response-only). The command's auth area was fully described
    // in the authorizationSize block above.

    patch_size(&mut buf);
    buf
}

/// A parsed ECDSA signature — `r` and `s` are 32-byte big-endian
/// integers for the P-256 curve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EcdsaSignature {
    pub r: Vec<u8>,
    pub s: Vec<u8>,
}

/// Parse a `TPM2_Sign` response.
///
/// Response structure per Part 3 §20.1:
///   header (10) ||
///   parameterSize:UINT32 (SESSIONS) ||
///   signature: TPMT_SIGNATURE { sigAlg:u16, TPMS_SIGNATURE_ECDSA {
///     hash:u16, signatureR: TPM2B, signatureS: TPM2B } }.
pub fn parse_sign_ecdsa(bytes: &[u8]) -> Result<EcdsaSignature, TpmError> {
    let body = parse_response_header(bytes)?;
    let mut cur = Cursor::new(body);

    let _param_size = cur.read_u32()?;
    let sig_alg = cur.read_u16()?;
    if sig_alg != TPM_ALG_ECDSA {
        return Err(TpmError::Malformed {
            reason: format!("expected ECDSA signature, got alg 0x{:04x}", sig_alg),
        });
    }
    let _hash = cur.read_u16()?;
    let r = cur.read_tpm2b()?.to_vec();
    let s = cur.read_tpm2b()?.to_vec();
    Ok(EcdsaSignature { r, s })
}
