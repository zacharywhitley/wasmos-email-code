//! Text-side preprocessing for Piper synth.
//!
//! Currently ships one helper — sentence chunking. Piper's
//! VITS graph runs one forward pass per sentence-shaped
//! chunk; splitting on `.!?` boundaries keeps each pass
//! bounded and matches the reference-piper streaming shape
//! (see `crates/cognition-piper::split_sentences`, lines
//! 487-527).
//!
//! Concatenating per-sentence PCM without an inter-chunk
//! crossfade matches the reference too — the sentence
//! boundary is silent enough in practice that click
//! artifacts are inaudible. Future work: sentence-boundary
//! zero-crossing snap for perfectly seamless concat.

/// Split text into sentence-shaped chunks. Boundaries live
/// AFTER `.`/`!`/`?` (and after any run of them). Each chunk
/// includes its terminating punctuation so downstream prosody
/// stays intact. Verbatim port from `cognition-piper`.
///
/// Degenerate inputs (empty, no terminator, whitespace-only)
/// yield a single-element vec covering the whole input so
/// the caller synthesizes at least once and gets a valid
/// output.
pub fn split_sentences(text: &str) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return vec![String::new()];
    }
    let mut out: Vec<String> = Vec::new();
    let mut buf = String::new();
    let mut chars = trimmed.chars().peekable();
    while let Some(ch) = chars.next() {
        buf.push(ch);
        if matches!(ch, '.' | '!' | '?') {
            // Consume any run of trailing terminators (e.g.
            // "?!") so all-of-them go with this sentence.
            while let Some(&next) = chars.peek() {
                if matches!(next, '.' | '!' | '?') {
                    buf.push(next);
                    chars.next();
                } else {
                    break;
                }
            }
            let sentence = buf.trim().to_string();
            if !sentence.is_empty() {
                out.push(sentence);
            }
            buf.clear();
        }
    }
    // Trailing content past the last terminator becomes its
    // own chunk (matches how humans read unpunctuated
    // fragments).
    let tail = buf.trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    if out.is_empty() {
        vec![trimmed.to_string()]
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_yields_single_empty_chunk() {
        assert_eq!(split_sentences(""), vec![String::new()]);
        assert_eq!(split_sentences("   "), vec![String::new()]);
    }

    #[test]
    fn no_terminator_returns_whole_input() {
        assert_eq!(split_sentences("hello world"), vec!["hello world"]);
    }

    #[test]
    fn splits_on_period_and_keeps_terminator() {
        assert_eq!(
            split_sentences("Hello. World."),
            vec!["Hello.", "World."]
        );
    }

    #[test]
    fn splits_on_mixed_terminators() {
        assert_eq!(
            split_sentences("Hi! Really? Sure."),
            vec!["Hi!", "Really?", "Sure."]
        );
    }

    #[test]
    fn terminator_run_stays_with_sentence() {
        assert_eq!(
            split_sentences("What?! Oh no..."),
            vec!["What?!", "Oh no..."]
        );
    }

    #[test]
    fn tail_without_terminator_becomes_own_chunk() {
        assert_eq!(
            split_sentences("One. Two. Three"),
            vec!["One.", "Two.", "Three"]
        );
    }

    #[test]
    fn whitespace_between_sentences_stripped() {
        assert_eq!(
            split_sentences("Hi.    There."),
            vec!["Hi.", "There."]
        );
    }
}
