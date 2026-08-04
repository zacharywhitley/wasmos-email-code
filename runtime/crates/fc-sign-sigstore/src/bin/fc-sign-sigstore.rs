//! `fc-sign-sigstore` — sign a FortuneCookie manifest with an
//! ephemeral key attested by a Fulcio-issued cert and (optionally)
//! anchored in a Rekor transparency log.
//!
//! Reads a canonical CBOR manifest (the exact bytes
//! [`fc_manifest::Manifest::write`] produces), signs it, and writes a
//! well-framed `.fc` envelope. Callers who work in JSON should use
//! `fc issue --output-manifest-only <PATH>` or a small Rust program
//! to emit canonical CBOR first — this tool has one job.
//!
//! Exit codes follow the sysexits.h convention already used by
//! `fc-cli`: 0 success, 64 usage / framing error, 65 config error,
//! 74 I/O, 76 protocol (Fulcio/Rekor) error.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use clap::Parser;
use fc_artifact::Envelope;
use fc_manifest::Manifest;
use fc_sign_sigstore::{FulcioClient, RekorClient, SigstoreSigner};

const EXIT_OK: u8 = 0;
const EXIT_USAGE: u8 = 64;
const EXIT_CONFIG: u8 = 65;
const EXIT_IO: u8 = 74;
const EXIT_PROTOCOL: u8 = 76;

/// Sign a canonical CBOR FortuneCookie manifest with sigstore.
#[derive(Debug, Parser)]
#[command(name = "fc-sign-sigstore", version)]
struct Args {
    /// Path to the canonical CBOR manifest, or `-` for stdin.
    #[arg(long, value_name = "PATH")]
    manifest: PathBuf,

    /// Path where the signed `.fc` envelope is written. `-` for stdout.
    #[arg(long, value_name = "PATH")]
    output: PathBuf,

    /// Fulcio base URL.
    #[arg(long, default_value = "https://fulcio.sigstore.dev")]
    fulcio_url: String,

    /// Rekor base URL. Ignored when `--no-rekor` is set.
    #[arg(long, default_value = "https://rekor.sigstore.dev")]
    rekor_url: String,

    /// Skip Rekor submission — the resulting envelope carries only
    /// `x5chain` evidence (no transparency-log anchor).
    #[arg(long, default_value_t = false)]
    no_rekor: bool,

    /// OIDC identity token. If omitted, reads `OIDC_TOKEN` from the
    /// environment.
    #[arg(long, value_name = "JWT")]
    oidc_token: Option<String>,

    /// OIDC subject (JWT `sub` claim). If omitted, decoded from the
    /// token's middle segment.
    #[arg(long, value_name = "SUBJECT")]
    oidc_subject: Option<String>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::from(EXIT_OK),
        Err(e) => {
            eprintln!("fc-sign-sigstore: {e}");
            ExitCode::from(e.exit_code())
        }
    }
}

#[derive(Debug)]
enum CliError {
    Usage(String),
    Config(String),
    Io(String),
    Protocol(String),
}

impl CliError {
    fn exit_code(&self) -> u8 {
        match self {
            Self::Usage(_) => EXIT_USAGE,
            Self::Config(_) => EXIT_CONFIG,
            Self::Io(_) => EXIT_IO,
            Self::Protocol(_) => EXIT_PROTOCOL,
        }
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Usage(s) | Self::Config(s) | Self::Io(s) | Self::Protocol(s) => {
                write!(f, "{s}")
            }
        }
    }
}

