//! R0.1e — Restore telemetry and frontier metrics.
//!
//! Tracks chunk-level accounting for both memory and block
//! providers during snapshot restore.  Answers:
//!
//!   - How many chunks were prefetched vs fetched during HLT
//!     vs fetched during active execution?
//!   - What is the provider hit-rate breakdown?
//!   - When did the system cross each hydration frontier?
//!   - Is the hot-prefetch policy actually sufficient?

use std::time::Instant;

// ----------------------------------------------------------------
// Hydration state
// ----------------------------------------------------------------

/// Logical hydration states for a restore subsystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HydrationState {
    /// Nothing loaded yet.
    Unbound,
    /// Enough state loaded to resume execution.
    MinimallyResumable,
    /// Hot working set loaded, cold pages arriving.
    OperationallyWarm,
    /// All state fully materialized.
    FullyHydrated,
}

impl std::fmt::Display for HydrationState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unbound => write!(f, "unbound"),
            Self::MinimallyResumable => write!(f, "minimally-resumable"),
            Self::OperationallyWarm => write!(f, "operationally-warm"),
            Self::FullyHydrated => write!(f, "fully-hydrated"),
        }
    }
}

// ----------------------------------------------------------------
// Fetch context
// ----------------------------------------------------------------

/// When a chunk was fetched relative to execution state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchContext {
    /// Loaded during pre-resume prefetch (before first instruction).
    Prefetch,
    /// Loaded during HLT idle window (guest waiting for interrupt).
    HltIdle,
    /// Loaded during active execution (synchronous stall).
    ActiveExecution,
}

// ----------------------------------------------------------------
// Provider source
// ----------------------------------------------------------------

/// Which provider served a chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderSource {
    /// This snapshot's data.
    Current,
    /// Parent snapshot chain.
    Parent,
    /// Base image.
    BaseImage,
    /// Zero-fill (no I/O needed).
    ZeroFill,
}

impl std::fmt::Display for ProviderSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Current => write!(f, "current"),
            Self::Parent => write!(f, "parent"),
            Self::BaseImage => write!(f, "base-image"),
            Self::ZeroFill => write!(f, "zero-fill"),
        }
    }
}

// ----------------------------------------------------------------
// SubsystemTelemetry
// ----------------------------------------------------------------

/// Per-subsystem (memory or block) telemetry counters.
#[derive(Debug)]
pub struct SubsystemTelemetry {
    pub name: &'static str,
    /// Total chunks in this subsystem.
    pub total_chunks: u32,
    /// Chunks loaded during prefetch (before resume).
    pub prefetch_chunks: u32,
    pub prefetch_bytes: u64,
    /// Chunks loaded during HLT idle.
    pub hlt_chunks: u32,
    pub hlt_bytes: u64,
    /// Chunks loaded during active execution (stalls).
    pub active_chunks: u32,
    pub active_bytes: u64,
    /// Zero-fill chunks (no I/O).
    pub zero_chunks: u32,
    /// Provider breakdown.
    pub provider_current: u32,
    pub provider_parent: u32,
    pub provider_base: u32,
    /// State transitions with timestamps.
    pub state: HydrationState,
    pub time_to_resumable_us: Option<u64>,
    pub time_to_warm_us: Option<u64>,
    pub time_to_hydrated_us: Option<u64>,
    /// Internal clock.
    start: Instant,
}

impl SubsystemTelemetry {
    pub fn new(name: &'static str, total_chunks: u32) -> Self {
        Self {
            name,
            total_chunks,
            prefetch_chunks: 0,
            prefetch_bytes: 0,
            hlt_chunks: 0,
            hlt_bytes: 0,
            active_chunks: 0,
            active_bytes: 0,
            zero_chunks: 0,
            provider_current: 0,
            provider_parent: 0,
            provider_base: 0,
            state: HydrationState::Unbound,
            time_to_resumable_us: None,
            time_to_warm_us: None,
            time_to_hydrated_us: None,
            start: Instant::now(),
        }
    }

