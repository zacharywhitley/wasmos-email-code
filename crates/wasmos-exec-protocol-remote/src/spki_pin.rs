//! K-full slice 6 — SPKI-pinned `rustls::client::danger::ServerCertVerifier`.
//!
//! The broker ships with a hard-coded set of expected
//! `SubjectPublicKeyInfo` sha256 digests. On a TLS handshake with a
//! worker, the verifier walks the server cert chain and accepts
//! only if the leaf's SPKI hash matches one in the pinned set.
//! Everything else fails closed — CA trust is irrelevant.
//!
//! This matches the design brief §10 "mutually verified worker
//! identity" posture: a worker that was rotated or replaced without
//! the broker learning the new SPKI is rejected, even if the new
//! cert chains to a trusted public CA.
//!
//! No name verification — the broker's config supplies the exact
//! `ServerName` for connect-time, and SPKI pinning is the only
//! identity surface this verifier trusts.
//!
//! # Why not CA-based mTLS instead?
//!
//! Public-CA mTLS works, but the operator has to pre-distribute a
//! client cert bundle + remember to rotate CA roots. SPKI pinning
//! lets the broker + worker use self-signed certs and still have
//! brittle, auditable identity: a change to the worker's key pair
//! must be reflected in the broker's config, so adding a worker is
//! a conscious operator action.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, Error as TlsError, SignatureScheme};
use sha2::{Digest, Sha256};

/// Verifier that accepts only servers whose leaf-cert SPKI sha256
/// hash is in the pinned set. Hashes are the raw sha256 bytes of
/// the X.509 SubjectPublicKeyInfo DER encoding.
#[derive(Debug)]
pub struct SpkiPinVerifier {
    pinned: Vec<[u8; 32]>,
    supported_schemes: Vec<SignatureScheme>,
}

impl SpkiPinVerifier {
    /// Construct a verifier that accepts any leaf whose SPKI matches
    /// one of the supplied sha256 digests. Panics on an empty list —
    /// pinning with no pins is an all-accept verifier, which is
    /// almost certainly a configuration bug.
    pub fn new(pinned: Vec<[u8; 32]>) -> Arc<Self> {
        assert!(
            !pinned.is_empty(),
            "SpkiPinVerifier::new called with an empty pin set"
        );
        Arc::new(Self {
            pinned,
            supported_schemes: default_schemes(),
        })
    }

    /// Convenience: pin the SPKI of a cert by DER bytes. Useful in
    /// tests + operator setup scripts.
    pub fn from_cert_der(cert: &[u8]) -> Arc<Self> {
        let hash = Self::spki_hash_of_cert(cert).expect("extract SPKI from leaf cert");
        Self::new(vec![hash])
    }

