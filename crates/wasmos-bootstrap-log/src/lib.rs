//! `wasmos-bootstrap-log` — early-boot event buffer for wasmos-init.
//!
//! Phase 3 of the phased rollout in ADR-0006 (design §15).
//!
//! `WasmOS` needs to log before the normal logging subsystem is
//! necessarily available. This crate is that pre-logger: a small
//! append-only buffer of structured events that lives entirely in
//! `alloc`, plus a drain API for handoff to the eventual normal logger
//! and a dmesg-style human view for `wasmos boot-log`.
//!
//! ## Invariants
//!
//! * `no_std` + `alloc` — bootstrap runs before a std runtime exists.
//! * Single-threaded — bootstrap is single-threaded; no locking here.
//! * No formatter dependency beyond `core::fmt`.
//! * No allocations past the buffer itself in the common
//!   `emit → drain` path.

#![no_std]
#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

// ---------------------------------------------------------------------
// Severity
// ---------------------------------------------------------------------

/// Log severity. Kept minimal — bootstrap doesn't need eight tiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Routine boot event. `[boot]`, `[init]`.
    Info,
    /// Something worth attention but boot continues. `[warn]`.
    Warn,
    /// Boot failure — usually followed by state = FAILED.
    Error,
}

impl Severity {
    /// Short tag used by the dmesg-style formatter.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

// ---------------------------------------------------------------------
// Event
// ---------------------------------------------------------------------

/// One structured boot event.
///
/// Fields:
///
/// * `phase` — a short bootstrap phase name (`boot`, `probe`, `resolve`,
///   `security`, `init`, …). Matches the dmesg example in design §15.2.
/// * `subsystem` — optional sub-scope inside the phase (`component-model`,
///   `TPM`, `wasmcm`).
/// * `severity` — `Info` / `Warn` / `Error`.
/// * `message` — human-readable line.
/// * `data` — bag of typed-as-string key/value pairs.
/// * `seq` — monotonic sequence assigned by the buffer at emit time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// Monotonic sequence number assigned when the event is appended.
    pub seq: u64,
    /// Bootstrap phase name (short, dmesg-shaped).
    pub phase: String,
    /// Optional sub-scope inside the phase.
    pub subsystem: Option<String>,
    /// Severity of this event.
    pub severity: Severity,
    /// Human-readable message body.
    pub message: String,
    /// Structured key/value data. Not consumed by the dmesg formatter;
    /// preserved for downstream loggers.
    pub data: BTreeMap<String, String>,
}

/// Builder helper for [`Event`]. Not a Builder trait — just a factory
/// so callers can `EventBuilder::new(...).with_data(...).build()`.
#[derive(Debug, Clone)]
pub struct EventBuilder {
    phase: String,
    subsystem: Option<String>,
    severity: Severity,
    message: String,
    data: BTreeMap<String, String>,
}

impl EventBuilder {
    /// Start an event with a phase and message. Severity defaults to
    /// [`Severity::Info`].
    #[must_use]
    pub fn new(phase: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            phase: phase.into(),
            subsystem: None,
            severity: Severity::Info,
            message: message.into(),
            data: BTreeMap::new(),
        }
    }

    /// Set the subsystem sub-scope.
    #[must_use]
    pub fn with_subsystem(mut self, subsystem: impl Into<String>) -> Self {
        self.subsystem = Some(subsystem.into());
        self
    }

    /// Override severity (default is `Info`).
    #[must_use]
    pub fn with_severity(mut self, severity: Severity) -> Self {
        self.severity = severity;
        self
    }

    /// Add a structured data key/value.
    #[must_use]
    pub fn with_data(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.data.insert(key.into(), value.into());
        self
    }

    /// Freeze the builder into an owned `Event`. `seq` is set to `0` and
    /// overwritten by [`BootstrapLog::emit`] when the event is
    /// appended — never trust the pre-append value.
    #[must_use]
    pub fn build(self) -> Event {
        Event {
            seq: 0,
            phase: self.phase,
            subsystem: self.subsystem,
            severity: self.severity,
            message: self.message,
            data: self.data,
        }
    }
}

// ---------------------------------------------------------------------
// BootstrapLog
// ---------------------------------------------------------------------

/// Append-only event buffer for early bootstrap.
///
/// After the normal logger is up, [`BootstrapLog::drain`] transfers
/// ownership of the accumulated events to it — no events are lost.
#[derive(Debug, Default, Clone)]
pub struct BootstrapLog {
    events: Vec<Event>,
    next_seq: u64,
}

impl BootstrapLog {
    /// Empty buffer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Append an event; assigns the next sequence number.
    pub fn emit(&mut self, mut event: Event) {
        event.seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.events.push(event);
    }

    /// Convenience helper — build+emit in one call.
    pub fn info(&mut self, phase: impl Into<String>, message: impl Into<String>) {
        self.emit(EventBuilder::new(phase, message).build());
    }

    /// Convenience helper — build+emit a warning.
    pub fn warn(&mut self, phase: impl Into<String>, message: impl Into<String>) {
        self.emit(
            EventBuilder::new(phase, message)
                .with_severity(Severity::Warn)
                .build(),
        );
    }

    /// Convenience helper — build+emit an error.
    pub fn error(&mut self, phase: impl Into<String>, message: impl Into<String>) {
        self.emit(
            EventBuilder::new(phase, message)
                .with_severity(Severity::Error)
                .build(),
        );
    }

