//! TPM 2.0 integration — Phase 6 of the Trust / Integrity /
//! Attestation Component.
//!
//! Defines the [`TpmBackend`] trait and TPM 2.0 command builder
//! for PCR extend, quote, and signing operations.  The actual TPM
//! implementation is provided by `vtpm-wasm` running host-side;
//! this module constructs the raw TPM 2.0 command bytes and
//! parses responses so the trust layer can drive attestation
//! without depending on a specific TPM runtime.
//!
//! ## TPM 2.0 command encoding
//!
//! All commands follow the TCG Part 1 format:
//!   tag (2 BE) + commandSize (4 BE) + commandCode (4 BE) + params
//!
//! Responses:
//!   tag (2 BE) + responseSize (4 BE) + responseCode (4 BE) + data

// ----------------------------------------------------------------
// TpmBackend trait
// ----------------------------------------------------------------

/// Abstraction over TPM 2.0 operations needed by the trust layer.
///
/// Implementations:
/// - `NullTpmBackend` — no-op (dev/test, always returns success)
/// - Future: `VtpmBackend` backed by vtpm-wasm (native tests/host)
pub trait TpmBackend: Send {
    /// Extend a PCR with a SHA-256 measurement digest.
    fn pcr_extend(
        &mut self,
        pcr_index: u32,
        digest: &[u8; 32],
    ) -> Result<(), TpmError>;

    /// Read the current value of a PCR.
    fn pcr_read(&mut self, pcr_index: u32) -> Result<[u8; 32], TpmError>;

    /// Generate a quote (signed attestation) over the specified
    /// PCRs with a nonce.
    fn quote(
        &mut self,
        pcr_mask: u32,
        nonce: &[u8],
    ) -> Result<TpmQuote, TpmError>;

    /// Sign arbitrary data with the TPM's attestation key.
    fn sign(&mut self, data: &[u8]) -> Result<TpmSignature, TpmError>;
}

// ----------------------------------------------------------------
// TpmError
// ----------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum TpmError {
    CommandFailed { code: u32 },
    EncodingError(String),
    NotInitialized,
}

impl std::fmt::Display for TpmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CommandFailed { code } => write!(f, "TPM error 0x{:08X}", code),
            Self::EncodingError(msg) => write!(f, "TPM encoding: {}", msg),
            Self::NotInitialized => write!(f, "TPM not initialized"),
        }
    }
}

impl std::error::Error for TpmError {}

// ----------------------------------------------------------------
// TpmQuote / TpmSignature
// ----------------------------------------------------------------

/// A TPM-generated quote (attestation over PCR values).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TpmQuote {
    /// Hex-encoded attestation data (TPM2B_ATTEST).
    pub attestation: String,
    /// Hex-encoded signature bytes.
    pub signature: String,
    /// PCR values included in the quote.
    pub pcr_values: Vec<PcrValue>,
    /// Nonce used for freshness.
    pub nonce: String,
}

/// A single PCR value.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PcrValue {
    pub index: u32,
    pub digest: String,
}

/// A TPM-generated signature.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TpmSignature {
    /// Hex-encoded signature bytes.
    pub signature: String,
    /// Algorithm used (e.g. "ecdsa-p256", "rsa2048").
    pub algorithm: String,
}

// ----------------------------------------------------------------
// NullTpmBackend
// ----------------------------------------------------------------

/// Dev/test TPM backend that records PCR extends in memory and
/// returns synthetic quotes/signatures.
#[derive(Default)]
pub struct NullTpmBackend {
    pcrs: [[u8; 32]; 24],
}

impl NullTpmBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

impl TpmBackend for NullTpmBackend {
    fn pcr_extend(
        &mut self,
        pcr_index: u32,
        digest: &[u8; 32],
    ) -> Result<(), TpmError> {
        if pcr_index >= 24 {
            return Err(TpmError::CommandFailed { code: 0x01C4 });
        }
        // TPM PCR extend: new_value = SHA-256(old_value || digest)
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(&self.pcrs[pcr_index as usize]);
        hasher.update(digest);
        let result = hasher.finalize();
        self.pcrs[pcr_index as usize].copy_from_slice(&result);
        Ok(())
    }

    fn pcr_read(&mut self, pcr_index: u32) -> Result<[u8; 32], TpmError> {
        if pcr_index >= 24 {
            return Err(TpmError::CommandFailed { code: 0x01C4 });
        }
        Ok(self.pcrs[pcr_index as usize])
    }

