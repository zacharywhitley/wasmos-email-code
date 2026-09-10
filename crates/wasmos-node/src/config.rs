//! Env-var parsing for the Nanos node.
//!
//! Nanos passes environment variables to the loaded ELF the same way
//! Linux does — via `envp` handed to the process on entry. The Nanos
//! Ops disk-image config exposes an `Env` map that lands in the guest's
//! environment. That's the channel we use for boot config at N1.
//!
//! ## Environment variables
//!
//! Required:
//!
//! - `WASMOS_MANIFEST_URL` — absolute URL of the deployment manifest.
//! - `WASMOS_CAS_ORIGIN` — CAS origin (e.g. `https://cas.example.com`).
//!
//! Optional:
//!
//! - `WASMOS_CACHE_DIR` — filesystem CAS cache. Defaults to
//!   [`platform::default_cache_dir`].
//! - `WASMOS_SNAPSHOT_DIR` — snapshot cache. Defaults to
//!   [`platform::default_snapshot_dir`].
//! - `WASMOS_TRUST_KID` — one or more `kid=hex64` entries, separated
//!   by `,` OR `;` OR whitespace. Each hex64 is 32 raw bytes of Ed25519
//!   public key.
//! - `WASMOS_ALLOW_UNSIGNED` — set to `1`/`true`/`yes` to accept an
//!   unsigned manifest. Fails closed otherwise.
//! - `WASMOS_SIGNATURE_URL` — override the default `<manifest>.sig`
//!   URL.
//!
//! ## Why env vars and not a manifest file
//!
//! Nanos supports a `ManifestPassthrough` mechanism for embedded YAML,
//! but plumbing that in is a separate follow-on: it requires a
//! Nanos-side syscall or `/proc`-like read surface. Env vars work
//! today with an unmodified Nanos + Ops disk-image config, which is
//! exactly the "no TPM required" scaffold surface Phase N1 promises.
//! A future revision can layer a bootstrap-manifest fetcher on top.
//!
//! [`platform::default_cache_dir`]: crate::platform::default_cache_dir
//! [`platform::default_snapshot_dir`]: crate::platform::default_snapshot_dir

use std::collections::BTreeMap;
use std::path::PathBuf;

use wasmos_delivery_boot::BootConfig;

use crate::platform;

/// Parsed environment. Convertible into a [`BootConfig`] via
/// [`Self::into_boot_config`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeConfig {
    pub manifest_url: String,
    pub cas_origin: String,
    pub cache_dir: PathBuf,
    pub snapshot_dir: PathBuf,
    pub trust: Vec<(String, [u8; 32])>,
    pub allow_unsigned: bool,
    pub signature_url: Option<String>,
}

/// Errors surfaced from [`NodeConfig::from_env`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("required environment variable `{0}` is not set")]
    Missing(&'static str),
    #[error("WASMOS_TRUST_KID entry {entry:?} is not `kid=hex64`")]
    TrustFormat { entry: String },
    #[error("WASMOS_TRUST_KID entry for kid `{kid}` has bad hex: {msg}")]
    TrustHex { kid: String, msg: String },
    #[error(
        "WASMOS_TRUST_KID entry for kid `{kid}` decoded to {actual} bytes; \
         expected 32 (Ed25519 public key)"
    )]
    TrustLength { kid: String, actual: usize },
    #[error("WASMOS_ALLOW_UNSIGNED value {value:?} is not a boolean")]
    Boolean { value: String },
}

impl NodeConfig {
    /// Read every recognised `WASMOS_*` var out of the current
    /// process environment. Missing optional vars land on the
    /// platform defaults; missing required vars return a
    /// [`ConfigError::Missing`].
    ///
    /// # Errors
    ///
    /// See [`ConfigError`] for the failure surface.
    pub fn from_env() -> Result<Self, ConfigError> {
        let vars: BTreeMap<String, String> = std::env::vars()
            .filter(|(k, _)| k.starts_with("WASMOS_"))
            .collect();
        Self::from_map(&vars)
    }

