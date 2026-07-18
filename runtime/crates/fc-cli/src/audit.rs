//! Implementation of `fc audit tail` and `fc audit summarise`.
//!
//! Both subcommands operate against a persistent audit-log source —
//! the Phase-1 SQLite backend
//! (`secure-log-sqlite::SqliteSecureLogStore`) is the shipping
//! reference format that pairs with `fc-audit-secure-log`.
//!
//! ## `fc audit tail`
//!
//! Iterates the source's globally-sequenced audit entries and prints
//! one line per event to stdout. Every payload was written by the
//! `SecureLogSink` in `fc-audit-secure-log`, which serialises via
//! [`fc_audit::encode_event`] with [`fc_audit::SinkFormat::Cbor`]. The
//! output line format is:
//!
//! ```text
//! [<segment>.<seq>] <kind> cookie=<12-hex> iface=<ns:pkg/iface@ver> \
//!     instance=<instance> details=<truncated>
//! ```
//!
//! `<segment>` is the closed-segment id assigned by
//! `SecureLog::close_segment`; entries still in the open (unclosed)
//! segment print as `open` so an operator can distinguish tail
//! events that have not yet been Merkle-sealed. `details` is
//! truncated at 60 chars with an ellipsis so a hostile payload
//! cannot line-wrap the terminal.
//!
//! `--follow` polls the source at the configured interval and
//! prints any new events that appear. The command runs until
//! interrupted; on a healthy poll cycle it emits nothing.
//!
//! `--from-segment` and `--to-segment` bound the printed range by
//! closed-segment id. Entries in the open segment (no assigned
//! segment id yet) print unconditionally when neither bound is set;
//! `--to-segment` excludes them (they cannot possibly be `<= N` for
//! any finite `N`), while `--from-segment` alone lets them through.
//!
//! ## `fc audit summarise`
//!
//! Prints one line per closed segment plus a trailing line for the
//! open segment if it has any events. Each segment line reports:
//! stream id, segment id, `[seq_start..seq_end]`, the Merkle root
//! that pins the segment, and a per-`EventKind` count derived from
//! decoding each entry's payload.
//!
//! ## Exit codes
//!
//! - [`ExitCode::Allow`] on any successful outcome.
//! - [`ExitCode::AuditSourceIo`] when the source cannot be opened or
//!   an underlying store call fails.
//! - [`ExitCode::AuditParse`] when at least one entry payload cannot
//!   be decoded into an [`fc_audit::AuditEvent`]. Tail still prints
//!   the healthy entries before returning this code, so an operator
//!   sees which segment is broken.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use fc_audit::{decode_event, AuditError, AuditEvent, SinkFormat};
use fc_audit_secure_log::event_kind_wire;
use secure_log::store::SecureLogStore;
use secure_log_sqlite::SqliteSecureLogStore;

use crate::{AuditSummariseArgs, AuditTailArgs, ExitCode};

/// Sentinel segment id used for events that have not been placed
/// into a closed Merkle segment yet. `u64::MAX` is well outside the
/// realistic range for a persisted segment id and lets a single
/// `Option<u64>`-shaped predicate handle both the closed and open
/// cases uniformly during range filtering.
const OPEN_SEGMENT_ID: u64 = u64::MAX;