    fn quote(
        &mut self,
        pcr_mask: u32,
        nonce: &[u8],
    ) -> Result<TpmQuote, TpmError> {
        let mut pcr_values = Vec::new();
        for i in 0..24u32 {
            if pcr_mask & (1 << i) != 0 {
                let hex: String = self.pcrs[i as usize]
                    .iter()
                    .map(|b| format!("{:02x}", b))
                    .collect();
                pcr_values.push(PcrValue {
                    index: i,
                    digest: format!("sha256:{}", hex),
                });
            }
        }
        // Synthetic attestation: hash of PCR values + nonce
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        for pv in &pcr_values {
            hasher.update(pv.digest.as_bytes());
        }
        hasher.update(nonce);
        let attest_hash = hasher.finalize();
        let attest_hex: String = attest_hash.iter().map(|b| format!("{:02x}", b)).collect();

        Ok(TpmQuote {
            attestation: format!("null-tpm:{}", attest_hex),
            signature: format!("null-sig:{}", attest_hex),
            pcr_values,
            nonce: hex::encode(nonce),
        })
    }

    fn sign(&mut self, data: &[u8]) -> Result<TpmSignature, TpmError> {
        use sha2::{Digest, Sha256};
        let hash = Sha256::digest(data);
        let hex: String = hash.iter().map(|b| format!("{:02x}", b)).collect();
        Ok(TpmSignature {
            signature: format!("null-sig:{}", hex),
            algorithm: "null".into(),
        })
    }
}

// Minimal hex encoder for nonce
mod hex {
    pub fn encode(data: &[u8]) -> String {
        data.iter().map(|b| format!("{:02x}", b)).collect()
    }
}

// ----------------------------------------------------------------
// PCR allocation for WasmMachine measurements
// ----------------------------------------------------------------

/// PCR index assignments for the measurement chain.
pub const PCR_SPECIFICATION: u32 = 0;
pub const PCR_MANIFEST: u32 = 1;
pub const PCR_ASSEMBLY_PLAN: u32 = 2;
pub const PCR_BOOT_READY: u32 = 3;
pub const PCR_RUNTIME_SNAPSHOT: u32 = 4;
pub const PCR_INPUT_LOG: u32 = 5;

/// Extend all measurement chain digests into the appropriate PCRs.
pub fn extend_measurement_chain(
    tpm: &mut dyn TpmBackend,
    measurements: &[super::MeasurementRecord],
) -> Result<(), TpmError> {
    for m in measurements {
        let pcr = match m.object_type {
            super::MeasuredObjectType::Specification => PCR_SPECIFICATION,
            super::MeasuredObjectType::Manifest => PCR_MANIFEST,
            super::MeasuredObjectType::AssemblyPlan => PCR_ASSEMBLY_PLAN,
            super::MeasuredObjectType::BootReady => PCR_BOOT_READY,
            super::MeasuredObjectType::RuntimeSnapshot => PCR_RUNTIME_SNAPSHOT,
            super::MeasuredObjectType::InputLog => PCR_INPUT_LOG,
        };
        let digest_bytes = digest_hex_to_bytes(&m.digest)?;
        tpm.pcr_extend(pcr, &digest_bytes)?;
    }
    Ok(())
}