    /// Test-friendly variant. Reads from an explicit map instead of
    /// the real process environment.
    ///
    /// # Errors
    ///
    /// See [`ConfigError`] for the failure surface.
    pub fn from_map(vars: &BTreeMap<String, String>) -> Result<Self, ConfigError> {
        let manifest_url = required(vars, "WASMOS_MANIFEST_URL")?;
        let cas_origin = required(vars, "WASMOS_CAS_ORIGIN")?;
        let cache_dir = vars
            .get("WASMOS_CACHE_DIR")
            .map_or_else(platform::default_cache_dir, PathBuf::from);
        let snapshot_dir = vars
            .get("WASMOS_SNAPSHOT_DIR")
            .map_or_else(platform::default_snapshot_dir, PathBuf::from);
        let trust = parse_trust(vars.get("WASMOS_TRUST_KID").map(String::as_str))?;
        let allow_unsigned = parse_bool(vars.get("WASMOS_ALLOW_UNSIGNED"))?;
        let signature_url = vars.get("WASMOS_SIGNATURE_URL").cloned();

        Ok(Self {
            manifest_url,
            cas_origin,
            cache_dir,
            snapshot_dir,
            trust,
            allow_unsigned,
            signature_url,
        })
    }

    /// Convert into the delivery-layer [`BootConfig`].
    #[must_use]
    pub fn into_boot_config(self) -> BootConfig {
        BootConfig {
            manifest_url: self.manifest_url,
            cas_origin: self.cas_origin,
            cache_dir: Some(self.cache_dir),
            snapshot_dir: Some(self.snapshot_dir),
            trust: self.trust,
            allow_unsigned: self.allow_unsigned,
            signature_url: self.signature_url,
        }
    }
}

fn required(vars: &BTreeMap<String, String>, name: &'static str) -> Result<String, ConfigError> {
    vars.get(name)
        .filter(|s| !s.is_empty())
        .cloned()
        .ok_or(ConfigError::Missing(name))
}

fn parse_bool(v: Option<&String>) -> Result<bool, ConfigError> {
    let Some(v) = v else { return Ok(false) };
    match v.trim().to_ascii_lowercase().as_str() {
        "" | "0" | "false" | "no" | "off" => Ok(false),
        "1" | "true" | "yes" | "on" => Ok(true),
        _ => Err(ConfigError::Boolean { value: v.clone() }),
    }
}

