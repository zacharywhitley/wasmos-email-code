// normalize_text() and split_text(), ported from inference-nodejs/text.js
// and inference-nodejs/run.js. Millisecond-fast text munging that turns
// human input into something the phonemizer can pronounce sensibly.
//
// Two JS lookaround patterns are rewritten as they don't have regex-crate
// equivalents; both are documented at their use sites below. Everything
// else is a direct transliteration of the JS regex pipeline.

use crate::text::numbers::{digit_words, identifier_digits, to_cardinal, to_ordinal};
use regex::{Captures, Regex};
use std::sync::LazyLock;

// ── Static tables ──────────────────────────────────────────────────────

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December",
];

// Ordering matches inference-nodejs/text.js's Object.entries iteration.
// "Qwen3" must come before "Qwen"; the trailing `\b` in the pattern keeps
// them from clashing anyway, but the order is preserved for parity.
const WORD_OVERRIDES: &[(&str, &str)] = &[
    ("Qwen3", "Qwen three"),
    ("Qwen", "Qwen"),
    ("PyTorch", "pie torch"),
    ("SQLite", "ess cue lite"),
    ("USB-C", "you ess bee see"),
    ("RTX 3060", "ar tee ex thirty sixty"),
    ("RTX 3090", "ar tee ex thirty ninety"),
    ("RTX 4090", "ar tee ex forty ninety"),
    ("RTX 5080", "ar tee ex fifty eighty"),
    ("RTX 5090", "ar tee ex fifty ninety"),
];

const ABBREVIATIONS: &[(&str, &str)] = &[
    ("Dr.", "doctor"),
    ("Mr.", "mister"),
    ("Mrs.", "missus"),
    ("Ms.", "miss"),
    ("Prof.", "professor"),
    ("St.", "saint"),
    ("vs.", "versus"),
    ("etc.", "et cetera"),
    ("e.g.", "for example"),
    ("i.e.", "that is"),
];

fn punct_translate(c: char) -> Option<&'static str> {
    match c {
        '\u{2018}' | '\u{2019}' => Some("'"),  // curly single quotes
        '\u{201C}' | '\u{201D}' => Some("\""), // curly double quotes
        '\u{2013}' => Some("-"),               // en dash
        '\u{2014}' => Some(", "),              // em dash
        '\u{2026}' => Some("..."),             // horizontal ellipsis
        '(' | ')' | '[' | ']' | '{' | '}' => Some(", "),
        _ => None,
    }
}

fn letter_name(c: char) -> Option<&'static str> {
    match c.to_ascii_uppercase() {
        'A' => Some("ay"),
        'B' => Some("bee"),
        'C' => Some("see"),
        'D' => Some("dee"),
        'E' => Some("ee"),
        'F' => Some("eff"),
        'G' => Some("gee"),
        'H' => Some("aitch"),
        'I' => Some("eye"),
        'J' => Some("jay"),
        'K' => Some("kay"),
        'L' => Some("ell"),
        'M' => Some("em"),
        'N' => Some("en"),
        'O' => Some("oh"),
        'P' => Some("pee"),
        'Q' => Some("cue"),
        'R' => Some("ar"),
        'S' => Some("ess"),
        'T' => Some("tee"),
        'U' => Some("you"),
        'V' => Some("vee"),
        'W' => Some("double you"),
        'X' => Some("ex"),
        'Y' => Some("why"),
        'Z' => Some("zee"),
        _ => None,
    }
}

fn is_valid_date(year: i32, month: u32, day: u32) -> bool {
    if !(1..=12).contains(&month) {
        return false;
    }
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
            if leap { 29 } else { 28 }
        }
        _ => return false,
    };
    (1..=days_in_month).contains(&day)
}

fn words(value: u64, ordinal: bool) -> String {
    if ordinal { to_ordinal(value) } else { to_cardinal(value) }
}

fn expand_identifier_token(token: &str) -> String {
    static ID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^([A-Za-z]?)(\d+)([A-Za-z]?)$").unwrap());
    let Some(caps) = ID.captures(token) else { return token.to_string(); };
    let prefix = caps.get(1).map_or("", |m| m.as_str());
    let digits = caps.get(2).map_or("", |m| m.as_str());
    let suffix = caps.get(3).map_or("", |m| m.as_str());
    let mut pieces = Vec::new();
    if let Some(p) = prefix.chars().next().and_then(letter_name) {
        pieces.push(p.to_string());
    }
    if digits.len() == 3 || digits.starts_with('0') {
        pieces.push(identifier_digits(digits));
    } else {
        pieces.push(to_cardinal(digits.parse::<u64>().unwrap()));
    }
    if let Some(s) = suffix.chars().next().and_then(letter_name) {
        pieces.push(s.to_string());
    }
    pieces.join(" ")
}

