//! §41/§42/§43 Resource limits + threading + memory accounting.
//!
//! Applications hand the adapter a [`ResourceLimits`] object;
//! the adapter refuses to load or infer past those bounds.
//! Every field is optional — `None` = no cap, matching the
//! spec's "configurable" language.
//!
//! Threading budget is expressed as `total_thread_budget` (a
//! ceiling on `num_streams * inference_num_threads`) so
//! Cognition can prevent OpenVINO from oversubscribing when
//! multiple engines run in the same process.
//!
//! Memory accounting is out-of-band — the adapter reports the
//! resident cost of a compiled model through [`MemoryReport`]
//! after load so a planner can decide whether to keep it or
//! evict.

use std::time::Duration;

/// Configurable resource caps per spec §41.
///
/// Every field is optional — `None` = no cap.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ResourceLimits {
    /// Max size (in bytes) of the raw model artifact accepted by
    /// `load`. A model bigger than this is rejected before the
    /// plugin ever sees the bytes.
    pub max_model_bytes: Option<u64>,
    /// Max size (in bytes) of any single tensor accepted by
    /// `infer`.
    pub max_tensor_bytes: Option<u64>,
    /// Max sum of resident memory across every compiled model
    /// under one engine instance.
    pub max_total_model_memory: Option<u64>,
    /// Max wall-clock time the compile pass may take.
    pub max_compile_time: Option<Duration>,
    /// Max wall-clock time a single `infer` may take.
    pub max_inference_duration: Option<Duration>,
    /// Max concurrent `infer` calls the adapter accepts. Extra
    /// callers block until the count drops.
    pub max_concurrent_requests: Option<u32>,
    /// Max total bytes in the OpenVINO plugin's on-disk cache
    /// dir (§21). Eviction is up to the caller.
    pub max_cache_size: Option<u64>,
    /// Cognition-side thread budget = ceiling on
    /// `num_streams * inference_num_threads`. Prevents
    /// oversubscription when multiple engines run in the same
    /// process (§42).
    pub total_thread_budget: Option<u32>,
}

/// Failure modes raised when a request exceeds a
/// [`ResourceLimits`] cap.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LimitViolation {
    ModelTooLarge { bytes: u64, cap: u64 },
    TensorTooLarge { bytes: u64, cap: u64 },
    TotalModelMemoryExceeded { bytes: u64, cap: u64 },
    CompileTimeExceeded { elapsed: Duration, cap: Duration },
    InferenceTimeExceeded { elapsed: Duration, cap: Duration },
    ConcurrencyExceeded { in_flight: u32, cap: u32 },
    CacheTooLarge { bytes: u64, cap: u64 },
    ThreadBudgetExceeded { requested: u32, cap: u32 },
}

impl std::fmt::Display for LimitViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ModelTooLarge { bytes, cap } => {
                write!(f, "model bytes {bytes} exceed cap {cap}")
            }
            Self::TensorTooLarge { bytes, cap } => {
                write!(f, "tensor bytes {bytes} exceed cap {cap}")
            }
            Self::TotalModelMemoryExceeded { bytes, cap } => write!(
                f,
                "total model memory {bytes} would exceed cap {cap}"
            ),
            Self::CompileTimeExceeded { elapsed, cap } => write!(
                f,
                "compile elapsed {elapsed:?} exceeds cap {cap:?}"
            ),
            Self::InferenceTimeExceeded { elapsed, cap } => write!(
                f,
                "inference elapsed {elapsed:?} exceeds cap {cap:?}"
            ),
            Self::ConcurrencyExceeded { in_flight, cap } => write!(
                f,
                "concurrent requests {in_flight} exceed cap {cap}"
            ),
            Self::CacheTooLarge { bytes, cap } => {
                write!(f, "cache bytes {bytes} exceed cap {cap}")
            }
            Self::ThreadBudgetExceeded { requested, cap } => write!(
                f,
                "requested thread budget {requested} exceeds cap {cap}"
            ),
        }
    }
}

impl std::error::Error for LimitViolation {}

impl ResourceLimits {
    /// Reject a load whose artifact exceeds `max_model_bytes`.
    pub fn check_model_bytes(&self, bytes: u64) -> Result<(), LimitViolation> {
        if let Some(cap) = self.max_model_bytes {
            if bytes > cap {
                return Err(LimitViolation::ModelTooLarge { bytes, cap });
            }
        }
        Ok(())
    }

    /// Reject an infer whose tensor exceeds `max_tensor_bytes`.
    pub fn check_tensor_bytes(&self, bytes: u64) -> Result<(), LimitViolation> {
        if let Some(cap) = self.max_tensor_bytes {
            if bytes > cap {
                return Err(LimitViolation::TensorTooLarge { bytes, cap });
            }
        }
        Ok(())
    }

    /// Reject a compile whose wall-clock exceeded
    /// `max_compile_time`.
    pub fn check_compile_time(&self, elapsed: Duration) -> Result<(), LimitViolation> {
        if let Some(cap) = self.max_compile_time {
            if elapsed > cap {
                return Err(LimitViolation::CompileTimeExceeded { elapsed, cap });
            }
        }
        Ok(())
    }

    /// Reject an infer whose wall-clock exceeded
    /// `max_inference_duration`.
    pub fn check_inference_time(&self, elapsed: Duration) -> Result<(), LimitViolation> {
        if let Some(cap) = self.max_inference_duration {
            if elapsed > cap {
                return Err(LimitViolation::InferenceTimeExceeded { elapsed, cap });
            }
        }
        Ok(())
    }

