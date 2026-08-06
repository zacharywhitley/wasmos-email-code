//! TOML config surface for `fc-issuer-server`.
//!
//! Example:
//!
//! ```toml
//! [server]
//! bind_addr = "127.0.0.1:8080"
//!
//! [passkey]
//! rp_id            = "issuer.example.com"
//! rp_origin        = "https://issuer.example.com"
//! rp_name          = "FortuneCookie Issuer"
//! session_ttl_secs = 3600
//!
//! [signer]
//! # exactly one of seed_hex / seed_path required
//! seed_hex          = "0707070707070707070707070707070707070707070707070707070707070707"
//! signer_scheme     = "did:web"
//! signer_value      = "issuer.example.com"
//! kid_hint_hex      = "6973737565722d6b6964"   # optional; empty → no kid header
//! ```

use std::fs;
use std::path::PathBuf;

use fc_manifest::Principal;
use serde::{Deserialize, Serialize};

use crate::IssuerServiceError;

/// Top-level config file shape. Parsed from TOML.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssuerConfig {
    /// HTTP-server settings.
    pub server: ServerConfig,
    /// WebAuthn RP + session-store settings.
    pub passkey: PasskeyServerConfig,
    /// Signer backend settings.
    pub signer: SignerConfig,
}

/// HTTP-server settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    /// `SocketAddr`-parseable bind address, e.g. `"127.0.0.1:8080"`.
    pub bind_addr: String,
}

/// Passkey RP + session-store settings that map onto
/// [`passkey_server::PasskeyConfig`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasskeyServerConfig {
    /// Relying-Party ID (typically your public hostname).
    pub rp_id: String,
    /// Relying-Party origin; MUST exact-match the origin the
    /// browser sends in `clientDataJSON` (scheme + host + port).
    pub rp_origin: String,
    /// User-visible RP name.
    pub rp_name: String,
    /// How long an authenticated session stays valid, in seconds.
    #[serde(default = "default_session_ttl")]
    pub session_ttl_secs: u64,
}

fn default_session_ttl() -> u64 {
    3600
}

/// Signer-backend settings. Currently only ed25519-seed is supported;
/// see `IssuerServiceError::Seed` for the possible resolution
/// failures.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignerConfig {
    /// 32-byte Ed25519 seed as 64 lower-case hex characters. Exactly
    /// one of `seed_hex` / `seed_path` must be set.
    #[serde(default)]
    pub seed_hex: Option<String>,
    /// Path to a file containing either 32 raw bytes or 64 lower-case
    /// hex characters (auto-detected).
    #[serde(default)]
    pub seed_path: Option<PathBuf>,
    /// Principal to stamp as `fc.signer` in every emitted signature.
    /// Deserialised from `signer_scheme` + `signer_value` TOML keys.
    #[serde(with = "principal_wire")]
    #[serde(rename = "signer")]
    pub signer_principal: Principal,
    /// `kid` protected-header value (raw bytes). Deserialised from
    /// `kid_hint_hex` TOML key; defaults to empty (no kid header
    /// per FC-0006 §Registered algorithms).
    #[serde(with = "kid_wire")]
    #[serde(default)]
    #[serde(rename = "kid_hint_hex")]
    pub kid_hint: Vec<u8>,
}

impl SignerConfig {
    /// Resolve the seed source to a 32-byte array. Errors surface as
    /// [`IssuerServiceError::Seed`] via the calling
    /// [`crate::IssuerService::from_config`].
    pub fn resolve_seed(&self) -> Result<[u8; 32], IssuerServiceError> {
        match (&self.seed_hex, &self.seed_path) {
            (Some(hex_str), None) => decode_seed_hex(hex_str.trim()),
            (None, Some(path)) => {
                let bytes = fs::read(path).map_err(|e| {
                    IssuerServiceError::Seed(format!("read {}: {e}", path.display()))
                })?;
                if bytes.len() == 32 {
                    let mut out = [0u8; 32];
                    out.copy_from_slice(&bytes);
                    Ok(out)
                } else {
                    // Assume hex; strip whitespace + newlines and
                    // re-try. This covers the common "cat > seed.hex"
                    // shape.
                    let text = std::str::from_utf8(&bytes)
                        .map_err(|e| {
                            IssuerServiceError::Seed(format!(
                                "{}: contents are neither 32 raw bytes nor UTF-8 hex: {e}",
                                path.display()
                            ))
                        })?
                        .trim();
                    decode_seed_hex(text)
                }
            }
            (Some(_), Some(_)) => Err(IssuerServiceError::Seed(
                "both seed_hex and seed_path set; specify exactly one".to_string(),
            )),
            (None, None) => Err(IssuerServiceError::Seed(
                "neither seed_hex nor seed_path set".to_string(),
            )),
        }
    }
}

fn decode_seed_hex(s: &str) -> Result<[u8; 32], IssuerServiceError> {
    let bytes = hex::decode(s)
        .map_err(|e| IssuerServiceError::Seed(format!("hex decode: {e}")))?;
    if bytes.len() != 32 {
        return Err(IssuerServiceError::Seed(format!(
            "seed is {} bytes, expected 32",
            bytes.len()
        )));
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Ok(out)
}

impl IssuerConfig {
    /// Parse a TOML config file from disk.
    pub fn from_toml_path(path: &std::path::Path) -> Result<Self, String> {
        let text = fs::read_to_string(path)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        toml::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))
    }
}

