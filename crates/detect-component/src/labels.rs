//! Class-label vocabulary loading.
//!
//! Labels come across the M5 inference seam via
//! `tegmentum:ai/inference::model.metadata("labels.json")` — same seam
//! Inflect uses for `config.json`. The file is a JSON array of strings
//! (COCO 80 for the reference YOLOv8n bundle); we parse it into a
//! `Vec<String>` and hand it to `postprocess::coord_transform`.
//!
//! The one interesting piece of validation is off-by-one detection —
//! ensuring the label vocabulary size matches the model's output
//! (`raw.shape[1] - 4`). That check lives in the caller (`lib.rs`) so
//! it can produce a specific "labels/output mismatch" error at pipeline
//! wire time, not here.

use serde::Deserialize;

/// Parse the JSON bytes served by `metadata("labels.json")`. Accepts a
/// bare JSON array of strings — the COCO convention.
///
/// Returns an error string containing enough context for the caller to
/// surface it as `vision-error::inference-failed(...)`.
pub fn parse_labels(bytes: &[u8]) -> Result<Vec<String>, String> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RawLabels {
        Array(Vec<String>),
        /// Alternate shape some exports use: `{ "0": "person", ... }`.
        /// Kept because Xenova's `labels.json` for the yolo-pose family
        /// uses this shape; we support it symmetrically so future
        /// per-family bundles don't break parsing.
        Map(std::collections::BTreeMap<String, String>),
    }

    let raw: RawLabels = serde_json::from_slice(bytes).map_err(|e| {
        format!("labels.json parse failed at byte {}: {e}", e.column())
    })?;

    let out = match raw {
        RawLabels::Array(v) => v,
        RawLabels::Map(m) => {
            // Sort by numeric key so map iteration order doesn't shift
            // class indices between runs.
            let mut items: Vec<(usize, String)> = Vec::with_capacity(m.len());
            for (k, v) in m {
                let idx: usize = k.parse().map_err(|_| {
                    format!("labels.json map key {k:?} is not a non-negative integer")
                })?;
                items.push((idx, v));
            }
            items.sort_by_key(|(k, _)| *k);
            for (expected, (actual, _)) in items.iter().enumerate() {
                if expected != *actual {
                    return Err(format!(
                        "labels.json map is missing key {expected} (has {actual})"
                    ));
                }
            }
            items.into_iter().map(|(_, v)| v).collect()
        }
    };
    if out.is_empty() {
        return Err("labels.json parsed to zero labels".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bare_string_array() {
        let bytes = br#"["person","bicycle","car"]"#;
        let out = parse_labels(bytes).unwrap();
        assert_eq!(out, vec!["person", "bicycle", "car"]);
    }

    #[test]
    fn parses_dense_string_map() {
        let bytes = br#"{"0":"person","1":"bicycle","2":"car"}"#;
        let out = parse_labels(bytes).unwrap();
        assert_eq!(out, vec!["person", "bicycle", "car"]);
    }

    #[test]
    fn rejects_map_with_gap() {
        let bytes = br#"{"0":"person","2":"car"}"#;
        assert!(parse_labels(bytes).is_err());
    }

    #[test]
    fn rejects_non_numeric_map_key() {
        let bytes = br#"{"person":"human"}"#;
        assert!(parse_labels(bytes).is_err());
    }

    #[test]
    fn rejects_empty_array() {
        assert!(parse_labels(b"[]").is_err());
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_labels(b"not json").is_err());
    }

    /// Golden: parse a fixture identical to
    /// /Users/zacharywhitley/git/cognition-models/yolov8n/labels.json.
    #[test]
    fn parses_coco80_labels_fixture() {
        let bytes = include_bytes!("../tests/fixtures/labels_coco80.json");
        let out = parse_labels(bytes).unwrap();
        assert_eq!(out.len(), 80);
        assert_eq!(out[0], "person");
        assert_eq!(out[5], "bus");
        assert_eq!(out[79], "toothbrush");
    }
}
