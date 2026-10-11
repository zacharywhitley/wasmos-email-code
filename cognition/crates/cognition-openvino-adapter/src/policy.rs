//! §13 Heterogeneous execution + §37 Fallback policy — the
//! Cognition-side declarative shape a caller sets to express
//! **intent**, without leaking OpenVINO vocabulary.
//!
//! The runtime translates an [`ExecutionPolicy`] into concrete
//! OpenVINO device strings ("HETERO:GPU,CPU" when
//! `allow_partitioning=true` and both are preferred; a single
//! `"GPU.0"` when only one device is listed). [`FallbackChain`]
//! records the ordered list of devices to try when the
//! preferred one is unavailable or the load fails.

use crate::{DeviceClass, ExecutionIntent, MetaDevice};

/// Application-level execution policy per spec §13.
///
/// Callers describe *what they want* — a `preferred_devices`
/// priority list and a partitioning permission — and the
/// adapter decides whether to render that as a concrete device
/// or an OpenVINO meta-device (`HETERO:...`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionPolicy {
    /// Ordered preference — the first device the adapter can
    /// satisfy is used. Later entries are surfaced through
    /// [`FallbackChain`] when the earlier ones fail.
    pub preferred_devices: Vec<DeviceClass>,
    /// If true and the model has ops the preferred device can't
    /// run, the adapter may partition the graph across preferred
    /// + fallback devices (`HETERO:GPU,CPU`). If false, no
    /// partitioning — an unsupported op forces a full fallback.
    pub allow_partitioning: bool,
    /// Application intent. Drives the OpenVINO `PERFORMANCE_HINT`
    /// value and biases device selection when
    /// `preferred_devices` is ambiguous.
    pub intent: ExecutionIntent,
}

impl Default for ExecutionPolicy {
    /// Sensible default: CPU only, no partitioning, Balanced
    /// intent. Matches the current adapter behaviour when no
    /// policy is set.
    fn default() -> Self {
        Self {
            preferred_devices: vec![DeviceClass::Cpu],
            allow_partitioning: false,
            intent: ExecutionIntent::default(),
        }
    }
}

impl ExecutionPolicy {
    /// Convenience builder for a single-device policy.
    pub fn single(class: DeviceClass) -> Self {
        Self {
            preferred_devices: vec![class],
            allow_partitioning: false,
            intent: ExecutionIntent::default(),
        }
    }

    /// Render the policy into the OpenVINO device string that
    /// best expresses it, given a list of concrete devices
    /// currently advertised by the plugin (typically obtained
    /// from [`crate::descriptors_from_raw_list`]).
    ///
    /// Rules:
    ///
    /// - If no preferred device matches any advertised device,
    ///   returns `Err(PolicyRenderError::NoPreferredAvailable)`.
    /// - Single preferred + single matching device → that
    ///   device's raw string (`"GPU.0"`).
    /// - Multiple preferred, `allow_partitioning=false` → the
    ///   FIRST match's raw string (fallback preferences go into
    ///   [`FallbackChain`] instead).
    /// - Multiple preferred, `allow_partitioning=true` →
    ///   `MetaDevice::Hetero(...)` of every matching device's
    ///   raw string, in preference order.
    ///
    /// The rendered string is what the caller passes to
    /// [`crate::OpenVinoEngine::with_device`].
    pub fn render<'a, I, S>(&self, advertised: I) -> Result<String, PolicyRenderError>
    where
        I: IntoIterator<Item = &'a S>,
        S: AsRef<str> + 'a + ?Sized,
    {
        let advertised: Vec<&str> = advertised.into_iter().map(|s| s.as_ref()).collect();
        let mut matching: Vec<&str> = Vec::new();
        for pref in &self.preferred_devices {
            for a in &advertised {
                if devclass_of_raw(a) == *pref && !matching.contains(a) {
                    matching.push(*a);
                }
            }
        }
        if matching.is_empty() {
            return Err(PolicyRenderError::NoPreferredAvailable);
        }
        if !self.allow_partitioning || matching.len() == 1 {
            return Ok(matching[0].to_string());
        }
        let meta = MetaDevice::Hetero(matching.iter().map(|s| s.to_string()).collect());
        Ok(meta.to_device_string())
    }
}

/// Ordered fallback chain per spec §37. The adapter tries each
/// entry in order; a hard failure on one moves to the next.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FallbackChain {
    entries: Vec<FallbackEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FallbackEntry {
    /// The device class this entry targets.
    pub class: DeviceClass,
    /// Optional human-readable reason for the fallback — surfaces
    /// in telemetry when this entry is picked.
    pub reason: Option<String>,
}

impl FallbackChain {
    pub fn new() -> Self {
        Self::default()
    }

    /// Push another fallback entry. Order matters — the first
    /// pushed is tried first.
    pub fn push(mut self, class: DeviceClass, reason: impl Into<String>) -> Self {
        self.entries.push(FallbackEntry {
            class,
            reason: Some(reason.into()),
        });
        self
    }

    /// Push an entry without a reason.
    pub fn push_bare(mut self, class: DeviceClass) -> Self {
        self.entries.push(FallbackEntry {
            class,
            reason: None,
        });
        self
    }

