//! Console stability subsystem — C0/C1/C2.
//!
//! Console is an explicit resource with lifecycle, transport, and
//! transcript. This module replaces the implicit "machine started +
//! browser connected + stdio exists" model with diagnosable
//! state-transition semantics.
//!
//! Three layers:
//!   C0 — Structured events (instrumentation)
//!   C1 — Backend state machine (readiness gates)
//!   C2 — Replayable transcript (sequenced output)

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

// ================================================================
// C0 — Structured console events
// ================================================================

/// Console lifecycle event kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsoleEventKind {
    /// Session created, console resource allocated.
    Created,
    /// Transport connected (stdin fd opened / SAB allocated).
    TransportConnected,
    /// PTY opened (UART DRIVER_READY flipped true).
    PtyOpened,
    /// Guest init process detected (past warmup cycles).
    ProcessSpawned,
    /// First non-empty output from guest.
    FirstOutput,
    /// First stdin byte accepted and delivered to guest.
    FirstInputAccepted,
    /// Console fully interactive (output + input + pty confirmed).
    Interactive,
    /// Output stall or recoverable error.
    Degraded,
    /// Normal shutdown.
    Closed,
    /// Unrecoverable error.
    Error,
}

/// A structured console lifecycle event.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ConsoleEvent {
    pub kind: ConsoleEventKind,
    pub generation: u32,
    pub timestamp_ms: u64,
    pub reason: String,
}

// Global event state
static EVENTS: Mutex<VecDeque<ConsoleEvent>> = Mutex::new(VecDeque::new());
static GENERATION: AtomicU32 = AtomicU32::new(0);
static FIRST_OUTPUT_SEEN: AtomicBool = AtomicBool::new(false);
static FIRST_INPUT_SEEN: AtomicBool = AtomicBool::new(false);
static PTY_OPENED: AtomicBool = AtomicBool::new(false);

/// Initialize a new console session. Resets all state, bumps generation.
pub fn init_session() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
    FIRST_OUTPUT_SEEN.store(false, Ordering::Relaxed);
    FIRST_INPUT_SEEN.store(false, Ordering::Relaxed);
    PTY_OPENED.store(false, Ordering::Relaxed);
    STATE.store(ConsoleState::Created as u8, Ordering::Relaxed);
    EVENTS.lock().unwrap().clear();
    TRANSCRIPT.lock().unwrap().clear();
    emit(ConsoleEventKind::Created, "session initialized");
}

/// Emit a console event.
pub fn emit(kind: ConsoleEventKind, reason: &str) {
    let event = ConsoleEvent {
        kind,
        generation: GENERATION.load(Ordering::Relaxed),
        timestamp_ms: now_ms(),
        reason: reason.into(),
    };
    EVENTS.lock().unwrap().push_back(event);
}

/// Drain all pending events (same pattern as uart::take_tx_log).
pub fn take_events() -> Vec<ConsoleEvent> {
    let mut guard = EVENTS.lock().unwrap();
    guard.drain(..).collect()
}

/// Serialize events to the sideband format for stderr transport.
/// Each event becomes: \x00EVT:{json}\n
pub fn format_sideband_events(events: &[ConsoleEvent]) -> Vec<u8> {
    let mut buf = Vec::new();
    for event in events {
        if let Ok(json) = serde_json::to_string(event) {
            buf.push(0x00);
            buf.extend_from_slice(b"EVT:");
            buf.extend_from_slice(json.as_bytes());
            buf.push(b'\n');
        }
    }
    buf
}

/// Record that first output was seen. Emits FirstOutput event once.
/// Returns true if this was the first time.
pub fn mark_first_output(byte_count: usize) -> bool {
    if FIRST_OUTPUT_SEEN.compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        emit(ConsoleEventKind::FirstOutput, &format!("{} bytes", byte_count));
        check_interactive();
        true
    } else {
        false
    }
}

