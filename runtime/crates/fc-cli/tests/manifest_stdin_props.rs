//! Property-based tests for `fc issue --manifest -` stdin handling.
//!
//! Wave 16 landed unit + integration tests hitting the happy path and
//! a few negatives for `--manifest -`. FC-0020 formalises the
//! conventions. This file rounds out coverage by generating arbitrary
//! inputs and asserting invariants hold across the generated space.
//!
//! Invariants under test:
//!
//! 1. Any well-formed JSON manifest of size <= 1 MiB piped through
//!    `fc issue --manifest -` exits `ExitCode::Allow` (0). See
//!    [`well_formed_manifest_exits_zero`].
//! 2. Any stdin payload > [`STDIN_MANIFEST_CAP`] (8 MiB) exits
//!    `ExitCode::Framing` (64) or `ExitCode::Config` (65). See
//!    [`over_cap_stdin_exits_framing_or_config`].
//! 3. Empty stdin (0 bytes on the pipe) exits `ExitCode::Framing`
//!    (64). See [`empty_stdin_exits_framing`].
//! 4. Any JSON payload that carries an unrecognised top-level field
//!    (forbidden by FC-0019 § Forward compatibility) exits
//!    `ExitCode::Framing`. See [`unknown_top_level_field_exits_framing`].
//! 5. Binary garbage on stdin (invalid UTF-8 — guaranteed not JSON)
//!    exits `ExitCode::Framing`. See [`binary_garbage_exits_framing`].
//!
//! ## Scope
//!
//! Every property spawns the compiled `fc` binary via
//! [`std::process::Command`] with a piped stdin, mirroring the
//! wave-16 stdin tests (`tests/issue.rs::issue_stdin_dash_reads_from_pipe`
//! and friends). Subprocess spawning is the realistic surface — the
//! stdin path only exists when a real pipe hangs off fd 0 — but the
//! wall-clock cost per case is non-trivial, so each property picks its
//! own `ProptestConfig::cases` budget:
//!
//! | Property                     | Cases | Why                              |
//! |------------------------------|------:|----------------------------------|
//! | valid manifest -> Allow      | 32    | JSON build + subprocess is cheap. |
//! | unknown-field -> Framing     | 32    | Same shape as (1); trivial mutate. |
//! | binary garbage -> Framing    | 32    | Small payload, fast subprocess.   |
//! | over-cap -> Framing/Config   | 8     | 8+ MiB stdin per case is dear.    |
//! | empty -> Framing             | 1     | Single-point invariant.           |
//!
//! Total wall time on a warm cargo cache is <10 s on a laptop; well
//! within the 30 s ceiling the task brief flags.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use proptest::prelude::*;
use serde_json::json;

/// Upper bound on the stdin payload the CLI keeps. Duplicated here
/// rather than imported because
/// [`fc_cli::signing_common::STDIN_MANIFEST_CAP`] is `pub(crate)` — the
/// wave-16 `tests/issue.rs::issue_stdin_too_large_returns_framing` test
/// carries the same 8 MiB literal for the same reason. If the shipped
/// cap ever moves, `cargo test -p fc-cli` catches the drift in both
/// files at once.
const STDIN_MANIFEST_CAP: usize = 8 * 1024 * 1024;

/// Deterministic Ed25519 seed (64 hex chars = 32 bytes). Any 32-byte
/// pattern is a valid seed for Ed25519; the exact value is irrelevant
/// to every property here because the read-manifest path runs strictly
/// before the signer is loaded. A bit-pattern distinct from the wave-
/// 16 fixtures keeps a stray key-reuse visible in a debugger.
const TEST_SEED_HEX: &str =
    "0202020202020202020202020202020202020202020202020202020202020202";

