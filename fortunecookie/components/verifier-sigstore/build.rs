//! Build-time trust-config baker for verifier-sigstore.
//!
//! FC-0004 gives constraint components no ambient config surface, so
//! the sigstore verifier's trust roots (Fulcio CA, Rekor log-ID
//! allowlist, OIDC identity allowlist) are compiled in via `const`
//! generation. A deployer configures this component by:
//!
//! 1. Setting one or more of the three environment variables below.
//! 2. Running `cargo component build --release`.
//! 3. Shipping the resulting `.wasm`.
//!
//! Rebuilding with different config yields a different content-
//! addressed digest, which FC-0002 integrity checks catch at load
//! time — "which policy is running?" reduces to "what component
//! digest?" (same pattern as the fc-opa-bridge Rego embedding).
//!
//! # Environment variables
//!
//! - `FC_SIGSTORE_FULCIO_ROOT_PEM_PATH` — path to a PEM file holding
//!   the Fulcio root certificate. If unset, the fingerprint check
//!   in src/lib.rs is skipped and `FULCIO_ROOT_DER_SHA256` is empty.
//! - `FC_SIGSTORE_REKOR_LOG_IDS` — comma-separated hex log IDs the
//!   verifier will accept in `rekor-inclusion` evidence. Blank means
//!   "no Rekor logs are trusted"; a signature carrying a `rekor-
//!   inclusion` entry will then fail this check.
//! - `FC_SIGSTORE_OIDC_ALLOWLIST_PATH` — path to a text file, one
//!   `<issuer>|<subject>` pair per line, `#` for comment lines.
//!   Blank means "no OIDC identities are trusted"; every sigstore-
//!   evidenced signature will then fail the allowlist check.
//!
//! # Unconfigured build
//!
//! With no env vars set the generated `config.rs` produces three
//! empty tables. The verifier's runtime behaviour in that state is:
//!
//! - No sigstore evidence in any signature → `abstain` (this
//!   component does not apply).
//! - Any signature carrying `x5chain` evidence → `deny` (the
//!   verifier was rebuilt without trust roots, so no allowlist can
//!   match — fail closed).
//!
//! This lets the unconfigured build compile and pass its own
//! native-target tests without forcing a deployer to configure
//! trust roots before their first successful build.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    // Re-run the build script when any input the generated config
    // depends on changes. cargo's default is to re-run whenever the
    // package's Cargo.toml or build.rs change; we widen that to the
    // three env vars + the files they might point at.
    println!("cargo:rerun-if-env-changed=FC_SIGSTORE_FULCIO_ROOT_PEM_PATH");
    println!("cargo:rerun-if-env-changed=FC_SIGSTORE_REKOR_LOG_IDS");
    println!("cargo:rerun-if-env-changed=FC_SIGSTORE_OIDC_ALLOWLIST_PATH");
    println!("cargo:rerun-if-env-changed=FC_SIGSTORE_CLOCK_SKEW_SECS");

    let fulcio_pem_path = env::var("FC_SIGSTORE_FULCIO_ROOT_PEM_PATH").ok();
    let rekor_log_ids_env = env::var("FC_SIGSTORE_REKOR_LOG_IDS").unwrap_or_default();
    let oidc_path = env::var("FC_SIGSTORE_OIDC_ALLOWLIST_PATH").ok();
    // Clock skew tolerance for the Fulcio-cert validity window check.
    // Default 0 (strict): Rekor's integratedTime MUST fall inside
    // [NotBefore, NotAfter]. Operators tolerating clock drift between
    // the signer and Rekor can widen this; typical values are 30-300.
    let clock_skew_secs: i64 = env::var("FC_SIGSTORE_CLOCK_SKEW_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    // ─── Fulcio root ────────────────────────────────────────────────
    //
    // We stash two things: the raw DER bytes of the root cert (a
    // `&[u8]` const) and its SHA-256 fingerprint over the raw DER
    // (an `Option<[u8; 32]>` const). The runtime code in src/lib.rs
    // uses the fingerprint for the stub "leaf issuer's SPKI matches
    // the root's SPKI fingerprint" check; a full follow-up X.509
    // path validator would consume the DER blob directly.
    let (fulcio_root_der, fulcio_root_sha256) = match fulcio_pem_path {
        Some(path) => {
            println!("cargo:rerun-if-changed={path}");
            let pem_bytes = fs::read(&path).unwrap_or_else(|e| {
                panic!("FC_SIGSTORE_FULCIO_ROOT_PEM_PATH={path:?}: {e}")
            });
            let (der, sha) = parse_fulcio_root_pem(&pem_bytes)
                .unwrap_or_else(|e| {
                    panic!("failed to parse Fulcio root PEM at {path:?}: {e}")
                });
            (Some(der), Some(sha))
        }
        None => (None, None),
    };

    // ─── Rekor log IDs ──────────────────────────────────────────────
    //
    // Emitted as a `&[&str]` of lower-case hex log IDs. Comparison in
    // src/lib.rs normalises the runtime-provided value to lowercase
    // before checking.
    let rekor_log_ids: Vec<String> = rekor_log_ids_env
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect();

    // ─── OIDC identity allowlist ────────────────────────────────────
    //
    // Emitted as a `&[(&str, &str)]` — a slice of (issuer, subject)
    // string pairs. Comparison is exact-string equality. A follow-up
    // could add regex support, but exact match is enough to
    // demonstrate the shape and keeps the compile-time surface small.
    let oidc_allowlist: Vec<(String, String)> = match oidc_path {
        Some(path) => {
            println!("cargo:rerun-if-changed={path}");
            let text = fs::read_to_string(&path).unwrap_or_else(|e| {
                panic!("FC_SIGSTORE_OIDC_ALLOWLIST_PATH={path:?}: {e}")
            });
            parse_oidc_allowlist(&text).unwrap_or_else(|e| {
                panic!("failed to parse OIDC allowlist at {path:?}: {e}")
            })
        }
        None => Vec::new(),
    };

    // ─── Emit config.rs ─────────────────────────────────────────────
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let dest = out_dir.join("config.rs");
    let content = render_config_rs(
        fulcio_root_der.as_deref(),
        fulcio_root_sha256.as_ref(),
        &rekor_log_ids,
        &oidc_allowlist,
        clock_skew_secs,
    );
    fs::write(&dest, content)
        .unwrap_or_else(|e| panic!("write {dest:?}: {e}"));
}