/// Record that first input was accepted. Emits FirstInputAccepted once.
/// Returns true if this was the first time.
pub fn mark_first_input() -> bool {
    if FIRST_INPUT_SEEN.compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        emit(ConsoleEventKind::FirstInputAccepted, "first stdin byte delivered");
        check_interactive();
        true
    } else {
        false
    }
}

/// Record that UART driver became ready. Emits PtyOpened once.
pub fn mark_pty_opened() {
    if PTY_OPENED.compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        emit(ConsoleEventKind::PtyOpened, "UART driver ready");
        let _ = transition(ConsoleState::StdioAttached, "UART DRIVER_READY");
        check_interactive();
    }
}

/// Check if conditions for Interactive are met.
///
/// Requires: PTY_OPENED + FIRST_OUTPUT (machine is producing output).
/// Does NOT require FIRST_INPUT — that would create a deadlock since
/// the input gate blocks delivery until Interactive is reached.
fn check_interactive() {
    if FIRST_OUTPUT_SEEN.load(Ordering::Relaxed)
        && PTY_OPENED.load(Ordering::Relaxed)
    {
        let cur = current_state();
        if cur != ConsoleState::Interactive && cur != ConsoleState::Closed && cur != ConsoleState::Failed {
            let _ = transition(ConsoleState::Interactive, "output + pty confirmed");
        }
    }
}

// ================================================================
// C1 — Console state machine
// ================================================================

/// Console lifecycle states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum ConsoleState {
    /// Session created, resources allocated.
    Created = 0,
    /// Transport being set up (stdin fd, SAB).
    Resolving = 1,
    /// Snapshot restore in progress.
    Hydrating = 2,
    /// CPU running, pre-driver-ready.
    RuntimeStarting = 3,
    /// UART driver ready (DRIVER_READY = true).
    StdioAttached = 4,
    /// Guest init process running.
    ProcessStarting = 5,
    /// Fully interactive — input allowed.
    Interactive = 6,
    /// Output stall or recoverable error.
    Degraded = 7,
    /// Normal shutdown.
    Closed = 8,
    /// Unrecoverable error.
    Failed = 9,
}

impl ConsoleState {
    fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Created,
            1 => Self::Resolving,
            2 => Self::Hydrating,
            3 => Self::RuntimeStarting,
            4 => Self::StdioAttached,
            5 => Self::ProcessStarting,
            6 => Self::Interactive,
            7 => Self::Degraded,
            8 => Self::Closed,
            9 => Self::Failed,
            _ => Self::Failed,
        }
    }
}

static STATE: AtomicU8 = AtomicU8::new(ConsoleState::Created as u8);

/// Get the current console state.
pub fn current_state() -> ConsoleState {
    ConsoleState::from_u8(STATE.load(Ordering::Relaxed))
}

/// Transition to a new console state. Returns Err if the transition
/// is not allowed from the current state.
pub fn transition(new: ConsoleState, reason: &str) -> Result<ConsoleState, String> {
    let old = current_state();

    // Terminal states: Closed and Failed cannot transition out
    if old == ConsoleState::Closed || old == ConsoleState::Failed {
        return Err(format!("cannot transition from {:?} to {:?}", old, new));
    }

    // Closed and Failed are always allowed from any non-terminal state
    if new == ConsoleState::Closed || new == ConsoleState::Failed {
        STATE.store(new as u8, Ordering::Relaxed);
        let kind = if new == ConsoleState::Closed {
            ConsoleEventKind::Closed
        } else {
            ConsoleEventKind::Error
        };
        emit(kind, reason);
        return Ok(new);
    }

    // Degraded ↔ Interactive bidirectional
    if old == ConsoleState::Degraded && new == ConsoleState::Interactive {
        STATE.store(new as u8, Ordering::Relaxed);
        emit(ConsoleEventKind::Interactive, reason);
        return Ok(new);
    }
    if old == ConsoleState::Interactive && new == ConsoleState::Degraded {
        STATE.store(new as u8, Ordering::Relaxed);
        emit(ConsoleEventKind::Degraded, reason);
        return Ok(new);
    }

    // Forward-only progression (new must be > old in ordinal)
    if (new as u8) > (old as u8) {
        STATE.store(new as u8, Ordering::Relaxed);
        // Emit corresponding event for significant transitions
        let kind = match new {
            ConsoleState::Resolving => ConsoleEventKind::TransportConnected,
            ConsoleState::RuntimeStarting => ConsoleEventKind::ProcessSpawned,
            ConsoleState::StdioAttached => ConsoleEventKind::PtyOpened,
            ConsoleState::ProcessStarting => ConsoleEventKind::ProcessSpawned,
            ConsoleState::Interactive => ConsoleEventKind::Interactive,
            _ => return Ok(new), // no event for intermediate states
        };
        emit(kind, reason);
        return Ok(new);
    }

    Err(format!("illegal transition: {:?} -> {:?}", old, new))
}