    /// Record a chunk fetch.
    pub fn record_fetch(
        &mut self,
        context: FetchContext,
        source: ProviderSource,
        bytes: u64,
    ) {
        match context {
            FetchContext::Prefetch => {
                self.prefetch_chunks += 1;
                self.prefetch_bytes += bytes;
            }
            FetchContext::HltIdle => {
                self.hlt_chunks += 1;
                self.hlt_bytes += bytes;
            }
            FetchContext::ActiveExecution => {
                self.active_chunks += 1;
                self.active_bytes += bytes;
            }
        }
        match source {
            ProviderSource::Current => self.provider_current += 1,
            ProviderSource::Parent => self.provider_parent += 1,
            ProviderSource::BaseImage => self.provider_base += 1,
            ProviderSource::ZeroFill => self.zero_chunks += 1,
        }
    }

    /// Record a batch of zero-fill chunks (no I/O).
    pub fn record_zero_fills(&mut self, count: u32) {
        self.zero_chunks += count;
    }

    /// Transition to a new hydration state.
    pub fn transition_to(&mut self, new_state: HydrationState) {
        if new_state <= self.state {
            return; // no backward transitions
        }
        let elapsed = self.start.elapsed().as_micros() as u64;
        match new_state {
            HydrationState::MinimallyResumable => {
                self.time_to_resumable_us = Some(elapsed);
            }
            HydrationState::OperationallyWarm => {
                self.time_to_warm_us = Some(elapsed);
            }
            HydrationState::FullyHydrated => {
                self.time_to_hydrated_us = Some(elapsed);
            }
            HydrationState::Unbound => {}
        }
        self.state = new_state;
    }

    /// Total chunks fetched (excluding zero-fill).
    pub fn fetched_chunks(&self) -> u32 {
        self.prefetch_chunks + self.hlt_chunks + self.active_chunks
    }

    /// Total bytes fetched.
    pub fn fetched_bytes(&self) -> u64 {
        self.prefetch_bytes + self.hlt_bytes + self.active_bytes
    }

    /// Emit a report line to stderr.
    pub fn report(&self) {
        eprintln!("v86 telemetry: === {} ===", self.name);
        eprintln!(
            "v86 telemetry:   total={} fetched={} zero={}",
            self.total_chunks,
            self.fetched_chunks(),
            self.zero_chunks,
        );
        eprintln!(
            "v86 telemetry:   prefetch: {} chunks / {} bytes",
            self.prefetch_chunks, self.prefetch_bytes,
        );
        eprintln!(
            "v86 telemetry:   hlt-idle: {} chunks / {} bytes",
            self.hlt_chunks, self.hlt_bytes,
        );
        eprintln!(
            "v86 telemetry:   active:   {} chunks / {} bytes",
            self.active_chunks, self.active_bytes,
        );
        eprintln!(
            "v86 telemetry:   providers: current={} parent={} base={}",
            self.provider_current, self.provider_parent, self.provider_base,
        );
        eprintln!(
            "v86 telemetry:   state: {}",
            self.state,
        );
        if let Some(us) = self.time_to_resumable_us {
            eprintln!(
                "v86 telemetry:   time-to-resumable: {:.2}ms",
                us as f64 / 1000.0,
            );
        }
        if let Some(us) = self.time_to_warm_us {
            eprintln!(
                "v86 telemetry:   time-to-warm: {:.2}ms",
                us as f64 / 1000.0,
            );
        }
        if let Some(us) = self.time_to_hydrated_us {
            eprintln!(
                "v86 telemetry:   time-to-hydrated: {:.2}ms",
                us as f64 / 1000.0,
            );
        }
    }
}

// ----------------------------------------------------------------
// RestoreTelemetry
// ----------------------------------------------------------------

/// Top-level telemetry container for the entire restore operation.
pub struct RestoreTelemetry {
    pub memory: SubsystemTelemetry,
    pub block: SubsystemTelemetry,
    pub memory_policy: String,
    pub block_policy: String,
    start: Instant,
}

impl RestoreTelemetry {
    pub fn new(memory_chunks: u32, block_chunks: u32) -> Self {
        Self {
            memory: SubsystemTelemetry::new("memory", memory_chunks),
            block: SubsystemTelemetry::new("block", block_chunks),
            memory_policy: String::new(),
            block_policy: String::new(),
            start: Instant::now(),
        }
    }

    /// Wall-clock elapsed since telemetry start.
    pub fn elapsed_us(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }

    /// Emit the full restore telemetry report.
    pub fn report(&self) {
        eprintln!(
            "v86 telemetry: wall-clock total: {:.2}ms",
            self.elapsed_us() as f64 / 1000.0,
        );
        if !self.memory_policy.is_empty() {
            eprintln!(
                "v86 telemetry: memory-policy: {}",
                self.memory_policy,
            );
        }
        self.memory.report();
        if self.block.total_chunks > 0 {
            if !self.block_policy.is_empty() {
                eprintln!(
                    "v86 telemetry: block-policy: {}",
                    self.block_policy,
                );
            }
            self.block.report();
        }
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsystem_new_defaults() {
        let t = SubsystemTelemetry::new("test", 64);
        assert_eq!(t.total_chunks, 64);
        assert_eq!(t.fetched_chunks(), 0);
        assert_eq!(t.fetched_bytes(), 0);
        assert_eq!(t.state, HydrationState::Unbound);
    }

    #[test]
    fn record_fetch_increments_counters() {
        let mut t = SubsystemTelemetry::new("test", 10);
        t.record_fetch(FetchContext::Prefetch, ProviderSource::Current, 65536);
        t.record_fetch(FetchContext::Prefetch, ProviderSource::Current, 65536);
        t.record_fetch(FetchContext::HltIdle, ProviderSource::Parent, 32768);

        assert_eq!(t.prefetch_chunks, 2);
        assert_eq!(t.prefetch_bytes, 131072);
        assert_eq!(t.hlt_chunks, 1);
        assert_eq!(t.hlt_bytes, 32768);
        assert_eq!(t.provider_current, 2);
        assert_eq!(t.provider_parent, 1);
        assert_eq!(t.fetched_chunks(), 3);
        assert_eq!(t.fetched_bytes(), 163840);
    }

    #[test]
    fn record_zero_fills() {
        let mut t = SubsystemTelemetry::new("test", 64);
        t.record_zero_fills(30);
        assert_eq!(t.zero_chunks, 30);
    }

    #[test]
    fn state_transitions_forward_only() {
        let mut t = SubsystemTelemetry::new("test", 10);
        t.transition_to(HydrationState::MinimallyResumable);
        assert_eq!(t.state, HydrationState::MinimallyResumable);
        assert!(t.time_to_resumable_us.is_some());

        t.transition_to(HydrationState::OperationallyWarm);
        assert_eq!(t.state, HydrationState::OperationallyWarm);
        assert!(t.time_to_warm_us.is_some());

        // Backward transition is a no-op.
        t.transition_to(HydrationState::MinimallyResumable);
        assert_eq!(t.state, HydrationState::OperationallyWarm);
    }

    #[test]
    fn transition_to_fully_hydrated() {
        let mut t = SubsystemTelemetry::new("test", 10);
        t.transition_to(HydrationState::FullyHydrated);
        assert!(t.time_to_hydrated_us.is_some());
        assert_eq!(t.state, HydrationState::FullyHydrated);
    }

    #[test]
    fn active_execution_fetch_tracking() {
        let mut t = SubsystemTelemetry::new("test", 5);
        t.record_fetch(FetchContext::ActiveExecution, ProviderSource::Current, 4096);
        assert_eq!(t.active_chunks, 1);
        assert_eq!(t.active_bytes, 4096);
    }

    #[test]
    fn restore_telemetry_new() {
        let rt = RestoreTelemetry::new(64, 4);
        assert_eq!(rt.memory.total_chunks, 64);
        assert_eq!(rt.block.total_chunks, 4);
    }

    #[test]
    fn report_no_panic() {
        let mut rt = RestoreTelemetry::new(2, 0);
        rt.memory.record_fetch(FetchContext::Prefetch, ProviderSource::Current, 100);
        rt.memory.transition_to(HydrationState::MinimallyResumable);
        rt.report();
    }

    #[test]
    fn hydration_state_display() {
        assert_eq!(HydrationState::Unbound.to_string(), "unbound");
        assert_eq!(HydrationState::MinimallyResumable.to_string(), "minimally-resumable");
        assert_eq!(HydrationState::OperationallyWarm.to_string(), "operationally-warm");
        assert_eq!(HydrationState::FullyHydrated.to_string(), "fully-hydrated");
    }

    #[test]
    fn provider_source_display() {
        assert_eq!(ProviderSource::Current.to_string(), "current");
        assert_eq!(ProviderSource::Parent.to_string(), "parent");
        assert_eq!(ProviderSource::BaseImage.to_string(), "base-image");
        assert_eq!(ProviderSource::ZeroFill.to_string(), "zero-fill");
    }
}