/// Parse a PEM-encoded Fulcio root certificate. Returns the raw DER
/// bytes and the SHA-256 fingerprint over that DER.
fn parse_fulcio_root_pem(pem_bytes: &[u8]) -> Result<(Vec<u8>, [u8; 32]), String> {
    // Minimal PEM decoder inlined to avoid a build-only dependency
    // on the `pem` crate — Fulcio roots are well-formed PEM with a
    // single `CERTIFICATE` block, so we only need to strip the
    // BEGIN/END markers and base64-decode the middle.
    let text = std::str::from_utf8(pem_bytes)
        .map_err(|e| format!("PEM is not UTF-8: {e}"))?;
    let mut base64_body = String::new();
    let mut inside = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "-----BEGIN CERTIFICATE-----" {
            inside = true;
            continue;
        }
        if trimmed == "-----END CERTIFICATE-----" {
            // First cert only — subsequent CERTIFICATE blocks in a
            // multi-block PEM (rare for a single root) are ignored.
            break;
        }
        if inside && !trimmed.is_empty() {
            base64_body.push_str(trimmed);
        }
    }
    if base64_body.is_empty() {
        return Err("no CERTIFICATE block found".to_string());
    }
    let der = base64_decode(&base64_body)
        .map_err(|e| format!("base64 decode: {e}"))?;

    // SHA-256 over the DER. We can't use the sha2 crate from a build
    // script without adding it to [build-dependencies], and this is
    // a one-shot fingerprint — a tiny hand-rolled loop avoids the
    // build-dep cost. However, the sha2 crate is a natural fit; add
    // it if this ever needs to hash more than one cert.
    let sha = sha256(&der);
    Ok((der, sha))
}

/// Parse an OIDC allowlist file. Each non-blank, non-comment line is
/// `<issuer>|<subject>`. Whitespace around the fields is stripped.
fn parse_oidc_allowlist(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((issuer, subject)) = trimmed.split_once('|') else {
            return Err(format!(
                "line {}: expected `<issuer>|<subject>`, got {trimmed:?}",
                i + 1
            ));
        };
        out.push((issuer.trim().to_string(), subject.trim().to_string()));
    }
    Ok(out)
}