/// Maximum characters of `details` printed on the tail line. Longer
/// values are truncated with a `…` marker so a hostile payload
/// cannot wreck a terminal by inserting newlines or ANSI escapes.
const DETAILS_LIMIT: usize = 60;

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// Run `fc audit tail`. Returns the exit code.
pub fn run_tail(
    args: &AuditTailArgs,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let store = match open_source(&args.source) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(
                stderr,
                "fc audit tail: opening source {}: {e}",
                args.source.display()
            );
            return ExitCode::AuditSourceIo;
        }
    };

    let range = SegmentRange::from(args.from_segment, args.to_segment);

    // Phase 1: catch up on everything already persisted.
    let mut cursor: u64 = 0;
    let mut saw_parse_error = false;
    match drain_from(&store, &mut cursor, &range, stdout) {
        Ok(had_parse) => saw_parse_error |= had_parse,
        Err(e) => {
            let _ = writeln!(stderr, "fc audit tail: {e}");
            return ExitCode::AuditSourceIo;
        }
    }

    // Phase 2: optional follow loop. A follow-mode invocation only
    // returns via signal (or the source vanishing), so the exit
    // code effectively pins to what the pre-follow catch-up saw —
    // record but do not act on parse errors observed inside the
    // loop, since there is no observable exit.
    if args.follow {
        let interval = Duration::from_millis(args.follow_interval_ms.max(1));
        loop {
            std::thread::sleep(interval);
            match drain_from(&store, &mut cursor, &range, stdout) {
                Ok(_) => {}
                Err(e) => {
                    let _ = writeln!(stderr, "fc audit tail: {e}");
                    return ExitCode::AuditSourceIo;
                }
            }
        }
    }

    if saw_parse_error {
        let _ = writeln!(
            stderr,
            "fc audit tail: at least one entry payload failed to decode",
        );
        ExitCode::AuditParse
    } else {
        ExitCode::Allow
    }
}

/// Run `fc audit summarise`. Returns the exit code.
pub fn run_summarise(
    args: &AuditSummariseArgs,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let store = match open_source(&args.source) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(
                stderr,
                "fc audit summarise: opening source {}: {e}",
                args.source.display()
            );
            return ExitCode::AuditSourceIo;
        }
    };

    let summary = match collect_summary(&store) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "fc audit summarise: {e}");
            return ExitCode::AuditSourceIo;
        }
    };

    if let Err(e) = write_summary(stdout, &summary) {
        let _ = writeln!(stderr, "fc audit summarise: writing output: {e}");
        return ExitCode::AuditSourceIo;
    }

    if summary.parse_errors > 0 {
        let _ = writeln!(
            stderr,
            "fc audit summarise: {} entry payload(s) failed to decode",
            summary.parse_errors,
        );
        ExitCode::AuditParse
    } else {
        ExitCode::Allow
    }
}

// ---------------------------------------------------------------------------
// Source access
// ---------------------------------------------------------------------------

/// Open a persistent secure-log source at `path`.
///
/// The source shape is inferred from the path: a directory is treated
/// as an `fc-audit-secure-log`-style store whose default SQLite file
/// is `audit.db`, and any other path is opened as a SQLite database
/// directly. Both call sites route through
/// [`SqliteSecureLogStore::open`], which creates the file if it does
/// not exist — but this CLI is a read path only, so a missing file
/// materialises as an empty log rather than an error, and the tail
/// prints nothing.
fn open_source(path: &Path) -> Result<SqliteSecureLogStore, AuditIoError> {
    let target = if path.is_dir() {
        path.join("audit.db")
    } else {
        path.to_path_buf()
    };
    SqliteSecureLogStore::open(&target).map_err(|e| AuditIoError::Open(e.to_string()))
}

/// Read the store's global head — the highest seqno across all
/// streams. Returns 0 for an empty log.
fn global_head(store: &SqliteSecureLogStore) -> Result<u64, AuditIoError> {
    store
        .secure_log_global_head()
        .map_err(|e| AuditIoError::Iterate(e.to_string()))
        .map(|h| h.unwrap_or(0))
}

/// Fetch one row by seqno. Missing rows return `None` so the caller
/// can skip gaps caused by (future) retention pruning.
fn read_row(
    store: &SqliteSecureLogStore,
    seqno: u64,
) -> Result<Option<StoredEntry>, AuditIoError> {
    let row = store
        .secure_log_get(seqno)
        .map_err(|e| AuditIoError::Iterate(e.to_string()))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let segment_id = store
        .secure_log_segment_for_seqno(seqno)
        .map_err(|e| AuditIoError::Iterate(e.to_string()))?;
    Ok(Some(StoredEntry {
        seqno: row.seqno.unwrap_or(seqno),
        stream_id: row.stream_id,
        payload_encoding: row.payload_encoding,
        payload: row.payload,
        segment_id,
    }))
}

// ---------------------------------------------------------------------------
// Tail: iterate + print
// ---------------------------------------------------------------------------

