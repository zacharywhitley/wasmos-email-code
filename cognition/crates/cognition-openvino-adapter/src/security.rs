//! §40 Security — the input-safety contract the adapter enforces
//! before handing bytes to OpenVINO.
//!
//! Models are untrusted inputs. The plugin has been shown to
//! crash on malformed IR + ONNX historically. Every load runs
//! through [`ArtifactCheck::validate`] first; a check failure
//! means the bytes never reach `ov_core_read_model_from_memory_buffer`.

/// Format the artifact bytes claim to be, based on
/// [`ArtifactCheck::sniff_format`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArtifactFormat {
    /// ONNX protobuf — the shape is `\x08 <version varint> \x12
    /// ...` where field 1 is `ir_version`. Best-effort sniff.
    Onnx,
    /// OpenVINO IR text prolog (`<?xml`). §9 also mentions
    /// `.bin` weights loaded separately, but the adapter takes
    /// the XML as the primary bytes.
    OpenvinoIr,
    /// Bytes look self-consistent but don't match a known
    /// prolog — the caller might still succeed if the plugin
    /// recognizes the format.
    Unknown,
}

impl ArtifactFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Onnx => "onnx",
            Self::OpenvinoIr => "openvino-ir",
            Self::Unknown => "unknown",
        }
    }
}

/// Categorised rejection reasons.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RejectionReason {
    /// The artifact is empty.
    Empty,
    /// The artifact exceeds the caller's size cap.
    TooLarge { bytes: u64, cap: u64 },
    /// Sniffed format doesn't match the caller's allow-list.
    FormatNotAllowed { got: ArtifactFormat },
    /// Content hash didn't match the caller-supplied expected
    /// digest.
    DigestMismatch { expected: String, got: String },
    /// A dependency (weights file, tokenizer, etc.) failed
    /// integrity check.
    DependencyFailed { name: String, reason: String },
}

impl std::fmt::Display for RejectionReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "artifact is empty"),
            Self::TooLarge { bytes, cap } => write!(f, "artifact bytes {bytes} exceed cap {cap}"),
            Self::FormatNotAllowed { got } => {
                write!(f, "artifact format {} not in allow-list", got.as_str())
            }
            Self::DigestMismatch { expected, got } => write!(
                f,
                "artifact digest mismatch: expected {expected}, got {got}"
            ),
            Self::DependencyFailed { name, reason } => {
                write!(f, "dependency {name} failed integrity check: {reason}")
            }
        }
    }
}

impl std::error::Error for RejectionReason {}

/// Configurable input-safety check.
///
/// A caller sets the fields they care about and calls
/// [`Self::validate`] before handing bytes to the plugin. Any
/// unset field is skipped.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArtifactCheck {
    /// Max artifact bytes accepted.
    pub max_bytes: Option<u64>,
    /// Explicit allow-list of formats — `None` = allow every
    /// format the sniffer can recognize + `Unknown`.
    pub allowed_formats: Option<Vec<ArtifactFormat>>,
    /// Expected content-hash (`"sha256:..."`). `None` = no
    /// digest check.
    pub expected_digest: Option<String>,
}

impl ArtifactCheck {
    /// Sensible default: no size cap, no format restriction,
    /// no digest check. Every field opt-in.
    pub fn permissive() -> Self {
        Self {
            max_bytes: None,
            allowed_formats: None,
            expected_digest: None,
        }
    }

    /// Reasonable production defaults: 1 GiB size cap, only
    /// ONNX + OpenVINO IR allowed, no digest check by default
    /// (callers should stamp one when they have it).
    pub fn strict_defaults() -> Self {
        Self {
            max_bytes: Some(1024 * 1024 * 1024),
            allowed_formats: Some(vec![ArtifactFormat::Onnx, ArtifactFormat::OpenvinoIr]),
            expected_digest: None,
        }
    }

    /// Run every configured check against the artifact bytes.
    /// Returns `Ok(sniffed_format)` on success or the first
    /// failing check.
    pub fn validate(&self, bytes: &[u8]) -> Result<ArtifactFormat, RejectionReason> {
        if bytes.is_empty() {
            return Err(RejectionReason::Empty);
        }
        if let Some(cap) = self.max_bytes {
            let len = bytes.len() as u64;
            if len > cap {
                return Err(RejectionReason::TooLarge { bytes: len, cap });
            }
        }
        let format = Self::sniff_format(bytes);
        if let Some(allow) = &self.allowed_formats {
            if !allow.contains(&format) {
                return Err(RejectionReason::FormatNotAllowed { got: format });
            }
        }
        if let Some(expected) = &self.expected_digest {
            let got = Self::sha256_hex(bytes);
            let qualified = format!("sha256:{got}");
            if expected != &qualified && expected != &got {
                return Err(RejectionReason::DigestMismatch {
                    expected: expected.clone(),
                    got: qualified,
                });
            }
        }
        Ok(format)
    }