fn run() -> Result<(), CliError> {
    let args = Args::parse();

    // Resolve credentials.
    let oidc_token = args
        .oidc_token
        .or_else(|| std::env::var("OIDC_TOKEN").ok())
        .ok_or_else(|| {
            CliError::Config(
                "no OIDC token: pass --oidc-token or set OIDC_TOKEN".to_string(),
            )
        })?;

    let oidc_subject = match args.oidc_subject {
        Some(s) => s,
        None => extract_jwt_subject(&oidc_token)?,
    };

    // Read the canonical CBOR manifest.
    let manifest_bytes = read_input(&args.manifest)?;
    let manifest = Manifest::parse_canonical(&manifest_bytes)
        .map_err(|e| CliError::Usage(format!("manifest is not canonical CBOR: {e}")))?;

    // Bootstrap the signer (network calls happen here).
    let fulcio = FulcioClient::new(&args.fulcio_url);
    let rekor = if args.no_rekor {
        None
    } else {
        Some(RekorClient::new(&args.rekor_url))
    };

    let signer = SigstoreSigner::new(fulcio, rekor, &oidc_token, &oidc_subject, &manifest_bytes)
        .map_err(|e| CliError::Protocol(format!("sigstore bootstrap failed: {e}")))?;

    // Issue the envelope. The CLI does not accept embedded
    // components — a manifest that references embedded components
    // must be signed via the library path where the bag can be
    // supplied explicitly.
    let bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    let envelope = fc_issuer::issue(&manifest, &bag, &signer).map_err(|e| {
        if matches!(e, fc_issuer::IssuerError::MissingEmbeddedComponent(_)) {
            CliError::Usage(format!(
                "manifest references embedded components; use the library API to supply them: {e}"
            ))
        } else {
            CliError::Protocol(format!("issue: {e}"))
        }
    })?;

    write_output(&args.output, &envelope)?;

    // Round-trip check — a good envelope must reparse.
    if Envelope::parse(&envelope).is_err() {
        return Err(CliError::Protocol(
            "internal: produced envelope failed reparse".to_string(),
        ));
    }

    eprintln!(
        "fc-sign-sigstore: signed {} bytes, evidence={}{}",
        envelope.len(),
        "x5chain",
        if args.no_rekor { "" } else { "+rekor-inclusion" },
    );
    Ok(())
}

fn read_input(path: &PathBuf) -> Result<Vec<u8>, CliError> {
    if path.as_os_str() == "-" {
        let mut buf = Vec::with_capacity(4096);
        io::stdin()
            .read_to_end(&mut buf)
            .map_err(|e| CliError::Io(format!("read stdin: {e}")))?;
        Ok(buf)
    } else {
        fs::read(path).map_err(|e| CliError::Io(format!("read {}: {e}", path.display())))
    }
}

fn write_output(path: &PathBuf, bytes: &[u8]) -> Result<(), CliError> {
    if path.as_os_str() == "-" {
        io::stdout()
            .write_all(bytes)
            .map_err(|e| CliError::Io(format!("write stdout: {e}")))
    } else {
        fs::write(path, bytes)
            .map_err(|e| CliError::Io(format!("write {}: {e}", path.display())))
    }
}

/// Extract the `sub` claim from a JWT without verifying the
/// signature. Fulcio itself does the signature verification against
/// its trusted OIDC issuers; this CLI only needs the string.
fn extract_jwt_subject(token: &str) -> Result<String, CliError> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(CliError::Config(
            "OIDC token is not a JWT (expected three '.'-separated segments)".to_string(),
        ));
    }
    let payload = URL_SAFE_NO_PAD
        .decode(parts[1])
        .map_err(|e| CliError::Config(format!("JWT payload base64: {e}")))?;
    let claims: serde_json::Value = serde_json::from_slice(&payload)
        .map_err(|e| CliError::Config(format!("JWT payload JSON: {e}")))?;
    claims
        .get("sub")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| {
            CliError::Config(
                "JWT payload does not contain a string `sub` claim".to_string(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_jwt(payload: &str) -> String {
        let header = URL_SAFE_NO_PAD.encode(b"{\"alg\":\"RS256\"}");
        let body = URL_SAFE_NO_PAD.encode(payload.as_bytes());
        let sig = URL_SAFE_NO_PAD.encode(b"fake-sig");
        format!("{header}.{body}.{sig}")
    }

    #[test]
    fn extract_jwt_subject_reads_sub_claim() {
        let jwt = make_jwt(r#"{"sub":"user@example.com","aud":"sigstore"}"#);
        assert_eq!(
            extract_jwt_subject(&jwt).expect("sub"),
            "user@example.com"
        );
    }

    #[test]
    fn extract_jwt_subject_rejects_missing_sub() {
        let jwt = make_jwt(r#"{"aud":"sigstore"}"#);
        let err = extract_jwt_subject(&jwt).unwrap_err();
        assert!(matches!(err, CliError::Config(_)));
    }

    #[test]
    fn extract_jwt_subject_rejects_non_jwt() {
        let err = extract_jwt_subject("not-a-jwt").unwrap_err();
        assert!(matches!(err, CliError::Config(_)));
    }
}