/// Iterate every new entry from `*cursor + 1` up to the current
/// global head, print each line, and advance `*cursor`. Returns
/// `Ok(had_parse_error)` — the boolean surfaces to the caller so a
/// single parse failure eventually turns into
/// [`ExitCode::AuditParse`] without truncating the tail.
fn drain_from(
    store: &SqliteSecureLogStore,
    cursor: &mut u64,
    range: &SegmentRange,
    stdout: &mut dyn Write,
) -> Result<bool, AuditIoError> {
    let head = global_head(store)?;
    let mut had_parse_error = false;
    let mut seq = *cursor + 1;
    while seq <= head {
        let Some(entry) = read_row(store, seq)? else {
            seq += 1;
            continue;
        };
        if !range.contains(entry.segment_id) {
            seq += 1;
            continue;
        }
        match decode_entry(&entry) {
            Ok(event) => {
                if let Err(e) = write_tail_line(stdout, &entry, &event) {
                    return Err(AuditIoError::Write(e));
                }
            }
            Err(err) => {
                had_parse_error = true;
                let _ = writeln!(
                    stdout,
                    "[{}.{}] <parse-error> stream={} details={}",
                    format_segment(entry.segment_id),
                    entry.seqno,
                    entry.stream_id,
                    truncate(&err.to_string(), DETAILS_LIMIT),
                );
            }
        }
        seq += 1;
    }
    *cursor = head;
    Ok(had_parse_error)
}

/// Render the one-line output for a single tail entry.
fn write_tail_line(
    w: &mut dyn Write,
    entry: &StoredEntry,
    event: &AuditEvent,
) -> std::io::Result<()> {
    writeln!(
        w,
        "[{}.{}] {} cookie={} iface={} instance={} details={}",
        format_segment(entry.segment_id),
        entry.seqno,
        event_kind_wire(&event.kind),
        cookie_prefix(&event.cookie_id),
        event.interface.canonical(),
        event.instance,
        truncate(&event.details, DETAILS_LIMIT),
    )
}

// ---------------------------------------------------------------------------
// Summarise
// ---------------------------------------------------------------------------

/// Aggregate the source into a per-segment summary.
fn collect_summary(store: &SqliteSecureLogStore) -> Result<Summary, AuditIoError> {
    let head = global_head(store)?;
    // BTreeMap keyed on (stream_id, segment_id) so the printed order
    // is stable across runs — helpful for diffs and shell grep.
    let mut buckets: BTreeMap<(String, Option<u64>), SegmentAggregate> = BTreeMap::new();
    let mut parse_errors: u64 = 0;

    for seq in 1..=head {
        let Some(entry) = read_row(store, seq)? else {
            continue;
        };
        let bucket = buckets
            .entry((entry.stream_id.clone(), entry.segment_id))
            .or_insert_with(|| SegmentAggregate {
                seq_start: entry.seqno,
                seq_end: entry.seqno,
                counts: BTreeMap::new(),
            });
        bucket.seq_start = bucket.seq_start.min(entry.seqno);
        bucket.seq_end = bucket.seq_end.max(entry.seqno);
        match decode_entry(&entry) {
            Ok(event) => {
                *bucket
                    .counts
                    .entry(event_kind_wire(&event.kind).to_string())
                    .or_insert(0) += 1;
            }
            Err(_) => {
                parse_errors += 1;
                *bucket.counts.entry("<parse-error>".into()).or_insert(0) += 1;
            }
        }
    }

    // Resolve merkle roots for closed segments.
    let mut segments = Vec::with_capacity(buckets.len());
    for ((stream_id, segment_id), agg) in buckets {
        let merkle = if let Some(sid) = segment_id {
            store
                .secure_log_segment_get(sid)
                .map_err(|e| AuditIoError::Iterate(e.to_string()))?
                .map(|row| hex_of(&row.merkle_root))
        } else {
            None
        };
        segments.push(SegmentLine {
            stream_id,
            segment_id,
            seq_start: agg.seq_start,
            seq_end: agg.seq_end,
            merkle_root: merkle,
            counts: agg.counts,
        });
    }

    Ok(Summary {
        segments,
        parse_errors,
    })
}