    pub fn entries(&self) -> &[FallbackEntry] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Given a list of advertised devices, return the first
    /// entry in the chain whose class matches any advertised
    /// device. `None` when nothing matches.
    pub fn resolve<'a, I, S>(
        &self,
        advertised: I,
    ) -> Option<(&FallbackEntry, String)>
    where
        I: IntoIterator<Item = &'a S>,
        S: AsRef<str> + 'a + ?Sized,
    {
        let advertised: Vec<&str> = advertised.into_iter().map(|s| s.as_ref()).collect();
        for entry in &self.entries {
            for a in &advertised {
                if devclass_of_raw(a) == entry.class {
                    return Some((entry, a.to_string()));
                }
            }
        }
        None
    }
}

/// Failure modes for [`ExecutionPolicy::render`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PolicyRenderError {
    /// None of the caller's preferred device classes are present
    /// in the advertised list.
    NoPreferredAvailable,
}

impl std::fmt::Display for PolicyRenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoPreferredAvailable => {
                write!(f, "none of the preferred device classes are advertised")
            }
        }
    }
}

impl std::error::Error for PolicyRenderError {}

fn devclass_of_raw(raw: &str) -> DeviceClass {
    let base = raw
        .split(':')
        .next()
        .unwrap_or("")
        .split('.')
        .next()
        .unwrap_or("");
    match base {
        "CPU" => DeviceClass::Cpu,
        "GPU" => DeviceClass::Gpu,
        "NPU" => DeviceClass::Npu,
        "AUTO" | "HETERO" | "MULTI" => DeviceClass::Other,
        "MYRIAD" | "HDDL" | "GNA" | "FPGA" => DeviceClass::Accelerator,
        _ => DeviceClass::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_is_cpu_balanced() {
        let p = ExecutionPolicy::default();
        assert_eq!(p.preferred_devices, vec![DeviceClass::Cpu]);
        assert!(!p.allow_partitioning);
        assert_eq!(p.intent, ExecutionIntent::Balanced);
    }

    #[test]
    fn render_single_matches_first_advertised() {
        let p = ExecutionPolicy::single(DeviceClass::Gpu);
        let advertised: Vec<&str> = vec!["CPU", "GPU.0", "GPU.1"];
        assert_eq!(p.render(&advertised).unwrap(), "GPU.0");
    }

    #[test]
    fn render_fails_when_no_preferred() {
        let p = ExecutionPolicy::single(DeviceClass::Npu);
        let advertised: Vec<&str> = vec!["CPU", "GPU.0"];
        assert_eq!(
            p.render(&advertised),
            Err(PolicyRenderError::NoPreferredAvailable)
        );
    }

    #[test]
    fn render_without_partition_picks_first_class_match() {
        let p = ExecutionPolicy {
            preferred_devices: vec![DeviceClass::Gpu, DeviceClass::Cpu],
            allow_partitioning: false,
            intent: ExecutionIntent::Latency,
        };
        let advertised: Vec<&str> = vec!["CPU", "GPU.0"];
        // GPU.0 wins because Gpu comes before Cpu in preference.
        assert_eq!(p.render(&advertised).unwrap(), "GPU.0");
    }

    #[test]
    fn render_with_partition_makes_hetero() {
        let p = ExecutionPolicy {
            preferred_devices: vec![DeviceClass::Gpu, DeviceClass::Cpu],
            allow_partitioning: true,
            intent: ExecutionIntent::Latency,
        };
        let advertised: Vec<&str> = vec!["CPU", "GPU.0"];
        assert_eq!(p.render(&advertised).unwrap(), "HETERO:GPU.0,CPU");
    }

    #[test]
    fn render_with_partition_two_gpus_and_cpu() {
        let p = ExecutionPolicy {
            preferred_devices: vec![DeviceClass::Gpu, DeviceClass::Cpu],
            allow_partitioning: true,
            intent: ExecutionIntent::Balanced,
        };
        let advertised: Vec<&str> = vec!["CPU", "GPU.0", "GPU.1"];
        // Both GPUs come in Gpu-preference order, then CPU.
        assert_eq!(p.render(&advertised).unwrap(), "HETERO:GPU.0,GPU.1,CPU");
    }

    #[test]
    fn fallback_chain_resolves_first_match() {
        let chain = FallbackChain::new()
            .push(DeviceClass::Npu, "energy-preferred")
            .push(DeviceClass::Gpu, "next-best")
            .push(DeviceClass::Cpu, "always-available");
        let advertised: Vec<&str> = vec!["CPU", "GPU.0"];
        let (entry, dev) = chain.resolve(&advertised).unwrap();
        assert_eq!(entry.class, DeviceClass::Gpu);
        assert_eq!(dev, "GPU.0");
    }

    #[test]
    fn fallback_chain_returns_none_when_no_match() {
        let chain = FallbackChain::new().push(DeviceClass::Npu, "only-npu");
        let advertised: Vec<&str> = vec!["CPU"];
        assert!(chain.resolve(&advertised).is_none());
    }

    #[test]
    fn fallback_chain_last_resort_cpu() {
        let chain = FallbackChain::new()
            .push(DeviceClass::Npu, "prefer")
            .push(DeviceClass::Gpu, "then")
            .push_bare(DeviceClass::Cpu);
        let advertised: Vec<&str> = vec!["CPU"];
        let (entry, dev) = chain.resolve(&advertised).unwrap();
        assert_eq!(entry.class, DeviceClass::Cpu);
        assert!(entry.reason.is_none());
        assert_eq!(dev, "CPU");
    }
}