// ---- serde wire adapters ------------------------------------------

/// Split the `Principal` into two TOML keys — `signer_scheme` (e.g.
/// `"did:web"`) and `signer_value` (e.g. `"issuer.example.com"`).
///
/// TOML does not have an obvious enum-tag idiom that stays terse; the
/// two-key form matches FC-0021's own `(scheme, value)` struct
/// exactly and is the least surprising deployer surface.
mod principal_wire {
    use fc_manifest::Principal;
    use serde::de::{Deserializer, MapAccess, Visitor};
    use serde::{Deserialize, Serialize, Serializer};
    use std::fmt;

    pub fn serialize<S: Serializer>(p: &Principal, s: S) -> Result<S::Ok, S::Error> {
        let helper = Helper {
            scheme: p.scheme.clone(),
            value: p.value.clone(),
        };
        helper.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Principal, D::Error> {
        d.deserialize_map(PrincipalVisitor)
    }

    #[derive(Serialize, Deserialize)]
    struct Helper {
        scheme: String,
        value: String,
    }

    struct PrincipalVisitor;
    impl<'de> Visitor<'de> for PrincipalVisitor {
        type Value = Principal;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str(
                r#"a table with `scheme` and `value` keys, e.g. `{ scheme = "did:web", value = "issuer.example.com" }`"#,
            )
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut scheme: Option<String> = None;
            let mut value: Option<String> = None;
            while let Some(k) = map.next_key::<String>()? {
                match k.as_str() {
                    "scheme" => scheme = Some(map.next_value()?),
                    "value" => value = Some(map.next_value()?),
                    other => {
                        // Consume and ignore unknown keys so future
                        // scheme-registration extensions don't force
                        // config-schema bumps.
                        let _: toml::Value = map.next_value()?;
                        let _ = other;
                    }
                }
            }
            let scheme = scheme.ok_or_else(|| serde::de::Error::missing_field("scheme"))?;
            let value = value.ok_or_else(|| serde::de::Error::missing_field("value"))?;
            Ok(Principal { scheme, value })
        }
    }
}

/// `kid_hint_hex = "..."` on the wire, `Vec<u8>` in the struct.
mod kid_wire {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(kid: &Vec<u8>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(kid))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = Option::<String>::deserialize(d)?.unwrap_or_default();
        hex::decode(s.trim()).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_seed_hex_config() {
        let toml_src = r#"
            [server]
            bind_addr = "127.0.0.1:8080"

            [passkey]
            rp_id            = "localhost"
            rp_origin        = "http://localhost:8080"
            rp_name          = "Demo"
            session_ttl_secs = 300

            [signer]
            seed_hex     = "0707070707070707070707070707070707070707070707070707070707070707"
            kid_hint_hex = "6973737565722d6b6964"

            [signer.signer]
            scheme = "did:web"
            value  = "issuer.example.com"
        "#;
        let cfg: IssuerConfig = toml::from_str(toml_src).expect("parse");
        assert_eq!(cfg.server.bind_addr, "127.0.0.1:8080");
        assert_eq!(cfg.passkey.rp_id, "localhost");
        assert_eq!(cfg.passkey.session_ttl_secs, 300);
        assert_eq!(cfg.signer.kid_hint, b"issuer-kid");
        let seed = cfg.signer.resolve_seed().expect("seed");
        assert_eq!(seed, [7u8; 32]);
        assert!(cfg.signer.signer_principal.is_did_web());
    }

    #[test]
    fn both_seed_sources_set_is_an_error() {
        let cfg = SignerConfig {
            seed_hex: Some("00".repeat(32)),
            seed_path: Some(PathBuf::from("/no/such/file")),
            signer_principal: Principal::did_web("x"),
            kid_hint: Vec::new(),
        };
        matches!(cfg.resolve_seed(), Err(IssuerServiceError::Seed(_)));
    }

    #[test]
    fn no_seed_source_is_an_error() {
        let cfg = SignerConfig {
            seed_hex: None,
            seed_path: None,
            signer_principal: Principal::did_web("x"),
            kid_hint: Vec::new(),
        };
        matches!(cfg.resolve_seed(), Err(IssuerServiceError::Seed(_)));
    }

    #[test]
    fn short_seed_hex_is_an_error() {
        let cfg = SignerConfig {
            seed_hex: Some("aabb".to_string()),
            seed_path: None,
            signer_principal: Principal::did_web("x"),
            kid_hint: Vec::new(),
        };
        matches!(cfg.resolve_seed(), Err(IssuerServiceError::Seed(_)));
    }

    #[test]
    fn default_session_ttl_is_1h_when_omitted() {
        let cfg: PasskeyServerConfig = toml::from_str(
            r#"
            rp_id     = "localhost"
            rp_origin = "http://localhost:8080"
            rp_name   = "Demo"
        "#,
        )
        .expect("parse");
        assert_eq!(cfg.session_ttl_secs, 3600);
    }
}