/// Whether input is allowed (only in Interactive state).
pub fn is_input_allowed() -> bool {
    current_state() == ConsoleState::Interactive
}

// ================================================================
// C2 — Replayable transcript
// ================================================================

/// Maximum transcript buffer size in bytes.
const TRANSCRIPT_CAPACITY: usize = 65536;

/// A sequenced output frame.
#[derive(Debug, Clone)]
struct TranscriptFrame {
    seq: u64,
    data: Vec<u8>,
}

/// Bounded output transcript with sequence numbers.
struct TranscriptBuffer {
    frames: VecDeque<TranscriptFrame>,
    total_bytes: usize,
    next_seq: u64,
}

impl TranscriptBuffer {
    const fn new() -> Self {
        Self {
            frames: VecDeque::new(),
            total_bytes: 0,
            next_seq: 1,
        }
    }

    fn clear(&mut self) {
        self.frames.clear();
        self.total_bytes = 0;
        self.next_seq = 1;
    }

    fn push(&mut self, data: &[u8]) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.total_bytes += data.len();
        self.frames.push_back(TranscriptFrame {
            seq,
            data: data.to_vec(),
        });
        // Evict oldest frames to stay under capacity
        while self.total_bytes > TRANSCRIPT_CAPACITY && self.frames.len() > 1 {
            if let Some(old) = self.frames.pop_front() {
                self.total_bytes -= old.data.len();
            }
        }
        seq
    }

    fn replay_since(&self, last_seen_seq: u64) -> Vec<(u64, Vec<u8>)> {
        self.frames
            .iter()
            .filter(|f| f.seq > last_seen_seq)
            .map(|f| (f.seq, f.data.clone()))
            .collect()
    }
}

static TRANSCRIPT: Mutex<TranscriptBuffer> = Mutex::new(TranscriptBuffer::new());
static CURRENT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Record output in the transcript. Returns the sequence number.
pub fn record_output(data: &[u8]) -> u64 {
    if data.is_empty() {
        return CURRENT_SEQ.load(Ordering::Relaxed);
    }
    let mut buf = TRANSCRIPT.lock().unwrap();
    let seq = buf.push(data);
    CURRENT_SEQ.store(seq, Ordering::Relaxed);
    seq
}

/// Replay transcript frames since the given sequence number.
pub fn replay_since(last_seen_seq: u64) -> Vec<(u64, Vec<u8>)> {
    TRANSCRIPT.lock().unwrap().replay_since(last_seen_seq)
}

/// Get the current (most recent) sequence number.
pub fn current_seq() -> u64 {
    CURRENT_SEQ.load(Ordering::Relaxed)
}