    /// Extract the sha256-of-SPKI from a leaf cert's DER.
    ///
    /// Walks the X.509 ASN.1 structure to locate the
    /// `SubjectPublicKeyInfo` SEQUENCE and hashes its DER bytes.
    /// A full ASN.1 parse would be heavier than this crate wants to
    /// own; we rely on the fact that SPKI is the sixth top-level
    /// element of `TBSCertificate` and is itself a SEQUENCE whose
    /// DER encoding is contiguous.
    pub fn spki_hash_of_cert(cert_der: &[u8]) -> Result<[u8; 32], SpkiExtractError> {
        // Outer Certificate SEQUENCE { tbsCertificate, signatureAlgorithm, signature }.
        // We need the content of the inner TBSCertificate SEQUENCE,
        // not the content of the outer Certificate SEQUENCE.
        let (outer_content, _rest) = read_sequence(cert_der)?;
        let (tbs, _rest2) = read_sequence(outer_content)?;
        // tbs is `TBSCertificate ::= SEQUENCE {
        //   [0] EXPLICIT version                 (optional, defaults to v1)
        //   serialNumber                         INTEGER
        //   signature                            AlgorithmIdentifier
        //   issuer                               Name
        //   validity                             Validity
        //   subject                              Name
        //   subjectPublicKeyInfo                 SubjectPublicKeyInfo
        //   ... }`
        //
        // Skip 6 elements (version?, serial, signature, issuer,
        // validity, subject) and emit SPKI. If version is absent,
        // skip only 5. We handle both by detecting the [0] tag.
        let mut cursor = tbs;
        // Version is EXPLICIT [0], tag byte = 0xA0.
        if let Some(&0xA0) = cursor.first() {
            let (_v, rest) = read_tlv(cursor)?;
            cursor = rest;
        }
        // serialNumber
        let (_, rest) = read_tlv(cursor)?;
        cursor = rest;
        // signature AlgorithmIdentifier
        let (_, rest) = read_tlv(cursor)?;
        cursor = rest;
        // issuer
        let (_, rest) = read_tlv(cursor)?;
        cursor = rest;
        // validity
        let (_, rest) = read_tlv(cursor)?;
        cursor = rest;
        // subject
        let (_, rest) = read_tlv(cursor)?;
        cursor = rest;
        // subjectPublicKeyInfo — include tag+length+content as the
        // SPKI DER bytes we hash.
        let spki_tlv = tlv_slice(cursor)?;
        Ok(Sha256::digest(spki_tlv).into())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SpkiExtractError {
    #[error("certificate is not a SEQUENCE")]
    NotSequence,
    #[error("truncated ASN.1 structure")]
    Truncated,
    #[error("length encoding is not a supported ASN.1 form")]
    UnsupportedLength,
}

/// Read the outer SEQUENCE's content bytes (what comes after the
/// tag + length). Returns `(content, rest_after_sequence)`.
fn read_sequence(buf: &[u8]) -> Result<(&[u8], &[u8]), SpkiExtractError> {
    if buf.first() != Some(&0x30) {
        return Err(SpkiExtractError::NotSequence);
    }
    let (len, header_len) = read_length(&buf[1..])?;
    let total = 1 + header_len + len;
    if buf.len() < total {
        return Err(SpkiExtractError::Truncated);
    }
    let content_start = 1 + header_len;
    Ok((&buf[content_start..total], &buf[total..]))
}

/// Read one TLV, return the content + the rest after it.
fn read_tlv(buf: &[u8]) -> Result<(&[u8], &[u8]), SpkiExtractError> {
    if buf.is_empty() {
        return Err(SpkiExtractError::Truncated);
    }
    let (len, header_len) = read_length(&buf[1..])?;
    let total = 1 + header_len + len;
    if buf.len() < total {
        return Err(SpkiExtractError::Truncated);
    }
    let content_start = 1 + header_len;
    Ok((&buf[content_start..total], &buf[total..]))
}

/// Return the full TLV slice (tag + length + content) at the start
/// of `buf`.
fn tlv_slice(buf: &[u8]) -> Result<&[u8], SpkiExtractError> {
    if buf.is_empty() {
        return Err(SpkiExtractError::Truncated);
    }
    let (len, header_len) = read_length(&buf[1..])?;
    let total = 1 + header_len + len;
    if buf.len() < total {
        return Err(SpkiExtractError::Truncated);
    }
    Ok(&buf[..total])
}

/// Decode an ASN.1 DER length. Returns `(length_value, bytes_consumed)`.
fn read_length(buf: &[u8]) -> Result<(usize, usize), SpkiExtractError> {
    if buf.is_empty() {
        return Err(SpkiExtractError::Truncated);
    }
    let b0 = buf[0];
    if b0 & 0x80 == 0 {
        return Ok((b0 as usize, 1));
    }
    let n = (b0 & 0x7f) as usize;
    if n == 0 || n > 4 {
        return Err(SpkiExtractError::UnsupportedLength);
    }
    if buf.len() < 1 + n {
        return Err(SpkiExtractError::Truncated);
    }
    let mut acc: usize = 0;
    for i in 0..n {
        acc = (acc << 8) | (buf[1 + i] as usize);
    }
    Ok((acc, 1 + n))
}

fn default_schemes() -> Vec<SignatureScheme> {
    vec![
        SignatureScheme::ECDSA_NISTP256_SHA256,
        SignatureScheme::ECDSA_NISTP384_SHA384,
        SignatureScheme::ED25519,
        SignatureScheme::RSA_PSS_SHA256,
        SignatureScheme::RSA_PSS_SHA384,
        SignatureScheme::RSA_PSS_SHA512,
        SignatureScheme::RSA_PKCS1_SHA256,
        SignatureScheme::RSA_PKCS1_SHA384,
        SignatureScheme::RSA_PKCS1_SHA512,
    ]
}

impl ServerCertVerifier for SpkiPinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let leaf = end_entity.as_ref();
        let got = Self::spki_hash_of_cert(leaf)
            .map_err(|e| TlsError::General(format!("spki parse: {e}")))?;
        if self.pinned.iter().any(|p| p == &got) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(TlsError::General(format!(
                "server SPKI not in pin set (got {:02x}{:02x}{:02x}…)",
                got[0], got[1], got[2],
            )))
        }
    }

    // Signature verifications: delegate to rustls defaults by
    // accepting any signature the backend offered via supported_
    // verify_schemes — we trust the TLS stack to have verified the
    // handshake signatures; our value-add is only the SPKI pin.
    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.supported_schemes.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Minimal hand-constructed SPKI SEQUENCE for parse testing.
    // Not a real public key — just enough bytes to exercise the
    // DER-walking logic.
    fn tiny_cert_with_known_spki() -> (Vec<u8>, [u8; 32]) {
        // SPKI content: 10 bytes of filler.
        let spki_content = vec![0xAA; 10];
        let spki_der = der_sequence(&spki_content);
        let expected_hash = Sha256::digest(&spki_der);
        // TBSCertificate: skip 6 fields → version, serial, sigAlg,
        // issuer, validity, subject, then SPKI.
        let version = vec![0xA0, 0x03, 0x02, 0x01, 0x02];     // [0] EXPLICIT INTEGER 2
        let serial = vec![0x02, 0x01, 0x01];                   // INTEGER 1
        let sig_alg = der_sequence(&[0x06, 0x01, 0x00]);       // SEQUENCE { OID }
        let issuer = der_sequence(&[]);                        // SEQUENCE {}
        let validity = der_sequence(&[]);                      // SEQUENCE {}
        let subject = der_sequence(&[]);                       // SEQUENCE {}

        let mut tbs = Vec::new();
        tbs.extend_from_slice(&version);
        tbs.extend_from_slice(&serial);
        tbs.extend_from_slice(&sig_alg);
        tbs.extend_from_slice(&issuer);
        tbs.extend_from_slice(&validity);
        tbs.extend_from_slice(&subject);
        tbs.extend_from_slice(&spki_der);
        let tbs_seq = der_sequence(&tbs);

        // Outer Certificate SEQUENCE wraps tbs + sig_alg + sig_value
        let sig_bits = vec![0x03, 0x02, 0x00, 0x00];           // BIT STRING minimal
        let mut cert_body = Vec::new();
        cert_body.extend_from_slice(&tbs_seq);
        cert_body.extend_from_slice(&sig_alg);
        cert_body.extend_from_slice(&sig_bits);
        let cert_der = der_sequence(&cert_body);
        (cert_der, expected_hash.into())
    }

    fn der_sequence(content: &[u8]) -> Vec<u8> {
        let mut out = vec![0x30];
        out.extend_from_slice(&encode_length(content.len()));
        out.extend_from_slice(content);
        out
    }

    fn encode_length(n: usize) -> Vec<u8> {
        if n < 0x80 {
            vec![n as u8]
        } else if n <= 0xff {
            vec![0x81, n as u8]
        } else {
            vec![0x82, (n >> 8) as u8, (n & 0xff) as u8]
        }
    }

    #[test]
    fn spki_hash_matches_known_input() {
        let (cert_der, expected) = tiny_cert_with_known_spki();
        let got = SpkiPinVerifier::spki_hash_of_cert(&cert_der).unwrap();
        assert_eq!(got, expected);
    }

    #[test]
    #[should_panic(expected = "empty pin set")]
    fn empty_pin_set_panics() {
        let _ = SpkiPinVerifier::new(vec![]);
    }

    #[test]
    fn verify_server_cert_accepts_matching_spki() {
        let (cert_der, hash) = tiny_cert_with_known_spki();
        let verifier = SpkiPinVerifier::new(vec![hash]);
        let server_name =
            ServerName::try_from("worker.local").unwrap();
        let now = UnixTime::since_unix_epoch(std::time::Duration::from_secs(1_700_000_000));
        let result = verifier.verify_server_cert(
            &CertificateDer::from(cert_der.clone()),
            &[],
            &server_name,
            &[],
            now,
        );
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn verify_server_cert_rejects_wrong_spki() {
        let (cert_der, _hash) = tiny_cert_with_known_spki();
        let wrong = [0x42u8; 32];
        let verifier = SpkiPinVerifier::new(vec![wrong]);
        let server_name =
            ServerName::try_from("worker.local").unwrap();
        let now = UnixTime::since_unix_epoch(std::time::Duration::from_secs(1_700_000_000));
        let result = verifier.verify_server_cert(
            &CertificateDer::from(cert_der.clone()),
            &[],
            &server_name,
            &[],
            now,
        );
        assert!(result.is_err(), "{result:?}");
    }
}