fn parse_trust(raw: Option<&str>) -> Result<Vec<(String, [u8; 32])>, ConfigError> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for entry in raw.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let (kid, hex_str) = entry
            .split_once('=')
            .ok_or_else(|| ConfigError::TrustFormat {
                entry: entry.to_string(),
            })?;
        let bytes = hex::decode(hex_str).map_err(|e| ConfigError::TrustHex {
            kid: kid.to_string(),
            msg: e.to_string(),
        })?;
        if bytes.len() != 32 {
            return Err(ConfigError::TrustLength {
                kid: kid.to_string(),
                actual: bytes.len(),
            });
        }
        let mut arr = [0u8; 32];
        arr.copy_from_slice(&bytes);
        out.push((kid.to_string(), arr));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn missing_manifest_url_is_rejected() {
        let vars = m(&[("WASMOS_CAS_ORIGIN", "https://cas.example.test")]);
        let err = NodeConfig::from_map(&vars).unwrap_err();
        assert_eq!(err, ConfigError::Missing("WASMOS_MANIFEST_URL"));
    }

    #[test]
    fn missing_cas_origin_is_rejected() {
        let vars = m(&[("WASMOS_MANIFEST_URL", "https://ex/m.json")]);
        let err = NodeConfig::from_map(&vars).unwrap_err();
        assert_eq!(err, ConfigError::Missing("WASMOS_CAS_ORIGIN"));
    }

    #[test]
    fn empty_required_var_is_treated_as_missing() {
        // Nanos env-var wiring surfaces missing/empty as the same
        // condition — `Env: { WASMOS_MANIFEST_URL: "" }` in ops YAML
        // should not silently produce a "" manifest URL.
        let vars = m(&[
            ("WASMOS_MANIFEST_URL", ""),
            ("WASMOS_CAS_ORIGIN", "https://cas.example.test"),
        ]);
        let err = NodeConfig::from_map(&vars).unwrap_err();
        assert_eq!(err, ConfigError::Missing("WASMOS_MANIFEST_URL"));
    }

    #[test]
    fn defaults_land_on_platform_paths() {
        let vars = m(&[
            ("WASMOS_MANIFEST_URL", "https://ex/m.json"),
            ("WASMOS_CAS_ORIGIN", "https://cas"),
            ("WASMOS_ALLOW_UNSIGNED", "1"),
        ]);
        let cfg = NodeConfig::from_map(&vars).unwrap();
        assert_eq!(cfg.cache_dir, platform::default_cache_dir());
        assert_eq!(cfg.snapshot_dir, platform::default_snapshot_dir());
        assert!(cfg.trust.is_empty());
        assert!(cfg.allow_unsigned);
    }

    #[test]
    fn trust_root_parses_multiple_entries() {
        let hex64 = "0".repeat(64);
        let raw = format!("k1={hex64},k2={hex64}");
        let vars = m(&[
            ("WASMOS_MANIFEST_URL", "https://ex/m.json"),
            ("WASMOS_CAS_ORIGIN", "https://cas"),
            ("WASMOS_TRUST_KID", raw.as_str()),
        ]);
        let cfg = NodeConfig::from_map(&vars).unwrap();
        assert_eq!(cfg.trust.len(), 2);
        assert_eq!(cfg.trust[0].0, "k1");
        assert_eq!(cfg.trust[1].0, "k2");
        assert_eq!(cfg.trust[0].1, [0u8; 32]);
    }

    #[test]
    fn trust_root_rejects_malformed() {
        let vars = m(&[
            ("WASMOS_MANIFEST_URL", "https://ex/m.json"),
            ("WASMOS_CAS_ORIGIN", "https://cas"),
            ("WASMOS_TRUST_KID", "no-equals"),
        ]);
        assert!(matches!(
            NodeConfig::from_map(&vars),
            Err(ConfigError::TrustFormat { .. })
        ));
    }

    #[test]
    fn trust_root_rejects_bad_length() {
        // 62 hex chars => 31 bytes, one short of Ed25519.
        let hex62 = "0".repeat(62);
        let vars = m(&[
            ("WASMOS_MANIFEST_URL", "https://ex/m.json"),
            ("WASMOS_CAS_ORIGIN", "https://cas"),
            ("WASMOS_TRUST_KID", format!("k1={hex62}").as_str()),
        ]);
        assert!(matches!(
            NodeConfig::from_map(&vars),
            Err(ConfigError::TrustLength { actual: 31, .. })
        ));
    }

    #[test]
    fn bool_parser_accepts_common_forms() {
        assert!(!parse_bool(None).unwrap());
        assert!(!parse_bool(Some(&"0".to_string())).unwrap());
        assert!(!parse_bool(Some(&"false".to_string())).unwrap());
        assert!(!parse_bool(Some(&"NO".to_string())).unwrap());
        assert!(parse_bool(Some(&"1".to_string())).unwrap());
        assert!(parse_bool(Some(&"true".to_string())).unwrap());
        assert!(parse_bool(Some(&"YES".to_string())).unwrap());
        assert!(matches!(
            parse_bool(Some(&"maybe".to_string())),
            Err(ConfigError::Boolean { .. })
        ));
    }

    #[test]
    fn into_boot_config_maps_every_field() {
        let vars = m(&[
            ("WASMOS_MANIFEST_URL", "https://ex/m.json"),
            ("WASMOS_CAS_ORIGIN", "https://cas.example.test"),
            ("WASMOS_CACHE_DIR", "/state/cas"),
            ("WASMOS_SNAPSHOT_DIR", "/state/snap"),
            ("WASMOS_ALLOW_UNSIGNED", "true"),
            ("WASMOS_SIGNATURE_URL", "https://ex/other.sig"),
        ]);
        let cfg = NodeConfig::from_map(&vars).unwrap();
        let bc = cfg.into_boot_config();
        assert_eq!(bc.manifest_url, "https://ex/m.json");
        assert_eq!(bc.cas_origin, "https://cas.example.test");
        assert_eq!(
            bc.cache_dir.as_deref(),
            Some(PathBuf::from("/state/cas").as_path())
        );
        assert_eq!(
            bc.snapshot_dir.as_deref(),
            Some(PathBuf::from("/state/snap").as_path())
        );
        assert!(bc.allow_unsigned);
        assert_eq!(bc.signature_url.as_deref(), Some("https://ex/other.sig"));
    }
}