// ── Compiled regexes ───────────────────────────────────────────────────

static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

// `\b([A-Z])(?:\.([A-Z]))+\.` — "U.S.A." style acronyms.
static ACRONYM_DOTTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b([A-Z])(?:\.([A-Z]))+\.").unwrap());

// (?i)\b(apartment|apt\.?|...)\s+([A-Za-z]?\d{1,4}[A-Za-z]?)\b
static IDENTIFIER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(apartment|apt\.?|suite|unit|room|flight|extension|order|invoice|locker|aisle|gate)\s+([A-Za-z]?\d{1,4}[A-Za-z]?)\b",
    )
    .unwrap()
});

// JS: \b(\d{3})(?=\s+(?:North|South|East|West)\b) — lookahead-based, only
// replaces the digits. Rewritten to capture the whole phrase, then only
// transform the digits in the callback.
static STREET_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(\d{3})(\s+)(North|South|East|West)\b").unwrap()
});

static MONEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$(\d[\d,]*(?:\.\d{1,2})?)").unwrap());

static DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(0?[1-9]|1[0-2])/(0?[1-9]|[12]\d|3[01])/(20\d{2}|19\d{2})\b").unwrap()
});

static CLOCK_TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(\d{1,2}):(\d{2})\s*([AaPp]\.?\s*[Mm]\.?)?\b").unwrap()
});

static BARE_HOUR_TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(\d{1,2})\s*([AaPp]\.?\s*[Mm]\.?)\b").unwrap()
});

static PHONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(\d{3})-(\d{4})\b").unwrap());

static DOTTED_VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b\d+(?:\.\d+){2,}\b").unwrap());

static DECIMAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\d+)\.(\d+)\b").unwrap());

static ORDINAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(\d+)(st|nd|rd|th)\b").unwrap());

static CARDINAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b\d[\d,]*\b").unwrap());

static ACRONYM_ALL_CAPS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[A-Z]{2,}\b").unwrap());

// Final cleanup passes.
static REPEATED_COMMAS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r",(?:\s*,)+").unwrap());
static COMMA_BEFORE_TERMINAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r",\s*([.!?])").unwrap());
static SPACE_BEFORE_PUNCT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+([,;:.!?])").unwrap());

static WORD_OVERRIDE_RES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    WORD_OVERRIDES
        .iter()
        .map(|(src, dst)| {
            let pat = format!(r"\b{}\b", regex::escape(src));
            (Regex::new(&pat).unwrap(), *dst)
        })
        .collect()
});

static ABBREVIATION_RES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    ABBREVIATIONS
        .iter()
        .map(|(src, dst)| {
            let pat = format!(r"(?i)\b{}", regex::escape(src));
            (Regex::new(&pat).unwrap(), *dst)
        })
        .collect()
});

// ── The pipeline ───────────────────────────────────────────────────────

fn translate_punctuation(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match punct_translate(c) {
            Some(s) => out.push_str(s),
            None => out.push(c),
        }
    }
    out
}

/// The final pass: JS uses a lookahead `([,;:.!?])(?=\S)` to insert a
/// space after any punctuation followed by a non-space. `regex` doesn't
/// do lookahead; a direct rewrite consumes the following char and breaks
/// on runs of adjacent punctuation. We iterate manually instead.
fn add_space_after_punct(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 8);
    for i in 0..chars.len() {
        out.push(chars[i]);
        let is_punct = matches!(chars[i], ',' | ';' | ':' | '.' | '!' | '?');
        if is_punct && i + 1 < chars.len() && !chars[i + 1].is_whitespace() {
            out.push(' ');
        }
    }
    out
}