fn render_config_rs(
    fulcio_root_der: Option<&[u8]>,
    fulcio_root_sha256: Option<&[u8; 32]>,
    rekor_log_ids: &[String],
    oidc_allowlist: &[(String, String)],
    clock_skew_secs: i64,
) -> String {
    let mut s = String::new();
    s.push_str("// Generated by build.rs from FC_SIGSTORE_* env vars. DO NOT EDIT.\n\n");

    // Fulcio root DER — Option<&[u8]>. If unset, both stay `None`.
    match fulcio_root_der {
        Some(der) => {
            s.push_str("pub const FULCIO_ROOT_DER: Option<&[u8]> = Some(&[");
            for byte in der {
                s.push_str(&format!("0x{byte:02x},"));
            }
            s.push_str("]);\n");
        }
        None => s.push_str("pub const FULCIO_ROOT_DER: Option<&[u8]> = None;\n"),
    }
    match fulcio_root_sha256 {
        Some(sha) => {
            s.push_str("pub const FULCIO_ROOT_DER_SHA256: Option<[u8; 32]> = Some([");
            for byte in sha {
                s.push_str(&format!("0x{byte:02x},"));
            }
            s.push_str("]);\n");
        }
        None => s.push_str(
            "pub const FULCIO_ROOT_DER_SHA256: Option<[u8; 32]> = None;\n",
        ),
    }

    // Rekor log IDs — &[&str] of lower-case hex.
    s.push_str("pub const REKOR_TRUSTED_LOG_IDS: &[&str] = &[");
    for id in rekor_log_ids {
        s.push_str(&format!("{:?},", id));
    }
    s.push_str("];\n");

    // OIDC allowlist — &[(&str, &str)].
    s.push_str("pub const OIDC_ALLOWLIST: &[(&str, &str)] = &[");
    for (issuer, subject) in oidc_allowlist {
        s.push_str(&format!("({:?},{:?}),", issuer, subject));
    }
    s.push_str("];\n");

    // Clock skew tolerance for the Fulcio-cert validity window
    // check (seconds).
    s.push_str(&format!(
        "pub const CLOCK_SKEW_SECS: i64 = {clock_skew_secs};\n"
    ));

    s
}

// ---- tiny inline base64 + sha256 to avoid build-time deps -----------
//
// Both are single-use here (one Fulcio root per build). Adding
// `[build-dependencies]` would balloon the build closure for what is
// essentially a config decode. If verifier-sigstore ever grows to
// bake in multiple roots or a larger cryptographic surface at build
// time, promote these to real crates.

fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    const TABLE: &[u8; 128] = {
        // Build a lookup table that maps ASCII to the 6-bit base64
        // value, or 0xFF for characters that aren't part of the
        // alphabet. `=` is 0xFE (padding sentinel).
        let mut t = [0xFFu8; 128];
        let alpha = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut i = 0;
        while i < alpha.len() {
            t[alpha[i] as usize] = i as u8;
            i += 1;
        }
        t[b'=' as usize] = 0xFE;
        &{ t }
    };

    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.len() % 4 != 0 {
        return Err(format!("base64 length {} is not a multiple of 4", clean.len()));
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks(4) {
        let a = TABLE.get(chunk[0] as usize).copied().unwrap_or(0xFF);
        let b = TABLE.get(chunk[1] as usize).copied().unwrap_or(0xFF);
        let c = TABLE.get(chunk[2] as usize).copied().unwrap_or(0xFF);
        let d = TABLE.get(chunk[3] as usize).copied().unwrap_or(0xFF);
        if a == 0xFF || b == 0xFF {
            return Err("invalid base64 char in first-pair".to_string());
        }
        let a = a as u32;
        let b = b as u32;
        out.push(((a << 2) | (b >> 4)) as u8);
        if c == 0xFE {
            // "xx==" — one output byte.
            break;
        }
        if c == 0xFF {
            return Err("invalid base64 char in third position".to_string());
        }
        let c = c as u32;
        out.push((((b & 0xF) << 4) | (c >> 2)) as u8);
        if d == 0xFE {
            // "xxx=" — two output bytes.
            break;
        }
        if d == 0xFF {
            return Err("invalid base64 char in fourth position".to_string());
        }
        let d = d as u32;
        out.push((((c & 0x3) << 6) | d) as u8);
    }
    Ok(out)
}

/// SHA-256 over `data`. Hand-rolled per FIPS 180-4 §6.2 so the build
/// script has no dependency footprint. Only used for the Fulcio-root
/// fingerprint at build time.
fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1,
        0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
        0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
        0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
        0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
        0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut a = h[0];
        let mut b = h[1];
        let mut c = h[2];
        let mut d = h[3];
        let mut e = h[4];
        let mut f = h[5];
        let mut g = h[6];
        let mut hh = h[7];
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}