    /// Best-effort format sniff — never allocates past the first
    /// few bytes.
    pub fn sniff_format(bytes: &[u8]) -> ArtifactFormat {
        // OpenVINO IR is XML: check for `<?xml` prolog with
        // optional BOM.
        let head = if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
            &bytes[3..]
        } else {
            bytes
        };
        if head.len() >= 5 && &head[..5] == b"<?xml" {
            return ArtifactFormat::OpenvinoIr;
        }
        // ONNX protobuf: field 1 (ir_version), tag = (1 << 3) |
        // varint = 0x08. Then the varint's high-bit clear for
        // any reasonable version (< 128).
        if head.len() >= 2 && head[0] == 0x08 && head[1] < 128 {
            return ArtifactFormat::Onnx;
        }
        ArtifactFormat::Unknown
    }

    /// SHA256 hex digest of bytes.
    pub fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(bytes);
        let out = h.finalize();
        let mut s = String::with_capacity(64);
        for b in out {
            s.push_str(&format!("{b:02x}"));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn onnx_bytes(version: u8) -> Vec<u8> {
        vec![0x08, version, 0x12, 0x00]
    }

    #[test]
    fn empty_artifact_rejected() {
        let check = ArtifactCheck::permissive();
        assert_eq!(check.validate(&[]), Err(RejectionReason::Empty));
    }

    #[test]
    fn size_cap_enforced() {
        let check = ArtifactCheck {
            max_bytes: Some(3),
            ..ArtifactCheck::permissive()
        };
        assert_eq!(
            check.validate(&[1, 2, 3, 4]),
            Err(RejectionReason::TooLarge { bytes: 4, cap: 3 })
        );
    }

    #[test]
    fn sniff_onnx() {
        assert_eq!(
            ArtifactCheck::sniff_format(&onnx_bytes(7)),
            ArtifactFormat::Onnx
        );
    }

    #[test]
    fn sniff_openvino_ir() {
        let xml = b"<?xml version=\"1.0\"?>\n<net name=\"m\">...</net>";
        assert_eq!(
            ArtifactCheck::sniff_format(xml),
            ArtifactFormat::OpenvinoIr
        );
    }

    #[test]
    fn sniff_ir_with_bom() {
        let mut with_bom = vec![0xef, 0xbb, 0xbf];
        with_bom.extend_from_slice(b"<?xml ...");
        assert_eq!(
            ArtifactCheck::sniff_format(&with_bom),
            ArtifactFormat::OpenvinoIr
        );
    }

    #[test]
    fn sniff_unknown() {
        assert_eq!(
            ArtifactCheck::sniff_format(b"random bytes"),
            ArtifactFormat::Unknown
        );
    }

    #[test]
    fn allow_list_rejects_unknown() {
        let check = ArtifactCheck::strict_defaults();
        assert_eq!(
            check.validate(b"random bytes"),
            Err(RejectionReason::FormatNotAllowed {
                got: ArtifactFormat::Unknown
            })
        );
    }

    #[test]
    fn allow_list_accepts_onnx() {
        let check = ArtifactCheck::strict_defaults();
        let bytes = onnx_bytes(7);
        assert_eq!(check.validate(&bytes), Ok(ArtifactFormat::Onnx));
    }

    #[test]
    fn digest_check_ok() {
        let bytes = onnx_bytes(7);
        let hex = ArtifactCheck::sha256_hex(&bytes);
        let check = ArtifactCheck {
            expected_digest: Some(format!("sha256:{hex}")),
            ..ArtifactCheck::permissive()
        };
        assert_eq!(check.validate(&bytes), Ok(ArtifactFormat::Onnx));
    }

    #[test]
    fn digest_check_fails_on_mismatch() {
        let bytes = onnx_bytes(7);
        let check = ArtifactCheck {
            expected_digest: Some("sha256:0000".to_string()),
            ..ArtifactCheck::permissive()
        };
        assert!(matches!(
            check.validate(&bytes),
            Err(RejectionReason::DigestMismatch { .. })
        ));
    }

    #[test]
    fn rejection_reason_impls_error() {
        let r = RejectionReason::Empty;
        let _: &dyn std::error::Error = &r;
        assert_eq!(format!("{r}"), "artifact is empty");
    }
}