// ================================================================
// Helpers
// ================================================================

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Tests must run serially since they share global state.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset_state() -> std::sync::MutexGuard<'static, ()> {
        let guard = TEST_LOCK.lock().unwrap();
        STATE.store(ConsoleState::Created as u8, Ordering::Relaxed);
        FIRST_OUTPUT_SEEN.store(false, Ordering::Relaxed);
        FIRST_INPUT_SEEN.store(false, Ordering::Relaxed);
        PTY_OPENED.store(false, Ordering::Relaxed);
        EVENTS.lock().unwrap().clear();
        TRANSCRIPT.lock().unwrap().clear();
        CURRENT_SEQ.store(0, Ordering::Relaxed);
        guard
    }

    // -- C0: Events --

    #[test]
    fn emit_and_take_events() {
        let _g = reset_state();
        emit(ConsoleEventKind::Created, "test");
        emit(ConsoleEventKind::PtyOpened, "ready");
        let events = take_events();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, ConsoleEventKind::Created);
        assert_eq!(events[1].kind, ConsoleEventKind::PtyOpened);
        // Drain empties the queue
        assert!(take_events().is_empty());
    }

    #[test]
    fn event_generation_increments() {
        let _g = reset_state();
        let g1 = GENERATION.load(Ordering::Relaxed);
        init_session();
        let g2 = GENERATION.load(Ordering::Relaxed);
        assert!(g2 > g1);
        let events = take_events();
        assert!(!events.is_empty());
        assert_eq!(events[0].generation, g2);
    }

    #[test]
    fn first_output_emits_once() {
        let _g = reset_state();
        assert!(mark_first_output(42));
        assert!(!mark_first_output(100)); // second call returns false
        let events = take_events();
        let first_outputs: Vec<_> = events.iter()
            .filter(|e| e.kind == ConsoleEventKind::FirstOutput)
            .collect();
        assert_eq!(first_outputs.len(), 1);
        assert!(first_outputs[0].reason.contains("42"));
    }

    #[test]
    fn first_input_emits_once() {
        let _g = reset_state();
        assert!(mark_first_input());
        assert!(!mark_first_input());
        let events = take_events();
        let inputs: Vec<_> = events.iter()
            .filter(|e| e.kind == ConsoleEventKind::FirstInputAccepted)
            .collect();
        assert_eq!(inputs.len(), 1);
    }

    #[test]
    fn sideband_format() {
        let _g = reset_state();
        emit(ConsoleEventKind::Created, "test");
        let events = take_events();
        let bytes = format_sideband_events(&events);
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.starts_with("\x00EVT:"));
        assert!(text.contains("\"kind\":\"created\""));
        assert!(text.ends_with('\n'));
    }

    // -- C1: State machine --

    #[test]
    fn forward_transitions_succeed() {
        let _g = reset_state();
        assert!(transition(ConsoleState::Resolving, "test").is_ok());
        assert_eq!(current_state(), ConsoleState::Resolving);
        assert!(transition(ConsoleState::RuntimeStarting, "test").is_ok());
        assert!(transition(ConsoleState::StdioAttached, "test").is_ok());
        assert!(transition(ConsoleState::ProcessStarting, "test").is_ok());
        assert!(transition(ConsoleState::Interactive, "test").is_ok());
        assert_eq!(current_state(), ConsoleState::Interactive);
    }

    #[test]
    fn backward_transitions_rejected() {
        let _g = reset_state();
        transition(ConsoleState::Interactive, "test").unwrap();
        assert!(transition(ConsoleState::Resolving, "back").is_err());
        assert_eq!(current_state(), ConsoleState::Interactive);
    }

    #[test]
    fn closed_is_terminal() {
        let _g = reset_state();
        transition(ConsoleState::Closed, "done").unwrap();
        assert!(transition(ConsoleState::Interactive, "reopen").is_err());
    }

    #[test]
    fn failed_is_terminal() {
        let _g = reset_state();
        transition(ConsoleState::Failed, "crash").unwrap();
        assert!(transition(ConsoleState::Created, "reset").is_err());
    }

    #[test]
    fn degraded_interactive_bidirectional() {
        let _g = reset_state();
        transition(ConsoleState::Interactive, "up").unwrap();
        assert!(transition(ConsoleState::Degraded, "stall").is_ok());
        assert_eq!(current_state(), ConsoleState::Degraded);
        assert!(transition(ConsoleState::Interactive, "recovered").is_ok());
        assert_eq!(current_state(), ConsoleState::Interactive);
    }

    #[test]
    fn closed_from_any_state() {
        let _g = reset_state();
        transition(ConsoleState::Resolving, "test").unwrap();
        assert!(transition(ConsoleState::Closed, "shutdown").is_ok());
    }

    #[test]
    fn input_allowed_only_interactive() {
        let _g = reset_state();
        assert!(!is_input_allowed());
        transition(ConsoleState::Interactive, "test").unwrap();
        assert!(is_input_allowed());
        transition(ConsoleState::Degraded, "stall").unwrap();
        assert!(!is_input_allowed());
    }

    #[test]
    fn interactive_auto_transition() {
        let _g = reset_state();
        // Need to be past Created for check_interactive to work
        transition(ConsoleState::Resolving, "test").unwrap();
        transition(ConsoleState::RuntimeStarting, "test").unwrap();
        transition(ConsoleState::StdioAttached, "test").unwrap();
        transition(ConsoleState::ProcessStarting, "test").unwrap();
        // Interactive requires PTY_OPENED + FIRST_OUTPUT (not FIRST_INPUT)
        mark_pty_opened(); // already at StdioAttached, won't double-emit
        PTY_OPENED.store(true, Ordering::Relaxed); // ensure set
        mark_first_output(10);
        // Should be Interactive without needing first input
        assert_eq!(current_state(), ConsoleState::Interactive);
        // First input is recorded but not required for Interactive
        mark_first_input();
        assert_eq!(current_state(), ConsoleState::Interactive);
    }

    // -- C2: Transcript --

    #[test]
    fn transcript_push_and_replay() {
        let _g = reset_state();
        let s1 = record_output(b"hello ");
        let s2 = record_output(b"world");
        assert_eq!(s1, 1);
        assert_eq!(s2, 2);
        assert_eq!(current_seq(), 2);

        let all = replay_since(0);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].0, 1);
        assert_eq!(all[0].1, b"hello ");
        assert_eq!(all[1].0, 2);
        assert_eq!(all[1].1, b"world");

        let partial = replay_since(1);
        assert_eq!(partial.len(), 1);
        assert_eq!(partial[0].0, 2);
    }

    #[test]
    fn transcript_empty_ignored() {
        let _g = reset_state();
        let s = record_output(b"");
        assert_eq!(s, 0); // no-op returns current seq
        assert!(replay_since(0).is_empty());
    }

    #[test]
    fn transcript_eviction() {
        let _g = reset_state();
        // Push more than TRANSCRIPT_CAPACITY bytes
        let chunk = vec![0xAA; 1024]; // 1KB chunks
        for _ in 0..100 { // 100KB total
            record_output(&chunk);
        }
        let buf = TRANSCRIPT.lock().unwrap();
        assert!(buf.total_bytes <= TRANSCRIPT_CAPACITY + 1024); // within capacity + one frame
        assert!(buf.frames.len() < 100); // some were evicted
        // First frame's seq should be > 1 (old frames dropped)
        assert!(buf.frames.front().unwrap().seq > 1);
    }

    #[test]
    fn transcript_replay_after_eviction() {
        let _g = reset_state();
        let chunk = vec![0xBB; 1024];
        let mut last_seq = 0;
        for _ in 0..100 {
            last_seq = record_output(&chunk);
        }
        // Replaying from seq 0 should only return surviving frames
        let replay = replay_since(0);
        assert!(!replay.is_empty());
        assert!(replay.len() < 100);
        // Replaying from a recent seq should return just the tail
        let recent = replay_since(last_seq - 5);
        assert!(recent.len() <= 5);
    }
}
