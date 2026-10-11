// Pure-logic prompt builders + response parsers for the
// Vela 2.0 DECODER variant.  Lives OUTSIDE the component gate
// so `cargo test` exercises the parsing math natively.
//
// The decoder maps each qtype to a chat-template completion:
//
//   Choice/Noul/Score: emit the chosen label key as the first
//                     token sequence; parser trims whitespace +
//                     punctuation and matches against the label
//                     set (case-insensitive, first non-ambiguous
//                     match wins).
//   Set:              emit comma-separated label keys; parser
//                     splits + trims + case-insensitive match.
//   Span:             emit JSON-lines of {label, start, end};
//                     parser is lenient — tolerates markdown
//                     fences, extra prose, line-by-line.

/// Build a chat prompt for a Choice/Noul/Score question.
/// `labels` is the set of valid answers (noul → ["true", "false"]).
pub fn build_choice_prompt(
    state_role: &str,
    state_text: &str,
    instructions: &str,
    labels: &[&str],
) -> String {
    let mut s = String::new();
    if !state_text.is_empty() {
        s.push_str("<|");
        s.push_str(state_role);
        s.push_str("|>\n");
        s.push_str(state_text);
        s.push_str("\n\n");
    }
    s.push_str(instructions);
    s.push_str("\n\nOptions: ");
    for (i, lab) in labels.iter().enumerate() {
        if i > 0 { s.push_str(", "); }
        s.push_str(lab);
    }
    s.push_str("\n\nAnswer: ");
    s
}

/// Build a chat prompt for a Set question (multi-label).
pub fn build_set_prompt(
    state_role: &str,
    state_text: &str,
    instructions: &str,
    labels: &[&str],
) -> String {
    let mut s = build_choice_prompt(state_role, state_text, instructions, labels);
    s.truncate(s.len() - "Answer: ".len());
    s.push_str("Return a comma-separated list of all labels that apply, \
                or an empty line if none.\n\nAnswer: ");
    s
}

/// Build a chat prompt for a Span question.
pub fn build_span_prompt(
    state_role: &str,
    state_text: &str,
    instructions: &str,
    labels: &[&str],
) -> String {
    let mut s = String::new();
    s.push_str("<|");
    s.push_str(state_role);
    s.push_str("|>\n");
    s.push_str(state_text);
    s.push_str("\n\n");
    s.push_str(instructions);
    s.push_str("\n\nLabels: ");
    for (i, lab) in labels.iter().enumerate() {
        if i > 0 { s.push_str(", "); }
        s.push_str(lab);
    }
    s.push_str("\n\nReturn one JSON object per line of the form \
                {\"label\": \"...\", \"start\": N, \"end\": N} \
                where start/end are character offsets into the text.\n\n\
                Answer:\n");
    s
}

/// Parse the decoder's completion for Choice/Noul/Score.
/// Returns the matched label key, or `None` when no label is
/// found in the response.
pub fn parse_choice(response: &str, labels: &[&str]) -> Option<String> {
    let lower = response.trim().to_lowercase();
    // First look for an exact token match at the start.
    for lab in labels {
        let ll = lab.to_lowercase();
        if lower.starts_with(&ll) {
            // Ensure the match isn't a prefix of a longer word.
            let rest = &lower[ll.len()..];
            if rest.is_empty() || !rest.chars().next().unwrap().is_alphanumeric() {
                return Some(lab.to_string());
            }
        }
    }
    // Fall back: any-occurrence match (case-insensitive).  Pick
    // the earliest-occurring label; break ties by the longest.
    let mut best: Option<(usize, usize, &str)> = None;
    for lab in labels {
        let ll = lab.to_lowercase();
        if let Some(pos) = lower.find(&ll) {
            let candidate = (pos, ll.len(), *lab);
            best = match best {
                None => Some(candidate),
                Some(b) if candidate.0 < b.0 => Some(candidate),
                Some(b) if candidate.0 == b.0 && candidate.1 > b.1 => Some(candidate),
                other => other,
            };
        }
    }
    best.map(|(_, _, l)| l.to_string())
}

/// Parse the decoder's completion for Set — comma-separated
/// label keys.  Returns the subset of `labels` the response
/// matched, in input order.  Case-insensitive.
pub fn parse_set(response: &str, labels: &[&str]) -> Vec<String> {
    let lower = response.to_lowercase();
    let mut out: Vec<String> = Vec::new();
    for lab in labels {
        let ll = lab.to_lowercase();
        // Match whole-word occurrences.
        if lower.split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|tok| tok == ll)
        {
            out.push(lab.to_string());
        }
    }
    out
}

/// A parsed span from the decoder's JSON-lines output.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSpan {
    pub label: String,
    pub start: u32,
    pub end: u32,
}

