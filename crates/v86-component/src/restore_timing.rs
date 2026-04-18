//! R0.1a — Restore latency instrumentation.
//!
//! Collects named timing spans and byte counters during snapshot
//! restore, then emits a structured latency report to stderr.

use std::time::Instant;

/// A single completed timing span.
#[derive(Debug, Clone)]
pub struct Span {
    pub name: &'static str,
    pub duration_us: u64,
    pub bytes: u64,
}

/// Accumulates restore timing data.
///
/// Usage:
/// ```ignore
/// let mut t = RestoreTimer::new();
/// t.begin("verify");
/// // ... do work ...
/// t.end_with_bytes(bytes_read);
/// t.report();
/// ```
pub struct RestoreTimer {
    spans: Vec<Span>,
    current_name: Option<&'static str>,
    current_start: Option<Instant>,
    wall_start: Instant,
    total_bytes: u64,
    zero_pages: u64,
    inherited_pages: u64,
    compressed_bytes_in: u64,
    decompressed_bytes_out: u64,
}

impl RestoreTimer {
    pub fn new() -> Self {
        Self {
            spans: Vec::new(),
            current_name: None,
            current_start: None,
            wall_start: Instant::now(),
            total_bytes: 0,
            zero_pages: 0,
            inherited_pages: 0,
            compressed_bytes_in: 0,
            decompressed_bytes_out: 0,
        }
    }

    /// Start a new named timing span.
    pub fn begin(&mut self, name: &'static str) {
        // Auto-close any open span with 0 bytes.
        if self.current_name.is_some() {
            self.end_with_bytes(0);
        }
        self.current_name = Some(name);
        self.current_start = Some(Instant::now());
    }

    /// Close the current span, recording bytes loaded during it.
    pub fn end_with_bytes(&mut self, bytes: u64) {
        if let (Some(name), Some(start)) = (self.current_name.take(), self.current_start.take()) {
            let elapsed = start.elapsed();
            let duration_us = elapsed.as_micros() as u64;
            self.total_bytes += bytes;
            self.spans.push(Span {
                name,
                duration_us,
                bytes,
            });
        }
    }

    /// Close the current span with zero bytes.
    pub fn end(&mut self) {
        self.end_with_bytes(0);
    }

    /// Record a zero page that was skipped (no I/O).
    pub fn record_zero_page(&mut self) {
        self.zero_pages += 1;
    }

    /// Record an inherited page (read from parent chain).
    pub fn record_inherited_page(&mut self, bytes: u64) {
        self.inherited_pages += 1;
        self.total_bytes += bytes;
    }

    /// Record compressed segment statistics.
    pub fn record_decompression(&mut self, compressed: u64, decompressed: u64) {
        self.compressed_bytes_in += compressed;
        self.decompressed_bytes_out += decompressed;
    }

    /// Total wall-clock time since timer creation.
    pub fn wall_elapsed_us(&self) -> u64 {
        self.wall_start.elapsed().as_micros() as u64
    }

    /// Total bytes loaded across all spans.
    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    /// Emit the restore latency report to stderr.
    pub fn report(&self) {
        let wall_us = self.wall_start.elapsed().as_micros() as u64;
        eprintln!("v86 restore-timing: === Restore Latency Report ===");
        eprintln!(
            "v86 restore-timing: wall-clock total: {:.2}ms",
            wall_us as f64 / 1000.0
        );
        eprintln!(
            "v86 restore-timing: total bytes loaded: {} ({:.1} KiB)",
            self.total_bytes,
            self.total_bytes as f64 / 1024.0
        );
        if self.zero_pages > 0 {
            eprintln!(
                "v86 restore-timing: zero pages skipped: {}",
                self.zero_pages
            );
        }
        if self.inherited_pages > 0 {
            eprintln!(
                "v86 restore-timing: inherited pages: {}",
                self.inherited_pages
            );
        }
        if self.compressed_bytes_in > 0 {
            let ratio = self.decompressed_bytes_out as f64 / self.compressed_bytes_in as f64;
            eprintln!(
                "v86 restore-timing: decompression: {} → {} bytes ({:.1}x)",
                self.compressed_bytes_in, self.decompressed_bytes_out, ratio
            );
        }
        eprintln!("v86 restore-timing: --- spans ---");
        for span in &self.spans {
            let ms = span.duration_us as f64 / 1000.0;
            let pct = if wall_us > 0 {
                (span.duration_us as f64 / wall_us as f64) * 100.0
            } else {
                0.0
            };
            if span.bytes > 0 {
                eprintln!(
                    "v86 restore-timing:   {:30} {:>8.2}ms {:>5.1}%  {:>8} bytes",
                    span.name, ms, pct, span.bytes
                );
            } else {
                eprintln!(
                    "v86 restore-timing:   {:30} {:>8.2}ms {:>5.1}%",
                    span.name, ms, pct
                );
            }
        }
        eprintln!("v86 restore-timing: === end ===");
    }

    /// Return all spans (for programmatic access / testing).
    pub fn spans(&self) -> &[Span] {
        &self.spans
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_span_recording() {
        let mut t = RestoreTimer::new();
        t.begin("test-span");
        // Burn a tiny bit of time.
        let _ = (0..1000).sum::<u64>();
        t.end_with_bytes(4096);

        assert_eq!(t.spans().len(), 1);
        assert_eq!(t.spans()[0].name, "test-span");
        assert_eq!(t.spans()[0].bytes, 4096);
        assert_eq!(t.total_bytes(), 4096);
    }

    #[test]
    fn auto_close_on_begin() {
        let mut t = RestoreTimer::new();
        t.begin("first");
        t.begin("second"); // auto-closes "first"
        t.end();

        assert_eq!(t.spans().len(), 2);
        assert_eq!(t.spans()[0].name, "first");
        assert_eq!(t.spans()[1].name, "second");
    }

    #[test]
    fn zero_page_and_inherited_tracking() {
        let mut t = RestoreTimer::new();
        t.record_zero_page();
        t.record_zero_page();
        t.record_inherited_page(65536);

        assert_eq!(t.total_bytes(), 65536);
    }

    #[test]
    fn decompression_tracking() {
        let mut t = RestoreTimer::new();
        t.record_decompression(1000, 4000);
        // report() shouldn't panic
        t.report();
    }

    #[test]
    fn empty_report_no_panic() {
        let t = RestoreTimer::new();
        t.report();
    }
}