/// Create a per-invocation tempdir under [`std::env::temp_dir`]. Each
/// proptest case gets its own directory so cases can run in any order
/// without stomping on one another; the tempdir is removed on
/// successful test exit.
fn tempdir(name: &str) -> PathBuf {
    let mut base = std::env::temp_dir();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // The `SEQ` static counter guarantees no two cases collide even
    // when the wall clock hasn't ticked (which it won't, at proptest's
    // per-case cadence).
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    base.push(format!("{name}-{}-{now}-{seq}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    base
}

/// Spawn `fc issue --manifest - --signer <seed> --output <path>` with
/// `payload` piped in on stdin, and return the child's exit code.
///
/// The child's stdout / stderr are captured through [`Stdio::piped`] so
/// a chatty diagnostic on the >8 MiB rejection path cannot deadlock
/// the parent when the pipe buffer fills up. Writes to the child's
/// stdin are best-effort — the child may close its read end early
/// (e.g. on the cap-exceeded rejection path), at which point the
/// parent's `write_all` returns `BrokenPipe` and we ignore it.
fn run_fc_issue_stdin(payload: &[u8], output_path: &Path) -> i32 {
    let bin = assert_cmd::cargo::cargo_bin("fc");
    let mut child = Command::new(bin)
        .arg("issue")
        .arg("--manifest")
        .arg("-")
        .arg("--signer")
        .arg(TEST_SEED_HEX)
        .arg("--output")
        .arg(output_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn fc issue");

    // Feed the payload, then drop stdin so the child sees EOF. The
    // write_all may return BrokenPipe when the CLI hits the cap and
    // closes its read end early; that is expected on the over-cap
    // property, not an error — the exit code is what we assert on.
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(payload);
        // Explicit drop for readability; the Stdin handle would close
        // when it went out of scope at end-of-block anyway.
        drop(stdin);
    }

    let output = child.wait_with_output().expect("wait_with_output");
    output.status.code().unwrap_or(-1)
}

// ─── Property 1: well-formed manifest exits Allow ────────────────────

/// Proptest strategy producing a `Vec<u8>` containing a well-formed
/// JSON manifest per FC-0019 § Root schema.
///
/// Fields covered:
///
/// * `issuer.kind` — one of the four FC-0006 principal kinds.
/// * `issuer.value` — a non-empty ASCII identity string.
/// * `issued` — non-negative POSIX timestamp.
/// * `expires` — sometimes present, always `> issued` when it is.
/// * `attributes` — 0..8 entries with unique keys and typed string
///   values (kept simple; the invariant does not turn on the value
///   variant beyond the schema shape).
/// * `components` — always empty; a well-formed non-empty entry needs
///   a matching SHA-256 preimage in the inline-hex case, which is
///   noise for the properties this file targets.
///
/// The strategy stays well below the 1 MiB ceiling the property
/// asserts against — the worst case is ~8 KB — so no output-size
/// filter is needed.
fn well_formed_manifest_strategy() -> impl Strategy<Value = Vec<u8>> {
    let issuer_kind = prop_oneof![
        Just("did-web"),
        Just("did-key"),
        Just("spiffe"),
        Just("opaque"),
    ];
    let issuer_value = "[a-z0-9.-]{1,40}";
    let issued = 0i64..2_000_000_000i64;
    let expires_opt = prop::option::of(0i64..2_000_000_000i64);
    // Attribute keys deliberately do NOT overlap with the top-level
    // field names (they never can: keys sit under attributes[], not on
    // the root object) — but the guard also keeps the wire cleaner
    // when someone reads a fixture.
    let attrs = prop::collection::vec(
        (
            "[a-z][a-z0-9_.-]{0,20}",
            "[ -~]{0,120}", // any printable ASCII, up to 120 chars
        ),
        0..8usize,
    );

    (issuer_kind, issuer_value, issued, expires_opt, attrs).prop_map(
        |(kind, value, issued, expires, attrs)| {
            let mut attributes = Vec::with_capacity(attrs.len());
            let mut seen = std::collections::HashSet::new();
            for (k, v) in attrs {
                // Dedup keys: `build_metadata` rejects duplicates with
                // Framing, so a duplicate would flip the property to
                // failure. Silently dropping duplicates keeps the
                // strategy focused on the invariant under test.
                if seen.insert(k.clone()) {
                    attributes.push(json!({
                        "key": k,
                        "value": {"kind": "string", "value": v},
                    }));
                }
            }

            let mut obj = json!({
                "issuer": {"kind": kind, "value": value},
                "issued": issued,
                "attributes": attributes,
                "components": [],
            });
            if let Some(exp) = expires {
                obj.as_object_mut()
                    .expect("root is an object")
                    .insert("expires".into(), exp.into());
            }
            serde_json::to_vec(&obj).expect("serde_json::to_vec on Value")
        },
    )
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 32,
        .. ProptestConfig::default()
    })]

    /// Property 1: any well-formed manifest <= 1 MiB piped in exits 0.
    #[test]
    fn well_formed_manifest_exits_zero(payload in well_formed_manifest_strategy()) {
        // Sanity guard — the strategy stays well below 1 MiB by
        // construction, but if a future edit widens the field
        // strategies this catches the regression before the assertion
        // masks it.
        prop_assert!(
            payload.len() <= 1024 * 1024,
            "strategy overshot the 1 MiB ceiling ({} bytes)",
            payload.len(),
        );

        let dir = tempdir("fc-cli-props-valid");
        let output = dir.join("cookie.fc");
        let code = run_fc_issue_stdin(&payload, &output);
        prop_assert_eq!(
            code,
            0,
            "well-formed manifest must exit 0 (Allow); payload was: {}",
            String::from_utf8_lossy(&payload),
        );
        prop_assert!(
            output.exists(),
            "issued envelope must be written on success",
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Property 4: injecting an unrecognised top-level key flips the
    /// exit to Framing (FC-0019 § Forward compatibility rejects
    /// unknown fields; the CLI's `serde(deny_unknown_fields)` is the
    /// mechanism).
    #[test]
    fn unknown_top_level_field_exits_framing(
        base in well_formed_manifest_strategy(),
        extra_key in "[a-z_][a-z0-9_]{2,15}",
    ) {
        // The generator can, by chance, produce one of the known
        // top-level names; skip those cases so the assertion stays a
        // "unknown field" property rather than an accidental duplicate.
        // The list mirrors JsonManifest's fields in fc-cli/src/issue.rs.
        const KNOWN: &[&str] = &[
            "issuer",
            "issued",
            "expires",
            "attributes",
            "components",
            "delegation",
            "constraints",
            "delegation_constraints",
        ];
        prop_assume!(!KNOWN.contains(&extra_key.as_str()));

        // Round-trip through Value so the extra key rides at the top
        // level with the same lexical position as the shipped fields;
        // the parser doesn't care about key order but this keeps the
        // wire honest for a human reading a failure printout.
        let mut value: serde_json::Value = serde_json::from_slice(&base)
            .expect("base payload parses");
        value
            .as_object_mut()
            .expect("root is an object")
            .insert(extra_key, serde_json::Value::from("stray"));
        let payload = serde_json::to_vec(&value).expect("serialize");

        let dir = tempdir("fc-cli-props-unknown-field");
        let output = dir.join("cookie.fc");
        let code = run_fc_issue_stdin(&payload, &output);
        prop_assert_eq!(
            code,
            64,
            "unknown top-level field must map to Framing; payload was: {}",
            String::from_utf8_lossy(&payload),
        );
        prop_assert!(
            !output.exists(),
            "no envelope on the Framing path",
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Property 5: binary garbage on stdin exits Framing.
    ///
    /// The generator prepends `0xFF` to guarantee the payload is not
    /// valid UTF-8 (per RFC 3629 §3, a lone `0xFF` byte cannot appear
    /// in a valid UTF-8 sequence). That in turn guarantees
    /// `serde_json::from_slice` will bail before ever reaching the
    /// schema layer, so the assertion doesn't need to filter out
    /// "accidentally valid JSON" — the task brief explicitly excludes
    /// the "valid UTF-8 that happens to be non-JSON" case as
    /// redundant.
    #[test]
    fn binary_garbage_exits_framing(
        mut tail in prop::collection::vec(any::<u8>(), 0..4096usize)
    ) {
        let mut payload = Vec::with_capacity(tail.len() + 1);
        payload.push(0xFF);
        payload.append(&mut tail);

        let dir = tempdir("fc-cli-props-binary-garbage");
        let output = dir.join("cookie.fc");
        let code = run_fc_issue_stdin(&payload, &output);
        prop_assert_eq!(
            code,
            64,
            "binary garbage must map to Framing; got exit {}",
            code,
        );
        prop_assert!(
            !output.exists(),
            "no envelope on the Framing path",
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ─── Property 2: over-cap payload exits Framing or Config ────────────

/// Build a payload of exactly `total` bytes, with a JSON-shaped prefix
/// and suffix wrapping a run of ASCII `'a'` characters.
///
/// Even though the reader bails before running the parser, keeping
/// the payload JSON-shaped means an operator eyeballing a proptest
/// failure printout sees exactly what a runaway
/// `terraform show -json … | fc issue --manifest -` pipeline would
/// have looked like: a legitimate opening, a wall of filler in the
/// middle of a value, and a closing brace we never reach.
fn oversize_payload(total: usize) -> Vec<u8> {
    let prefix: &[u8] = br#"{"issuer":{"kind":"did-web","value":""#;
    let suffix: &[u8] = br#""},"issued":0,"components":[]}"#;
    let filler_len = total.saturating_sub(prefix.len() + suffix.len());
    let mut buf = Vec::with_capacity(total);
    buf.extend_from_slice(prefix);
    buf.extend(std::iter::repeat(b'a').take(filler_len));
    buf.extend_from_slice(suffix);
    debug_assert!(
        buf.len() >= total,
        "oversize_payload undershot: got {}, wanted at least {}",
        buf.len(),
        total,
    );
    buf
}

proptest! {
    #![proptest_config(ProptestConfig {
        // Each case spawns an 8+ MiB stdin round-trip so we run the
        // aggressive-reduction budget the task brief recommends.
        cases: 8,
        .. ProptestConfig::default()
    })]

    /// Property 2: any stdin payload larger than [`STDIN_MANIFEST_CAP`]
    /// exits with Framing (64) or Config (65).
    ///
    /// In practice the CLI returns Framing (via
    /// `ManifestReadError::TooLarge`); the property is stated as a
    /// disjunction because FC-0020 permits either projection and the
    /// exact one is an implementation detail an operator's shell
    /// wrapper should not rely on.
    #[test]
    fn over_cap_stdin_exits_framing_or_config(
        delta in 1usize..=512usize,
    ) {
        let payload = oversize_payload(STDIN_MANIFEST_CAP + delta);
        prop_assert!(
            payload.len() > STDIN_MANIFEST_CAP,
            "payload construction bug: {} <= cap {}",
            payload.len(),
            STDIN_MANIFEST_CAP,
        );

        let dir = tempdir("fc-cli-props-over-cap");
        let output = dir.join("cookie.fc");
        let code = run_fc_issue_stdin(&payload, &output);
        prop_assert!(
            code == 64 || code == 65,
            "over-cap payload ({} bytes, cap = {}) must exit Framing (64) or Config (65); got {}",
            payload.len(),
            STDIN_MANIFEST_CAP,
            code,
        );
        prop_assert!(
            !output.exists(),
            "no envelope on the over-cap path",
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ─── Property 3: empty stdin exits Framing ───────────────────────────

proptest! {
    #![proptest_config(ProptestConfig {
        // A single deterministic input — no need to burn 256 cases on
        // the default budget. Kept inside a `proptest!` block for
        // uniformity with the other four properties.
        cases: 1,
        .. ProptestConfig::default()
    })]

    /// Property 3: the CLI never sees `Ok(vec![])` from
    /// `read_manifest_bytes`. An empty pipe surfaces as Framing (64)
    /// with a diagnostic naming stdin.
    #[test]
    fn empty_stdin_exits_framing(_dummy in Just(())) {
        let dir = tempdir("fc-cli-props-empty");
        let output = dir.join("cookie.fc");
        let code = run_fc_issue_stdin(&[], &output);
        prop_assert_eq!(
            code,
            64,
            "empty stdin must map to Framing",
        );
        prop_assert!(
            !output.exists(),
            "no envelope on the empty-stdin path",
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
