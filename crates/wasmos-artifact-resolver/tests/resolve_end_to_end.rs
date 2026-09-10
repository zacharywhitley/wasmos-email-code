//! End-to-end test: parse a manifest, populate a MemoryCache with
//! the bytes it references, resolve the manifest through the cache.
//!
//! Also confirms that a manifest with a missing digest surfaces
//! `FetchFailed` naming the specific digest.

use wasmos_artifact_cache::{Digest, MemoryCache};
use wasmos_artifact_resolver::{resolve_manifest, ResolveError};
use wasmos_manifest_codec::parse;

const MANIFEST_TEMPLATE: &str = r#"{
    "control-plane": { "digest": "$CP" },
    "controller":    { "digest": "$CTL" },
    "target":        { "digest": "$TG" }
}"#;

fn substitute(cp: &str, ctl: &str, tg: &str) -> String {
    MANIFEST_TEMPLATE
        .replace("$CP", cp)
        .replace("$CTL", ctl)
        .replace("$TG", tg)
}

#[test]
fn resolves_all_three_required_refs() {
    let cp_bytes = b"control-plane bytes".to_vec();
    let ctl_bytes = b"controller bytes".to_vec();
    let tg_bytes = b"target bytes".to_vec();

    let cp_digest = Digest::blake3_of(&cp_bytes);
    let ctl_digest = Digest::blake3_of(&ctl_bytes);
    let tg_digest = Digest::blake3_of(&tg_bytes);

    let cache = MemoryCache::new();
    cache.put(&cp_digest, cp_bytes.clone()).unwrap();
    cache.put(&ctl_digest, ctl_bytes.clone()).unwrap();
    cache.put(&tg_digest, tg_bytes.clone()).unwrap();

    let manifest_json = substitute(
        &cp_digest.to_string_form(),
        &ctl_digest.to_string_form(),
        &tg_digest.to_string_form(),
    );
    let manifest = parse(manifest_json.as_bytes()).unwrap();

    let resolved = resolve_manifest(&manifest, &cache).unwrap();
    assert_eq!(resolved.len(), 3);
    assert_eq!(resolved[&cp_digest.to_string_form()], cp_bytes);
    assert_eq!(resolved[&ctl_digest.to_string_form()], ctl_bytes);
    assert_eq!(resolved[&tg_digest.to_string_form()], tg_bytes);
}

#[test]
fn missing_digest_reports_which_one() {
    let cp_bytes = b"present".to_vec();
    let cp_digest = Digest::blake3_of(&cp_bytes);
    let cache = MemoryCache::new();
    cache.put(&cp_digest, cp_bytes).unwrap();

    // controller and target are not in the cache.
    let manifest_json = substitute(
        &cp_digest.to_string_form(),
        "blake3:0000000000000000000000000000000000000000000000000000000000000000",
        "blake3:1111111111111111111111111111111111111111111111111111111111111111",
    );
    let manifest = parse(manifest_json.as_bytes()).unwrap();

    let err = resolve_manifest(&manifest, &cache).unwrap_err();
    match err {
        ResolveError::FetchFailed { digest, .. } => {
            // Walk order: control-plane, controller, target.
            // control-plane is present, so the first miss is the controller.
            assert_eq!(
                digest,
                "blake3:0000000000000000000000000000000000000000000000000000000000000000"
            );
        }
        other @ ResolveError::InvalidDigest { .. } => {
            panic!("expected FetchFailed, got {other:?}")
        }
    }
}

#[test]
fn malformed_digest_reports_which_one() {
    let manifest_json = substitute("blake3:not-hex", "blake3:aa", "blake3:bb");
    // parse() itself accepts this — codec doesn't validate digest form.
    let manifest = parse(manifest_json.as_bytes()).unwrap();

    let cache = MemoryCache::new();
    let err = resolve_manifest(&manifest, &cache).unwrap_err();
    match err {
        ResolveError::InvalidDigest { digest, .. } => {
            assert_eq!(digest, "blake3:not-hex");
        }
        other @ ResolveError::FetchFailed { .. } => {
            panic!("expected InvalidDigest, got {other:?}")
        }
    }
}