/// Normalizes text for the phonemizer: expands numbers, dates, times,
/// money, abbreviations, and acronyms into speakable words; tidies
/// whitespace and punctuation.
pub fn normalize_text(input: &str) -> String {
    let mut text = translate_punctuation(input);
    text = WHITESPACE.replace_all(&text, " ").trim().to_string();

    for (re, dst) in WORD_OVERRIDE_RES.iter() {
        text = re.replace_all(&text, *dst).into_owned();
    }
    for (re, dst) in ABBREVIATION_RES.iter() {
        text = re.replace_all(&text, *dst).into_owned();
    }

    // "U.S.A." → "U S A": pull the A-Z letters out of the match.
    text = ACRONYM_DOTTED
        .replace_all(&text, |caps: &Captures| {
            let m = caps.get(0).unwrap().as_str();
            m.chars()
                .filter(|c| c.is_ascii_uppercase())
                .map(|c| c.to_string())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .into_owned();

    // "apt 4B" → "apt four bee", etc.
    text = IDENTIFIER
        .replace_all(&text, |caps: &Captures| {
            format!("{} {}", &caps[1], expand_identifier_token(&caps[2]))
        })
        .into_owned();

    // "123 North Main" → "one two three North Main". Only the digits change.
    text = STREET_NUMBER
        .replace_all(&text, |caps: &Captures| {
            format!("{}{}{}", identifier_digits(&caps[1]), &caps[2], &caps[3])
        })
        .into_owned();

    // "$1,234.56" → "one thousand two hundred and thirty four dollars and fifty six cents"
    text = MONEY
        .replace_all(&text, |caps: &Captures| {
            let amount = caps[1].replace(',', "");
            let mut parts = amount.splitn(2, '.');
            let dollars_str = parts.next().unwrap();
            let cents_str = parts.next();
            let dollar_count: u64 = dollars_str.parse().unwrap();
            let mut out = vec![words(dollar_count, false),
                               if dollar_count == 1 { "dollar" } else { "dollars" }.to_string()];
            if let Some(c) = cents_str {
                // JS: cents.slice(0, 2).padEnd(2, '0')
                let padded: String = c.chars().take(2).chain(std::iter::repeat('0')).take(2).collect();
                let cent_count: u64 = padded.parse().unwrap_or(0);
                if cent_count != 0 {
                    out.push("and".to_string());
                    out.push(words(cent_count, false));
                    out.push(if cent_count == 1 { "cent" } else { "cents" }.to_string());
                }
            }
            out.join(" ")
        })
        .into_owned();

    // "1/2/2026" → "January second two thousand and twenty six"
    text = DATE
        .replace_all(&text, |caps: &Captures| {
            let month: u32 = caps[1].parse().unwrap();
            let day: u32 = caps[2].parse().unwrap();
            let year: i32 = caps[3].parse().unwrap();
            if !is_valid_date(year, month, day) {
                return caps[0].to_string();
            }
            format!(
                "{} {} {}",
                MONTHS[(month - 1) as usize],
                words(day as u64, true),
                words(year as u64, false)
            )
        })
        .into_owned();

    // "3:05 PM", "10:00"
    text = CLOCK_TIME
        .replace_all(&text, |caps: &Captures| {
            let hour: u64 = caps[1].parse().unwrap();
            let minute: u64 = caps[2].parse().unwrap();
            let mut pieces = vec![words(hour, false)];
            if minute == 0 {
                pieces.push("o clock".to_string());
            } else if minute < 10 {
                pieces.push("oh".to_string());
                pieces.push(words(minute, false));
            } else {
                pieces.push(words(minute, false));
            }
            if let Some(suffix_raw) = caps.get(3) {
                for c in suffix_raw.as_str().to_ascii_lowercase().chars() {
                    if c != '.' && !c.is_whitespace() {
                        pieces.push(c.to_string());
                    }
                }
            }
            pieces.join(" ")
        })
        .into_owned();

    // "3 PM"
    text = BARE_HOUR_TIME
        .replace_all(&text, |caps: &Captures| {
            let hour: u64 = caps[1].parse().unwrap();
            let suffix_raw = &caps[2];
            let suffix: String = suffix_raw
                .chars()
                .filter(|c| c.is_ascii_alphabetic())
                .map(|c| c.to_ascii_lowercase())
                .collect();
            format!("{} {}", words(hour, false), suffix.chars().collect::<Vec<_>>().iter().map(|c| c.to_string()).collect::<Vec<_>>().join(" "))
        })
        .into_owned();

    // "555-1234"
    text = PHONE
        .replace_all(&text, |caps: &Captures| {
            format!("{}, {}", digit_words(&caps[1]), digit_words(&caps[2]))
        })
        .into_owned();

    // "1.2.3"
    text = DOTTED_VERSION
        .replace_all(&text, |caps: &Captures| {
            caps[0]
                .split('.')
                .map(|p| to_cardinal(p.parse::<u64>().unwrap()))
                .collect::<Vec<_>>()
                .join(" point ")
        })
        .into_owned();

    // "3.14"
    text = DECIMAL
        .replace_all(&text, |caps: &Captures| {
            format!(
                "{} point {}",
                to_cardinal(caps[1].parse::<u64>().unwrap()),
                digit_words(&caps[2])
            )
        })
        .into_owned();

    // "21st", "3rd"
    text = ORDINAL
        .replace_all(&text, |caps: &Captures| {
            to_ordinal(caps[1].parse::<u64>().unwrap())
        })
        .into_owned();

    // Plain cardinals; long values with 5+ digits (except 20xx) get
    // spelled digit-by-digit.
    text = CARDINAL
        .replace_all(&text, |caps: &Captures| {
            let m = &caps[0];
            let value = m.replace(',', "");
            if value.len() >= 5 && !value.starts_with("20") {
                digit_words(&value)
            } else {
                to_cardinal(value.parse::<u64>().unwrap())
            }
        })
        .into_owned();

    // "NASA" → "N A S A"
    text = ACRONYM_ALL_CAPS
        .replace_all(&text, |caps: &Captures| {
            let acronym = &caps[0];
            if acronym.chars().count() <= 1 {
                return acronym.to_string();
            }
            acronym
                .chars()
                .map(|c| letter_name(c).map_or_else(|| c.to_string(), |s| s.to_string()))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .into_owned();

    // Cleanup passes.
    text = REPEATED_COMMAS.replace_all(&text, ",").into_owned();
    text = COMMA_BEFORE_TERMINAL.replace_all(&text, "$1").into_owned();
    text = SPACE_BEFORE_PUNCT.replace_all(&text, "$1").into_owned();
    text = add_space_after_punct(&text);
    text = WHITESPACE.replace_all(&text, " ").trim().to_string();

    text
}

// ── split_text ─────────────────────────────────────────────────────────

/// Splits text into synthesis-sized chunks (≤ `limit` chars), preferring
/// sentence boundaries, then commas/semicolons/colons past the midpoint,
/// then spaces, then a hard cut. Ported from
/// inference-nodejs/run.js:68-87.
///
/// JS uses `.split(/(?<=[.!?;:])\s+/)` — regex-crate has no lookbehind, so
/// we walk the string manually to find sentence boundaries.
pub fn split_text(raw_text: &str, limit: usize) -> Vec<String> {
    let normalized: String = raw_text.split_whitespace().collect::<Vec<_>>().join(" ");
    let sentences = split_on_sentence_boundaries(&normalized);
    let sentences: Vec<String> = if sentences.is_empty() {
        vec![normalized.clone()]
    } else {
        sentences
    };

    let mut chunks: Vec<String> = Vec::new();
    for sentence in sentences {
        let mut sentence = sentence;
        while sentence.chars().count() > limit {
            // Sentences produced by our normalizer + phonemizer input are
            // ASCII-heavy; using byte indexing is safe when char count
            // matches byte count. If a non-ASCII sneaks in, we still
            // slice at a char boundary because the JS split points are
            // all at ASCII characters (`,;:` and space).
            let search = &sentence[..=limit];
            let punct_idx = [',', ';', ':']
                .iter()
                .flat_map(|mark| search.rfind(*mark))
                .max();
            let mid = limit / 2;
            let split_at = match punct_idx {
                Some(idx) if idx >= mid => idx + 1,
                _ => sentence[..limit].rfind(' ').unwrap_or(limit),
            };
            let split_at = if split_at < mid { limit } else { split_at };
            chunks.push(sentence[..split_at].trim().to_string());
            sentence = sentence[split_at..].trim().to_string();
        }
        if !sentence.is_empty() {
            chunks.push(sentence);
        }
    }
    chunks
}

fn split_on_sentence_boundaries(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut chunk_start = 0;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut i = 0;
    while i < chars.len() {
        let (byte_i, ch) = chars[i];
        let is_sentence_end = matches!(ch, '.' | '!' | '?' | ';' | ':');
        let next_is_ws = i + 1 < chars.len() && chars[i + 1].1.is_whitespace();
        if is_sentence_end && next_is_ws {
            let end_byte = byte_i + ch.len_utf8();
            let sentence = text[chunk_start..end_byte].trim().to_string();
            if !sentence.is_empty() {
                result.push(sentence);
            }
            let mut j = i + 1;
            while j < chars.len() && chars[j].1.is_whitespace() {
                j += 1;
            }
            chunk_start = if j < chars.len() { chars[j].0 } else { text.len() };
            i = j;
        } else {
            i += 1;
        }
    }
    if chunk_start < text.len() {
        let sentence = text[chunk_start..].trim().to_string();
        if !sentence.is_empty() {
            result.push(sentence);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    // Golden vectors captured from inference-nodejs/text.js.
    const NORMALIZE_CASES: &[(&str, &str)] = &[
        ("hello world", "hello world"),
        ("  hello   world  ", "hello world"),
        ("\"quoted\" and — punctuated", "\"quoted\" and, punctuated"),
        ("(parens) and [brackets]", ", parens, and, brackets,"),
        ("Dr. Smith met Mr. Jones vs. Ms. Doe at St. James",
         "doctor Smith met mister Jones versus miss Doe at saint James"),
        ("e.g. this, i.e. that, etc.",
         "for example this, that is that, et cetera"),
        ("PyTorch and SQLite on RTX 3090",
         "pie torch and ess cue lite on ar tee ex thirty ninety"),
        ("U.S.A. and NASA and R2D2", "U S A and en ay ess ay and R2D2"),
        ("apt 4B, suite 12, gate A3",
         "apt four bee, suite twelve, gate ay three"),
        ("123 North Main St", "one two three North Main St"),
        ("It costs $1,234.56",
         "It costs one thousand two hundred and thirty four dollars and fifty six cents"),
        ("$1 and $2 and $100",
         "one dollar and two dollars and one hundred dollars"),
        ("$1.5 saved", "one dollar and fifty cents saved"),
        ("on 1/2/2026 at 3:05 PM",
         "on January second two thousand and twenty six at three oh five p m"),
        ("meeting at 10:00", "meeting at ten o clock"),
        ("starts at 3 PM", "starts at three p m"),
        ("call 555-1234", "call five five five, one two three four"),
        ("version 1.2.3 released", "version one point two point three released"),
        ("value is 3.14", "value is three point one four"),
        ("21st and 3rd time", "twenty first and third time"),
        ("100000 lines and 100 lines",
         "one zero zero zero zero zero lines and one hundred lines"),
        ("The RTX 5090 costs $2,500",
         "The ar tee ex fifty ninety costs two thousand five hundred dollars"),
        ("Qwen3 is a model, Qwen too", "Qwen three is a model, Qwen too"),
        ("A small voice can still have something meaningful to say.",
         "A small voice can still have something meaningful to say."),
    ];

    #[test]
    fn normalize_matches_node_reference() {
        for (input, expected) in NORMALIZE_CASES {
            assert_eq!(&normalize_text(input), expected, "input: {:?}", input);
        }
    }

    // Golden vectors from inference-nodejs/run.js's splitText.
    #[test]
    fn split_text_single_chunk_when_short() {
        assert_eq!(split_text("hello world", 280), vec!["hello world"]);
    }

    #[test]
    fn split_text_splits_on_sentence_boundaries() {
        assert_eq!(
            split_text("One sentence. Two sentences. Three sentences.", 280),
            vec!["One sentence.", "Two sentences.", "Three sentences."]
        );
    }

    #[test]
    fn split_text_treats_question_and_exclamation_as_boundaries() {
        assert_eq!(
            split_text("What? Really? Yes! Absolutely.", 280),
            vec!["What?", "Really?", "Yes!", "Absolutely."]
        );
    }

    #[test]
    fn split_text_splits_on_colons_and_semicolons_too() {
        assert_eq!(
            split_text("Short: one; two: three; four.", 280),
            vec!["Short:", "one;", "two:", "three;", "four."]
        );
    }

    #[test]
    fn split_text_breaks_long_sentence_at_comma_past_midpoint() {
        let long = "This is a very long sentence with lots of clauses, and more clauses, and even more clauses, to force the splitter to break it somewhere reasonable, ideally at a comma boundary, or at a space, so the model does not choke on a chunk that is too long, which would be bad, so we test it here.";
        assert_eq!(
            split_text(long, 280),
            vec![
                "This is a very long sentence with lots of clauses, and more clauses, and even more clauses, to force the splitter to break it somewhere reasonable, ideally at a comma boundary, or at a space, so the model does not choke on a chunk that is too long, which would be bad,",
                "so we test it here."
            ]
        );
    }
}