    /// Borrow the events in emit order.
    #[must_use]
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// Consume the buffer and return every accumulated event.
    /// Called at handoff to the normal logger (design §15.2).
    #[must_use]
    pub fn drain(mut self) -> Vec<Event> {
        core::mem::take(&mut self.events)
    }

    /// Number of accumulated events.
    #[must_use]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// True iff no events have been emitted.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Human-readable dump matching the `wasmos boot-log` shape from
    /// design §15.2. Non-authoritative — callers preferring different
    /// formatting should walk `events()` themselves.
    #[must_use]
    pub fn dmesg_view(&self) -> String {
        let mut out = String::new();
        for event in &self.events {
            format_event_into(&mut out, event);
            out.push('\n');
        }
        out
    }
}

fn format_event_into(out: &mut String, event: &Event) {
    use core::fmt::Write;
    // Format matches design §15.2's dmesg example:
    //   [phase] message  (subsystem=..., severity=..., data.k=v)
    let _ = write!(out, "[{}] {}", event.phase, event.message);
    if let Some(sub) = &event.subsystem {
        let _ = write!(out, " (subsystem={sub})");
    }
    if event.severity != Severity::Info {
        let _ = write!(out, " [{}]", event.severity);
    }
    if !event.data.is_empty() {
        out.push_str(" {");
        let mut first = true;
        for (k, v) in &event.data {
            if !first {
                out.push_str(", ");
            }
            first = false;
            let _ = write!(out, "{k}={v}");
        }
        out.push('}');
    }
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = String::new();
        format_event_into(&mut buf, self);
        f.write_str(&buf)
    }
}

/// Convenience helper — build an event with typed data as a single
/// call site.
#[must_use]
pub fn boot(phase: impl Into<String>, message: impl Into<String>) -> Event {
    EventBuilder::new(phase, message).build()
}

/// Convenience helper — build an event with severity Warn.
#[must_use]
pub fn boot_warn(phase: impl Into<String>, message: impl Into<String>) -> Event {
    EventBuilder::new(phase, message)
        .with_severity(Severity::Warn)
        .build()
}

/// Convenience helper — build an event with severity Error.
#[must_use]
pub fn boot_error(phase: impl Into<String>, message: impl Into<String>) -> Event {
    EventBuilder::new(phase, message)
        .with_severity(Severity::Error)
        .build()
}

// Provide something small enough to double as an example. Not part of
// the design surface — dropped if callers want their own vocabulary.
impl Event {
    /// Look up a structured data value by key.
    #[must_use]
    pub fn data_get(&self, key: &str) -> Option<&str> {
        self.data.get(key).map(String::as_str)
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emit_assigns_monotonic_seq() {
        let mut log = BootstrapLog::new();
        assert!(log.is_empty());
        log.info("boot", "WasmOS bootstrap entered");
        log.info("probe", "SIMD supported");
        log.warn("probe", "threads unsupported");
        log.error("resolve", "native component model unavailable");

        let events = log.events();
        assert_eq!(events.len(), 4);
        assert_eq!(events[0].seq, 0);
        assert_eq!(events[1].seq, 1);
        assert_eq!(events[2].seq, 2);
        assert_eq!(events[3].seq, 3);
        assert_eq!(events[2].severity, Severity::Warn);
        assert_eq!(events[3].severity, Severity::Error);
    }

    #[test]
    fn builder_carries_subsystem_and_data() {
        let ev = EventBuilder::new("resolve", "selecting WasmCM for component-model")
            .with_subsystem("component-model")
            .with_data("provider", "wasmcm")
            .with_data("reason", "native CM unavailable")
            .build();
        assert_eq!(ev.subsystem.as_deref(), Some("component-model"));
        assert_eq!(ev.data_get("provider"), Some("wasmcm"));
        assert_eq!(ev.data_get("reason"), Some("native CM unavailable"));
        assert!(ev.data_get("missing").is_none());
    }

    #[test]
    fn drain_transfers_ownership() {
        let mut log = BootstrapLog::new();
        log.info("boot", "one");
        log.info("boot", "two");
        let drained = log.drain();
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0].message, "one");
    }

    #[test]
    fn dmesg_matches_expected_shape() {
        let mut log = BootstrapLog::new();
        log.info("boot", "WasmOS bootstrap entered");
        log.info("probe", "SIMD supported");
        log.warn("probe", "threads unsupported");
        log.emit(
            EventBuilder::new("resolve", "selecting WasmCM for component-model")
                .with_subsystem("component-model")
                .with_data("provider", "wasmcm")
                .build(),
        );

        let dump = log.dmesg_view();
        assert!(dump.contains("[boot] WasmOS bootstrap entered"));
        assert!(dump.contains("[probe] SIMD supported"));
        assert!(dump.contains("[probe] threads unsupported [warn]"));
        assert!(dump.contains(
            "[resolve] selecting WasmCM for component-model (subsystem=component-model) {provider=wasmcm}"
        ));
    }

    #[test]
    fn severity_tag_is_stable() {
        assert_eq!(Severity::Info.tag(), "info");
        assert_eq!(Severity::Warn.tag(), "warn");
        assert_eq!(Severity::Error.tag(), "error");
    }

    #[test]
    fn free_helpers_default_to_expected_severity() {
        assert_eq!(boot("boot", "x").severity, Severity::Info);
        assert_eq!(boot_warn("boot", "x").severity, Severity::Warn);
        assert_eq!(boot_error("boot", "x").severity, Severity::Error);
    }
}
