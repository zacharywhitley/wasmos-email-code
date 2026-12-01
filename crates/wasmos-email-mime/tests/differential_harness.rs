//! Differential parser harness. Compares `MailParserFrontend` output
//! against Python stdlib `email` (BytesParser, policy=default) for
//! valid-implementation-variance tolerance (directive §26.2).
//!
//! Gated behind `--features differential` because it spawns
//! `python3 -I` as a subprocess. Not run in CI by default.

#![cfg(feature = "differential")]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use wasmos_email_mime::{
    MailParserFrontend, ParseMode, ParsedMessage, ParsedPartBody, Parser, ResourceLimits,
};

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("corpus")
}

fn parse_py_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("differential")
        .join("parse.py")
}

fn run_python(bytes: &[u8]) -> Value {
    let mut child = Command::new("python3")
        .arg("-I")
        .arg(parse_py_path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn python3");
    {
        use std::io::Write;
        let mut stdin = child.stdin.take().expect("stdin");
        stdin.write_all(bytes).expect("write stdin");
    }
    let out = child.wait_with_output().expect("wait python");
    assert!(out.status.success(), "python exited {}: {}",
        out.status, String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice::<Value>(&out.stdout).expect("python json")
}

/// Normalized common shape both sides reduce to.
#[derive(Debug, PartialEq, Eq)]
struct Normalized {
    headers: Vec<(String, String)>,
    parts: Vec<NormalizedPart>,
}

#[derive(Debug, PartialEq, Eq)]
struct NormalizedPart {
    kind: String,
    subtype: String,
    body: String,
}

fn normalize_rust(m: &ParsedMessage) -> Normalized {
    let mut headers: Vec<(String, String)> = m
        .headers
        .iter()
        .map(|h| {
            let name = h.name.to_ascii_lowercase();
            let value = if name == "content-type" {
                normalize_content_type(&h.value)
            } else {
                normalize_header_value(&h.value)
            };
            (name, value)
        })
        .collect();
    headers.sort();
    let mut parts = Vec::new();
    for p in &m.parts {
        let (kind, subtype, body) = match &p.body {
            ParsedPartBody::Text(t) => (
                "text".to_owned(),
                p.content_type
                    .as_ref()
                    .map(|(_, s)| s.clone())
                    .unwrap_or_else(|| "plain".into()),
                t.trim_end_matches(['\r', '\n']).to_owned(),
            ),
            ParsedPartBody::Html(t) => (
                "text".to_owned(),
                "html".to_owned(),
                t.trim_end_matches(['\r', '\n']).to_owned(),
            ),
            ParsedPartBody::Binary(b) | ParsedPartBody::InlineBinary(b) => {
                use base64::Engine;
                (
                    "binary".to_owned(),
                    p.content_type
                        .as_ref()
                        .map(|(_, s)| s.clone())
                        .unwrap_or_default(),
                    base64::engine::general_purpose::STANDARD.encode(b),
                )
            }
            ParsedPartBody::Multipart => ("multipart".to_owned(), String::new(), String::new()),
            ParsedPartBody::Message => ("message".to_owned(), String::new(), String::new()),
            ParsedPartBody::Streamed { .. } => {
                ("streamed".to_owned(), String::new(), String::new())
            }
        };
        parts.push(NormalizedPart { kind, subtype, body });
    }
    Normalized { headers, parts }
}

fn normalize_header_value(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_owned()
}

/// Content-Type is stored structurally on both sides (ours as
/// `(type, subtype) + params`; Python's as `get_content_type()`).
/// For the headers-list comparison we only check `type/subtype`;
/// parameters live elsewhere and are compared through the part
/// view instead.
fn normalize_content_type(value: &str) -> String {
    let base = value.split(';').next().unwrap_or(value);
    base.trim().to_ascii_lowercase()
}

fn normalize_python(v: &Value) -> Normalized {
    let headers_v = v
        .get("headers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut headers: Vec<(String, String)> = headers_v
        .into_iter()
        .filter_map(|row| {
            let arr = row.as_array()?;
            let n = arr.first()?.as_str()?.to_ascii_lowercase();
            let val = arr.get(1)?.as_str()?.to_owned();
            let v = if n == "content-type" {
                normalize_content_type(&val)
            } else {
                normalize_header_value(&val)
            };
            Some((n, v))
        })
        .collect();
    headers.sort();
    let mut parts: Vec<NormalizedPart> = Vec::new();
    if let Some(arr) = v.get("parts").and_then(Value::as_array) {
        for row in arr {
            let (_h, body) = match row.as_array() {
                Some(a) if a.len() == 2 => (a[0].clone(), a[1].clone()),
                _ => continue,
            };
            let kind = body
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let subtype = body
                .get("subtype")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let body_text = match kind.as_str() {
                "text" => body
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim_end_matches(['\r', '\n'])
                    .to_owned(),
                "binary" => body
                    .get("b64")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                _ => String::new(),
            };
            parts.push(NormalizedPart {
                kind,
                subtype,
                body: body_text,
            });
        }
    }
    Normalized { headers, parts }
}

#[derive(Debug)]
#[allow(dead_code)]
enum DivergenceKind {
    WhitespaceOnly,
    EncodedWordAmbiguity,
    DateFormatDifference,
    NestedRfc822ShapeDifference,
    HeaderSetMismatch,
    BodyDiffers,
    PartCountMismatch,
    Unknown,
}

#[derive(Debug)]
#[allow(dead_code)]
struct Divergence {
    vector: String,
    kind: DivergenceKind,
    detail: String,
}

fn classify(vec_name: &str, ours: &Normalized, theirs: &Normalized) -> Option<Divergence> {
    if ours == theirs {
        return None;
    }
    let ours_headers: std::collections::BTreeMap<_, _> = ours.headers.iter().cloned().collect();
    let theirs_headers: std::collections::BTreeMap<_, _> =
        theirs.headers.iter().cloned().collect();
    let ours_keys: std::collections::BTreeSet<_> = ours_headers.keys().collect();
    let theirs_keys: std::collections::BTreeSet<_> = theirs_headers.keys().collect();
    if ours_keys != theirs_keys {
        return Some(Divergence {
            vector: vec_name.to_owned(),
            kind: DivergenceKind::HeaderSetMismatch,
            detail: format!(
                "ours-only {:?}, theirs-only {:?}",
                ours_keys.difference(&theirs_keys).collect::<Vec<_>>(),
                theirs_keys.difference(&ours_keys).collect::<Vec<_>>()
            ),
        });
    }
    if ours.parts.len() != theirs.parts.len() {
        return Some(Divergence {
            vector: vec_name.to_owned(),
            kind: DivergenceKind::PartCountMismatch,
            detail: format!("ours {} parts, theirs {}", ours.parts.len(), theirs.parts.len()),
        });
    }
    // Check header values individually.
    for (k, our_v) in ours_headers.iter() {
        let their_v = theirs_headers.get(k).cloned().unwrap_or_default();
        if our_v == &their_v {
            continue;
        }
        let ours_stripped: String = our_v.chars().filter(|c| !c.is_whitespace()).collect();
        let theirs_stripped: String = their_v.chars().filter(|c| !c.is_whitespace()).collect();
        if ours_stripped == theirs_stripped {
            return Some(Divergence {
                vector: vec_name.to_owned(),
                kind: DivergenceKind::WhitespaceOnly,
                detail: format!("header {}: ours={:?} theirs={:?}", k, our_v, their_v),
            });
        }
        if k == "date" {
            return Some(Divergence {
                vector: vec_name.to_owned(),
                kind: DivergenceKind::DateFormatDifference,
                detail: format!("header {}: ours={:?} theirs={:?}", k, our_v, their_v),
            });
        }
        // If either side still holds an encoded-word while the
        // other decoded it, that's RFC 2047 tolerance.
        if our_v.contains("=?") || their_v.contains("=?") {
            return Some(Divergence {
                vector: vec_name.to_owned(),
                kind: DivergenceKind::EncodedWordAmbiguity,
                detail: format!("header {}: ours={:?} theirs={:?}", k, our_v, their_v),
            });
        }
        return Some(Divergence {
            vector: vec_name.to_owned(),
            kind: DivergenceKind::Unknown,
            detail: format!("header {}: ours={:?} theirs={:?}", k, our_v, their_v),
        });
    }
    // Check part bodies.
    for (idx, (o, t)) in ours.parts.iter().zip(theirs.parts.iter()).enumerate() {
        if o == t {
            continue;
        }
        // mail-parser labels the message/rfc822 container as
        // "Message" and then flattens its inner parts; Python
        // iterates each as "multipart" + parts. That is a
        // valid-implementation-variance shape difference, not a
        // correctness issue.
        if (o.kind == "message" && t.kind == "multipart")
            || (o.kind == "multipart" && t.kind == "message")
        {
            return Some(Divergence {
                vector: vec_name.to_owned(),
                kind: DivergenceKind::NestedRfc822ShapeDifference,
                detail: format!("part {}: ours={:?} theirs={:?}", idx, o.kind, t.kind),
            });
        }
        return Some(Divergence {
            vector: vec_name.to_owned(),
            kind: DivergenceKind::BodyDiffers,
            detail: format!("part {}: ours={:?} theirs={:?}", idx, o, t),
        });
    }
    Some(Divergence {
        vector: vec_name.to_owned(),
        kind: DivergenceKind::Unknown,
        detail: "unclassified".into(),
    })
}

fn load_corpus() -> Vec<(String, Vec<u8>)> {
    let dir = corpus_dir();
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&dir).expect("read corpus dir") {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("eml") {
            continue;
        }
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let bytes = std::fs::read(&path).expect("read eml");
        out.push((name, bytes));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn is_valid_tolerance(d: &Divergence) -> bool {
    matches!(
        d.kind,
        DivergenceKind::WhitespaceOnly
            | DivergenceKind::EncodedWordAmbiguity
            | DivergenceKind::DateFormatDifference
            | DivergenceKind::NestedRfc822ShapeDifference
    )
}

#[test]
fn harness_runs_against_corpus() {
    let corpus = load_corpus();
    assert!(!corpus.is_empty(), "corpus dir is empty");
    let mut agreements = 0usize;
    let mut tolerated = Vec::new();
    let mut unknown: Vec<Divergence> = Vec::new();

    for (name, bytes) in &corpus {
        let mut p = MailParserFrontend::new();
        let parsed = p
            .parse(bytes, ParseMode::Tolerant, &ResourceLimits::DEFAULT)
            .expect("rust parse");
        let ours = normalize_rust(&parsed);

        let py = run_python(bytes);
        let theirs = normalize_python(&py);

        match classify(name, &ours, &theirs) {
            None => agreements += 1,
            Some(d) if is_valid_tolerance(&d) => tolerated.push(d),
            Some(d) => unknown.push(d),
        }
    }

    let total = corpus.len();
    let rate = 100.0 * (agreements as f64) / (total as f64);
    eprintln!(
        "agreement: {}/{} ({:.1}%); tolerated: {}; unknown: {}",
        agreements,
        total,
        rate,
        tolerated.len(),
        unknown.len()
    );
    for d in &tolerated {
        eprintln!("[tolerated] {}: {:?}", d.vector, d.kind);
    }
    for d in &unknown {
        eprintln!("[UNKNOWN] {}: {:?} — {}", d.vector, d.kind, d.detail);
    }

    assert!(unknown.is_empty(), "unclassified divergences surfaced");
    assert!(
        rate >= 50.0,
        "agreement rate {:.1}% below 50% floor",
        rate
    );
}

#[test]
fn corpus_dir_contains_minimum_fixtures() {
    // Keep the harness honest: at least 8 representative vectors
    // so one bad fixture cannot push the agreement rate up on its
    // own.
    let items = load_corpus();
    assert!(
        items.len() >= 8,
        "expected at least 8 EML fixtures, found {}",
        items.len()
    );
}

#[allow(dead_code)]
fn _touch(_p: &Path) {}