/// Parse the decoder's completion for Span — tolerant JSON-lines
/// scanner.  Handles markdown fences + stray prose; emits one
/// `ParsedSpan` per well-formed line.
pub fn parse_spans(response: &str, labels: &[&str]) -> Vec<ParsedSpan> {
    let mut out: Vec<ParsedSpan> = Vec::new();
    for raw_line in response.lines() {
        let line = raw_line.trim().trim_matches('`').trim();
        if !line.starts_with('{') { continue; }
        // Minimal JSON extractor — pulls the three fields by
        // simple scanning (avoids a serde dep in the component).
        let label = scan_string_field(line, "label");
        let start = scan_number_field(line, "start");
        let end   = scan_number_field(line, "end");
        if let (Some(l), Some(s), Some(e)) = (label, start, end) {
            if labels.iter().any(|lab| lab.eq_ignore_ascii_case(&l)) && e >= s {
                out.push(ParsedSpan { label: l, start: s, end: e });
            }
        }
    }
    out
}

fn scan_string_field(line: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\"", key);
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    let colon = rest.find(':')? + 1;
    let after = rest[colon..].trim_start();
    if !after.starts_with('"') { return None; }
    let body = &after[1..];
    let end = body.find('"')?;
    Some(body[..end].to_string())
}

fn scan_number_field(line: &str, key: &str) -> Option<u32> {
    let needle = format!("\"{}\"", key);
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    let colon = rest.find(':')? + 1;
    let after = rest[colon..].trim_start();
    let end = after.find(|c: char| !c.is_ascii_digit()).unwrap_or(after.len());
    if end == 0 { return None; }
    after[..end].parse::<u32>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choice_matches_exact_label() {
        assert_eq!(parse_choice("health", &["health", "math", "other"]),
            Some("health".to_string()));
    }

    #[test]
    fn choice_tolerates_leading_whitespace() {
        assert_eq!(parse_choice("   math\n", &["health", "math", "other"]),
            Some("math".to_string()));
    }

    #[test]
    fn choice_tolerates_punctuation_after_label() {
        assert_eq!(parse_choice("Other.", &["health", "math", "other"]),
            Some("other".to_string()));
    }

    #[test]
    fn choice_returns_none_when_no_label_matches() {
        assert_eq!(parse_choice("unknown response", &["a", "b", "c"]), None);
    }

    #[test]
    fn choice_prefers_earliest_label_in_fallback() {
        // "This is about math primarily, but also health." — math
        // appears earlier.
        assert_eq!(
            parse_choice("This is about math primarily, but also health.",
                &["health", "math", "other"]),
            Some("math".to_string()));
    }

    #[test]
    fn noul_true_false_parses_both_cases() {
        assert_eq!(parse_choice("true", &["true", "false"]), Some("true".to_string()));
        assert_eq!(parse_choice("False", &["true", "false"]), Some("false".to_string()));
    }

    #[test]
    fn set_parses_comma_separated_labels() {
        assert_eq!(
            parse_set("billing, shipping", &["billing", "shipping", "login"]),
            vec!["billing".to_string(), "shipping".to_string()]);
    }

    #[test]
    fn set_empty_response_returns_empty() {
        assert!(parse_set("", &["a", "b"]).is_empty());
    }

    #[test]
    fn set_ignores_unknown_labels() {
        assert_eq!(
            parse_set("billing, unknown, login", &["billing", "shipping", "login"]),
            vec!["billing".to_string(), "login".to_string()]);
    }

    #[test]
    fn span_parses_json_lines() {
        let resp = r#"{"label": "name", "start": 3, "end": 12}
{"label": "email", "start": 20, "end": 35}"#;
        let got = parse_spans(resp, &["name", "email", "phone"]);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], ParsedSpan { label: "name".into(), start: 3, end: 12 });
        assert_eq!(got[1], ParsedSpan { label: "email".into(), start: 20, end: 35 });
    }

    #[test]
    fn span_tolerates_markdown_fences() {
        let resp = r#"```json
{"label": "name", "start": 0, "end": 5}
```"#;
        let got = parse_spans(resp, &["name"]);
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn span_rejects_unknown_labels() {
        let resp = r#"{"label": "unknown", "start": 0, "end": 5}"#;
        assert!(parse_spans(resp, &["name"]).is_empty());
    }

    #[test]
    fn span_rejects_malformed_ranges() {
        let resp = r#"{"label": "name", "start": 10, "end": 5}"#;
        assert!(parse_spans(resp, &["name"]).is_empty());
    }

    #[test]
    fn choice_prompt_includes_all_options() {
        let p = build_choice_prompt("user", "hello", "pick one", &["a", "b", "c"]);
        assert!(p.contains("hello"));
        assert!(p.contains("pick one"));
        assert!(p.contains("Options: a, b, c"));
        assert!(p.ends_with("Answer: "));
    }

    #[test]
    fn set_prompt_asks_for_comma_list() {
        let p = build_set_prompt("user", "hello", "which apply?", &["a", "b"]);
        assert!(p.contains("comma-separated"));
    }

    #[test]
    fn span_prompt_asks_for_json_lines() {
        let p = build_span_prompt("user", "hello", "find things", &["name"]);
        assert!(p.contains("JSON object per line"));
    }
}