fn digest_hex_to_bytes(hex_str: &str) -> Result<[u8; 32], TpmError> {
    let hex = hex_str.strip_prefix("sha256:").unwrap_or(hex_str);
    if hex.len() != 64 {
        return Err(TpmError::EncodingError(format!(
            "expected 64 hex chars, got {}",
            hex.len(),
        )));
    }
    let mut bytes = [0u8; 32];
    for i in 0..32 {
        bytes[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
            .map_err(|e| TpmError::EncodingError(e.to_string()))?;
    }
    Ok(bytes)
}

// ----------------------------------------------------------------
// TPM 2.0 command builders (raw bytes)
// ----------------------------------------------------------------

/// TPM 2.0 command tags.
pub const TPM2_ST_NO_SESSIONS: u16 = 0x8001;
pub const TPM2_ST_SESSIONS: u16 = 0x8002;

/// TPM 2.0 command codes.
pub const TPM2_CC_PCR_EXTEND: u32 = 0x00000182;
pub const TPM2_CC_PCR_READ: u32 = 0x0000017E;
pub const TPM2_CC_QUOTE: u32 = 0x00000186;
pub const TPM2_CC_SIGN: u32 = 0x0000015D;

/// SHA-256 algorithm ID.
pub const TPM2_ALG_SHA256: u16 = 0x000B;

/// Build a TPM2_PCR_Extend command for SHA-256.
pub fn build_pcr_extend(pcr_index: u32, digest: &[u8; 32]) -> Vec<u8> {
    let mut cmd = Vec::with_capacity(10 + 4 + 9 + 4 + 2 + 2 + 32);
    // Header (filled later with size)
    push_u16(&mut cmd, TPM2_ST_SESSIONS);
    let size_pos = cmd.len();
    push_u32(&mut cmd, 0); // placeholder
    push_u32(&mut cmd, TPM2_CC_PCR_EXTEND);
    // PCR handle
    push_u32(&mut cmd, pcr_index);
    // Auth area (password session, empty auth)
    let auth_size_pos = cmd.len();
    push_u32(&mut cmd, 0); // auth area size placeholder
    push_u32(&mut cmd, 0x40000009); // TPM_RS_PW (password session)
    push_u16(&mut cmd, 0); // nonce size
    push_u8(&mut cmd, 0); // session attributes
    push_u16(&mut cmd, 0); // auth size
    let auth_size = (cmd.len() - auth_size_pos - 4) as u32;
    cmd[auth_size_pos..auth_size_pos + 4].copy_from_slice(&auth_size.to_be_bytes());
    // Digest list: count=1, alg=SHA256, digest
    push_u32(&mut cmd, 1); // count
    push_u16(&mut cmd, TPM2_ALG_SHA256);
    cmd.extend_from_slice(digest);
    // Fix header size
    let total = cmd.len() as u32;
    cmd[size_pos..size_pos + 4].copy_from_slice(&total.to_be_bytes());
    cmd
}

/// Build a TPM2_PCR_Read command for a single PCR (SHA-256 bank).
pub fn build_pcr_read(pcr_index: u32) -> Vec<u8> {
    let mut cmd = Vec::with_capacity(10 + 10);
    push_u16(&mut cmd, TPM2_ST_NO_SESSIONS);
    let size_pos = cmd.len();
    push_u32(&mut cmd, 0);
    push_u32(&mut cmd, TPM2_CC_PCR_READ);
    // PCR selection: count=1, hash=SHA256, sizeOfSelect=3, bitmap
    push_u32(&mut cmd, 1);
    push_u16(&mut cmd, TPM2_ALG_SHA256);
    push_u8(&mut cmd, 3); // 3 bytes of bitmap
    let byte_idx = pcr_index / 8;
    let bit_idx = pcr_index % 8;
    for i in 0..3u32 {
        if i == byte_idx {
            push_u8(&mut cmd, 1 << bit_idx);
        } else {
            push_u8(&mut cmd, 0);
        }
    }
    let total = cmd.len() as u32;
    cmd[size_pos..size_pos + 4].copy_from_slice(&total.to_be_bytes());
    cmd
}

/// Parse a TPM response header.  Returns (response_code, payload).
pub fn parse_response(response: &[u8]) -> Result<(u32, &[u8]), TpmError> {
    if response.len() < 10 {
        return Err(TpmError::EncodingError("response too short".into()));
    }
    let rc = u32::from_be_bytes(response[6..10].try_into().unwrap());
    if rc != 0 {
        return Err(TpmError::CommandFailed { code: rc });
    }
    Ok((rc, &response[10..]))
}

fn push_u8(buf: &mut Vec<u8>, v: u8) { buf.push(v); }
fn push_u16(buf: &mut Vec<u8>, v: u16) { buf.extend_from_slice(&v.to_be_bytes()); }
fn push_u32(buf: &mut Vec<u8>, v: u32) { buf.extend_from_slice(&v.to_be_bytes()); }

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_tpm_pcr_extend_and_read() {
        let mut tpm = NullTpmBackend::new();
        let digest = [0xAA; 32];
        tpm.pcr_extend(0, &digest).unwrap();
        let value = tpm.pcr_read(0).unwrap();
        assert_ne!(value, [0; 32]);
        assert_ne!(value, digest);
    }

    #[test]
    fn null_tpm_pcr_extend_is_cumulative() {
        let mut tpm = NullTpmBackend::new();
        tpm.pcr_extend(0, &[0xAA; 32]).unwrap();
        let v1 = tpm.pcr_read(0).unwrap();
        tpm.pcr_extend(0, &[0xBB; 32]).unwrap();
        let v2 = tpm.pcr_read(0).unwrap();
        assert_ne!(v1, v2);
    }

    #[test]
    fn null_tpm_pcr_out_of_range() {
        let mut tpm = NullTpmBackend::new();
        assert!(tpm.pcr_extend(24, &[0; 32]).is_err());
        assert!(tpm.pcr_read(24).is_err());
    }

    #[test]
    fn null_tpm_quote() {
        let mut tpm = NullTpmBackend::new();
        tpm.pcr_extend(0, &[0xAA; 32]).unwrap();
        let quote = tpm.quote(0x01, b"test-nonce").unwrap();
        assert_eq!(quote.pcr_values.len(), 1);
        assert_eq!(quote.pcr_values[0].index, 0);
        assert!(quote.attestation.starts_with("null-tpm:"));
        assert!(quote.signature.starts_with("null-sig:"));
    }

    #[test]
    fn null_tpm_sign() {
        let mut tpm = NullTpmBackend::new();
        let sig = tpm.sign(b"data to sign").unwrap();
        assert!(sig.signature.starts_with("null-sig:"));
        assert_eq!(sig.algorithm, "null");
    }

    #[test]
    fn extend_measurement_chain_populates_pcrs() {
        use super::super::canonicalize::measure_json;
        use super::super::types::MeasuredObjectType;

        let spec = measure_json(
            MeasuredObjectType::Specification,
            "m0",
            &serde_json::json!({"id": "m0"}),
            None,
        ).unwrap();
        let manifest = measure_json(
            MeasuredObjectType::Manifest,
            "m0",
            &serde_json::json!({"id": "m0", "v": 1}),
            Some(&spec.digest),
        ).unwrap();

        let mut tpm = NullTpmBackend::new();
        extend_measurement_chain(&mut tpm, &[spec, manifest]).unwrap();

        let pcr0 = tpm.pcr_read(PCR_SPECIFICATION).unwrap();
        let pcr1 = tpm.pcr_read(PCR_MANIFEST).unwrap();
        assert_ne!(pcr0, [0; 32]);
        assert_ne!(pcr1, [0; 32]);
        // Unused PCRs stay zero
        assert_eq!(tpm.pcr_read(PCR_ASSEMBLY_PLAN).unwrap(), [0; 32]);
    }

    #[test]
    fn build_pcr_extend_valid_command() {
        let cmd = build_pcr_extend(0, &[0xAA; 32]);
        assert_eq!(u16::from_be_bytes([cmd[0], cmd[1]]), TPM2_ST_SESSIONS);
        let size = u32::from_be_bytes([cmd[2], cmd[3], cmd[4], cmd[5]]);
        assert_eq!(size as usize, cmd.len());
        let code = u32::from_be_bytes([cmd[6], cmd[7], cmd[8], cmd[9]]);
        assert_eq!(code, TPM2_CC_PCR_EXTEND);
    }

    #[test]
    fn build_pcr_read_valid_command() {
        let cmd = build_pcr_read(7);
        assert_eq!(u16::from_be_bytes([cmd[0], cmd[1]]), TPM2_ST_NO_SESSIONS);
        let code = u32::from_be_bytes([cmd[6], cmd[7], cmd[8], cmd[9]]);
        assert_eq!(code, TPM2_CC_PCR_READ);
    }

    #[test]
    fn parse_response_success() {
        let mut resp = vec![0x80, 0x01]; // tag
        resp.extend_from_slice(&14u32.to_be_bytes()); // size
        resp.extend_from_slice(&0u32.to_be_bytes()); // rc = success
        resp.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]); // payload
        let (rc, payload) = parse_response(&resp).unwrap();
        assert_eq!(rc, 0);
        assert_eq!(payload, &[0xDE, 0xAD, 0xBE, 0xEF]);
    }

    #[test]
    fn parse_response_error() {
        let mut resp = vec![0x80, 0x01];
        resp.extend_from_slice(&10u32.to_be_bytes());
        resp.extend_from_slice(&0x100u32.to_be_bytes()); // error
        assert!(parse_response(&resp).is_err());
    }

    #[test]
    fn digest_hex_roundtrip() {
        let hex = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let bytes = digest_hex_to_bytes(hex).unwrap();
        assert_eq!(bytes, [0xAA; 32]);
    }
}