    /// Reject a stream/thread config whose product exceeds
    /// `total_thread_budget`.
    pub fn check_thread_budget(
        &self,
        num_streams: u32,
        infer_num_threads: u32,
    ) -> Result<(), LimitViolation> {
        if let Some(cap) = self.total_thread_budget {
            let requested = num_streams.saturating_mul(infer_num_threads.max(1));
            if requested > cap {
                return Err(LimitViolation::ThreadBudgetExceeded { requested, cap });
            }
        }
        Ok(())
    }

    /// Reject an in-flight count that would exceed
    /// `max_concurrent_requests`.
    pub fn check_concurrency(&self, in_flight: u32) -> Result<(), LimitViolation> {
        if let Some(cap) = self.max_concurrent_requests {
            if in_flight > cap {
                return Err(LimitViolation::ConcurrencyExceeded { in_flight, cap });
            }
        }
        Ok(())
    }
}

/// §43 Memory accounting — a snapshot the adapter emits after
/// a successful compile so a planner can decide whether to keep
/// the compiled model or evict it under pressure.
///
/// Every field is optional because the OpenVINO plugin doesn't
/// always expose the breakdown — `resident_bytes` is populated
/// on best-effort.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MemoryReport {
    /// Raw model bytes retained by the plugin after compile.
    pub model_bytes: Option<u64>,
    /// Compiled model resident bytes.
    pub compiled_bytes: Option<u64>,
    /// Request-pool bytes (activations + workspace).
    pub request_pool_bytes: Option<u64>,
    /// Sum of the above where reported.
    pub resident_bytes: Option<u64>,
}

impl MemoryReport {
    /// Add two reports together field-by-field for a
    /// multi-model planner budget.
    pub fn combined(&self, other: &Self) -> Self {
        fn add(a: Option<u64>, b: Option<u64>) -> Option<u64> {
            match (a, b) {
                (Some(x), Some(y)) => Some(x.saturating_add(y)),
                (Some(x), None) | (None, Some(x)) => Some(x),
                (None, None) => None,
            }
        }
        Self {
            model_bytes: add(self.model_bytes, other.model_bytes),
            compiled_bytes: add(self.compiled_bytes, other.compiled_bytes),
            request_pool_bytes: add(self.request_pool_bytes, other.request_pool_bytes),
            resident_bytes: add(self.resident_bytes, other.resident_bytes),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_bytes_within_cap_ok() {
        let limits = ResourceLimits {
            max_model_bytes: Some(1_000),
            ..Default::default()
        };
        assert!(limits.check_model_bytes(999).is_ok());
        assert!(limits.check_model_bytes(1_000).is_ok());
        assert_eq!(
            limits.check_model_bytes(1_001),
            Err(LimitViolation::ModelTooLarge {
                bytes: 1_001,
                cap: 1_000
            })
        );
    }

    #[test]
    fn no_cap_never_fails() {
        let limits = ResourceLimits::default();
        assert!(limits.check_model_bytes(u64::MAX).is_ok());
        assert!(limits.check_tensor_bytes(u64::MAX).is_ok());
        assert!(limits.check_compile_time(Duration::from_secs(1_000)).is_ok());
        assert!(limits.check_concurrency(u32::MAX).is_ok());
    }

    #[test]
    fn compile_time_cap_enforced() {
        let limits = ResourceLimits {
            max_compile_time: Some(Duration::from_millis(500)),
            ..Default::default()
        };
        assert!(limits.check_compile_time(Duration::from_millis(499)).is_ok());
        assert!(limits.check_compile_time(Duration::from_millis(500)).is_ok());
        assert!(matches!(
            limits.check_compile_time(Duration::from_millis(501)),
            Err(LimitViolation::CompileTimeExceeded { .. })
        ));
    }

    #[test]
    fn thread_budget_enforced_multiplicatively() {
        let limits = ResourceLimits {
            total_thread_budget: Some(16),
            ..Default::default()
        };
        // 4 streams × 4 threads = 16 (ok)
        assert!(limits.check_thread_budget(4, 4).is_ok());
        // 4 streams × 5 threads = 20 (over)
        assert!(matches!(
            limits.check_thread_budget(4, 5),
            Err(LimitViolation::ThreadBudgetExceeded { requested: 20, cap: 16 })
        ));
    }

    #[test]
    fn concurrency_cap_enforced() {
        let limits = ResourceLimits {
            max_concurrent_requests: Some(2),
            ..Default::default()
        };
        assert!(limits.check_concurrency(2).is_ok());
        assert!(matches!(
            limits.check_concurrency(3),
            Err(LimitViolation::ConcurrencyExceeded { in_flight: 3, cap: 2 })
        ));
    }

    #[test]
    fn memory_report_combines_field_by_field() {
        let a = MemoryReport {
            resident_bytes: Some(1_000),
            model_bytes: Some(500),
            ..Default::default()
        };
        let b = MemoryReport {
            resident_bytes: Some(2_000),
            model_bytes: None,
            compiled_bytes: Some(700),
            ..Default::default()
        };
        let sum = a.combined(&b);
        assert_eq!(sum.resident_bytes, Some(3_000));
        assert_eq!(sum.model_bytes, Some(500));
        assert_eq!(sum.compiled_bytes, Some(700));
        assert_eq!(sum.request_pool_bytes, None);
    }

    #[test]
    fn limit_violation_implements_error() {
        let v = LimitViolation::ModelTooLarge { bytes: 5, cap: 4 };
        let _: &dyn std::error::Error = &v;
        assert_eq!(format!("{v}"), "model bytes 5 exceed cap 4");
    }
}