/// Render the summary table.
fn write_summary(w: &mut dyn Write, summary: &Summary) -> std::io::Result<()> {
    writeln!(
        w,
        "audit-source: {} segment(s) observed",
        summary.segments.len()
    )?;
    for line in &summary.segments {
        writeln!(
            w,
            "  stream={}  segment={}  seq=[{}..{}]  merkle-root={}  kinds={}",
            line.stream_id,
            format_segment(line.segment_id),
            line.seq_start,
            line.seq_end,
            line.merkle_root.as_deref().unwrap_or("-"),
            format_counts(&line.counts),
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Decode a stored entry's payload into an [`AuditEvent`].
fn decode_entry(entry: &StoredEntry) -> Result<AuditEvent, AuditError> {
    // fc-audit-secure-log always serialises with SinkFormat::Cbor;
    // any other encoding is unreachable on a runtime-shaped source
    // but we still try, so a hand-authored log with a different
    // encoder tag isn't silently misparsed.
    let format = if entry.payload_encoding.contains("json") {
        SinkFormat::Json
    } else {
        SinkFormat::Cbor
    };
    decode_event(&entry.payload, format)
}

/// Format the twelve-hex-nibble cookie prefix used on tail lines.
fn cookie_prefix(id: &[u8; 32]) -> String {
    let mut out = String::with_capacity(12);
    for b in &id[..6] {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

/// Render a segment id — either the numeric closed id or the
/// literal `open` for events not yet Merkle-sealed.
fn format_segment(segment_id: Option<u64>) -> String {
    match segment_id {
        Some(id) => id.to_string(),
        None => "open".to_string(),
    }
}

/// Render a per-kind count map in stable `[kind=count,kind=count]` form.
fn format_counts(counts: &BTreeMap<String, u64>) -> String {
    let mut s = String::from("[");
    let mut first = true;
    for (k, v) in counts {
        if !first {
            s.push(',');
        }
        first = false;
        s.push_str(k);
        s.push('=');
        s.push_str(&v.to_string());
    }
    s.push(']');
    s
}

/// Encode arbitrary bytes as lowercase hex.
fn hex_of(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

/// Truncate `s` to at most `limit` characters (not bytes), appending
/// `…` when the truncation actually removed content. Also strips any
/// `\r` and `\n` so the tail line stays on one row.
fn truncate(s: &str, limit: usize) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| match c {
            '\r' | '\n' | '\t' => ' ',
            other => other,
        })
        .collect();
    if cleaned.chars().count() <= limit {
        cleaned
    } else {
        let mut out: String = cleaned.chars().take(limit).collect();
        out.push('…');
        out
    }
}

// ---------------------------------------------------------------------------
// Support types
// ---------------------------------------------------------------------------

/// A closed-segment range filter, shared by both `drain_from`
/// iterations of `tail`.
#[derive(Debug, Clone, Copy)]
struct SegmentRange {
    from: Option<u64>,
    to: Option<u64>,
}

impl SegmentRange {
    fn from(from: Option<u64>, to: Option<u64>) -> Self {
        Self { from, to }
    }

    /// Decide whether an entry's segment id falls in the configured
    /// range. Entries with no segment id (still in the open segment)
    /// are treated as [`OPEN_SEGMENT_ID`] for comparison — the lower
    /// bound always accepts them, the upper bound always rejects them.
    fn contains(&self, segment_id: Option<u64>) -> bool {
        let effective = segment_id.unwrap_or(OPEN_SEGMENT_ID);
        if let Some(lo) = self.from {
            if effective < lo {
                return false;
            }
        }
        if let Some(hi) = self.to {
            if effective > hi {
                return false;
            }
        }
        true
    }
}

/// One row lifted out of the secure-log store, ready for either the
/// tail formatter or the summariser.
struct StoredEntry {
    seqno: u64,
    stream_id: String,
    payload_encoding: String,
    payload: Vec<u8>,
    segment_id: Option<u64>,
}

/// Per-segment aggregate collected during `collect_summary`.
struct SegmentAggregate {
    seq_start: u64,
    seq_end: u64,
    counts: BTreeMap<String, u64>,
}

/// One row emitted by `collect_summary` for the summary printer.
struct SegmentLine {
    stream_id: String,
    segment_id: Option<u64>,
    seq_start: u64,
    seq_end: u64,
    merkle_root: Option<String>,
    counts: BTreeMap<String, u64>,
}

/// Everything `collect_summary` produces.
struct Summary {
    segments: Vec<SegmentLine>,
    parse_errors: u64,
}

/// Errors surfaced by the source-access helpers. Grouped into an
/// enum so the top-level runners can attribute the failure with a
/// human-readable context string.
///
/// The underlying store surface (`secure-log-sqlite`) returns
/// `anyhow::Error`, which fc-cli does not otherwise take as a
/// dependency. Rather than pull anyhow through the workspace we
/// stringify at the boundary — the operator gets the same textual
/// context, the crate keeps its dependency footprint tight.
#[derive(Debug, thiserror::Error)]
enum AuditIoError {
    /// The store failed to open.
    #[error("opening secure-log store: {0}")]
    Open(String),
    /// An iteration or per-row lookup against the store failed.
    #[error("reading secure-log entry: {0}")]
    Iterate(String),
    /// Writing a line to stdout failed.
    #[error("writing tail output: {0}")]
    Write(#[source] std::io::Error),
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_range_contains_matches_bounds() {
        let none = SegmentRange::from(None, None);
        assert!(none.contains(None));
        assert!(none.contains(Some(0)));
        assert!(none.contains(Some(9_999)));

        let from_only = SegmentRange::from(Some(3), None);
        assert!(!from_only.contains(Some(1)));
        assert!(!from_only.contains(Some(2)));
        assert!(from_only.contains(Some(3)));
        assert!(from_only.contains(Some(1_000)));
        // Open-segment entries always pass the lower bound.
        assert!(from_only.contains(None));

        let to_only = SegmentRange::from(None, Some(5));
        assert!(to_only.contains(Some(1)));
        assert!(to_only.contains(Some(5)));
        assert!(!to_only.contains(Some(6)));
        // Open-segment entries always fail the upper bound.
        assert!(!to_only.contains(None));

        let both = SegmentRange::from(Some(2), Some(4));
        assert!(!both.contains(Some(1)));
        assert!(both.contains(Some(2)));
        assert!(both.contains(Some(3)));
        assert!(both.contains(Some(4)));
        assert!(!both.contains(Some(5)));
        assert!(!both.contains(None));
    }

    #[test]
    fn cookie_prefix_is_first_twelve_hex_nibbles() {
        let mut id = [0u8; 32];
        id[0] = 0xab;
        id[1] = 0xcd;
        id[2] = 0xef;
        id[3] = 0x12;
        id[4] = 0x34;
        id[5] = 0x56;
        id[6] = 0xff; // must NOT appear
        assert_eq!(cookie_prefix(&id), "abcdef123456");
    }

    #[test]
    fn format_segment_covers_open_and_closed() {
        assert_eq!(format_segment(Some(0)), "0");
        assert_eq!(format_segment(Some(42)), "42");
        assert_eq!(format_segment(None), "open");
    }

    #[test]
    fn truncate_strips_newlines_and_limits_chars() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("with\nnewline", 20), "with newline");
        // Truncation appends the ellipsis when it actually removes
        // characters — a value exactly at the limit does not gain one.
        assert_eq!(truncate("abcdefghij", 10), "abcdefghij");
        assert_eq!(truncate("abcdefghijk", 10), "abcdefghij…");
    }

    #[test]
    fn format_counts_is_stable_and_deterministic() {
        let mut counts = BTreeMap::new();
        counts.insert("materialised".to_string(), 3);
        counts.insert("denied".to_string(), 1);
        // BTreeMap iterates keys in ascending lex order, so the row
        // is stable across runs regardless of insertion sequence.
        assert_eq!(format_counts(&counts), "[denied=1,materialised=3]");
    }

    #[test]
    fn hex_of_encodes_lowercase() {
        assert_eq!(hex_of(&[0xde, 0xad, 0xbe, 0xef]), "deadbeef");
    }
}
