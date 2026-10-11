//! §11 Device abstraction — normalized `DeviceDescriptor` +
//! `DeviceClass` taxonomy.
//!
//! OpenVINO exposes raw device strings (`"CPU"`, `"GPU"`,
//! `"GPU.0"`, `"NPU"`, plus meta-devices `"AUTO"` /
//! `"HETERO:..."`); Cognition operates on a normalized shape
//! callers can reason about without pulling in OpenVINO
//! vocabulary. This module is the mapping layer.
//!
//! The raw OpenVINO string is preserved on the descriptor so a
//! caller that needs it (e.g. to pass back into
//! [`crate::OpenVinoEngine::with_device`]) can recover it.

use crate::{DeviceProperties, MetaDevice};

/// Normalized device class per spec §11.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum DeviceClass {
    /// General-purpose CPU (any vendor).
    Cpu,
    /// GPU — Intel integrated, Intel discrete, or (through
    /// third-party plugins) other vendors.
    Gpu,
    /// Neural Processing Unit (Intel Core Ultra NPU today).
    Npu,
    /// Non-CPU/GPU/NPU accelerator (e.g. FPGA plugins).
    Accelerator,
    /// Remote device delegated over the network.
    Remote,
    /// Something the mapper hasn't seen yet — surfaces the raw
    /// device string so a caller can log + report.
    Other,
}

impl DeviceClass {
    /// The Cognition-side lowercase name for this class.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
            Self::Npu => "npu",
            Self::Accelerator => "accelerator",
            Self::Remote => "remote",
            Self::Other => "other",
        }
    }
}

/// Normalized device descriptor per spec §11.
///
/// Mapping examples (from the spec, table around L836):
/// - `"CPU"`     → `DeviceClass::Cpu`  · `engine_device = "CPU"`
/// - `"GPU"`     → `DeviceClass::Gpu`  · `engine_device = "GPU"`
/// - `"GPU.0"`   → `DeviceClass::Gpu`  · `engine_device = "GPU.0"`
/// - `"NPU"`     → `DeviceClass::Npu`  · `engine_device = "NPU"`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceDescriptor {
    /// Stable Cognition-side identifier (`"openvino:CPU"`,
    /// `"openvino:GPU.0"`, `"openvino:NPU"`).
    pub id: String,
    /// Normalized class.
    pub class: DeviceClass,
    /// Vendor if the plugin advertises one.
    pub vendor: Option<String>,
    /// Architecture / model string (e.g. "Xe-HPG", "M4"). None
    /// when the plugin doesn't expose it.
    pub architecture: Option<String>,
    /// Total dedicated memory in bytes if known. `None` on
    /// devices that share host memory or don't report it.
    pub memory_bytes: Option<u64>,
    /// Cognition engine that owns this device. Constant
    /// `"cognition:openvino"` in this module.
    pub engine: String,
    /// Raw OpenVINO device string —
    /// [`crate::OpenVinoEngine::with_device`] accepts this
    /// unchanged.
    pub engine_device: String,
}

impl DeviceDescriptor {
    /// Classify a raw OpenVINO device string into a normalized
    /// descriptor without needing to query the plugin.
    ///
    /// Callers with a live [`DeviceProperties`] should prefer
    /// [`Self::from_properties`] — this shortcut is for planners
    /// that only have the device-string list.
    pub fn from_raw(raw: &str) -> Self {
        let class = classify_raw(raw);
        Self {
            id: format!("openvino:{raw}"),
            class,
            vendor: None,
            architecture: None,
            memory_bytes: None,
            engine: "cognition:openvino".to_string(),
            engine_device: raw.to_string(),
        }
    }

    /// Build a descriptor from a live [`DeviceProperties`]
    /// snapshot — carries vendor + full-name through.
    pub fn from_properties(props: &DeviceProperties) -> Self {
        let mut d = Self::from_raw(&props.name);
        if let Some(full) = &props.full_name {
            // OpenVINO's full-name string bakes vendor + product
            // ("Intel(R) Core(TM) Ultra 7 155H"); we surface the
            // full string as `architecture` and, if the first
            // parenthesized token names a vendor, split it out.
            d.architecture = Some(full.clone());
            d.vendor = vendor_from_full_name(full);
        }
        d
    }

    /// True if the descriptor names one of the meta-device
    /// strings (`AUTO`, `HETERO:...`, `MULTI:...`). Meta-devices
    /// are not concrete hardware and should never appear in a
    /// device-list — this is a defensive shim.
    pub fn is_meta(&self) -> bool {
        MetaDevice::parse(&self.engine_device).is_some()
    }
}

fn classify_raw(raw: &str) -> DeviceClass {
    let head = raw.split(':').next().unwrap_or("");
    let base = head.split('.').next().unwrap_or("");
    match base {
        "CPU" => DeviceClass::Cpu,
        "GPU" => DeviceClass::Gpu,
        "NPU" => DeviceClass::Npu,
        "AUTO" | "HETERO" | "MULTI" => DeviceClass::Other,
        // Accelerators the plugin registry surfaces under names
        // like "MYRIAD", "HDDL", "GNA" — treat as generic
        // accelerators.
        "MYRIAD" | "HDDL" | "GNA" | "FPGA" => DeviceClass::Accelerator,
        _ => DeviceClass::Other,
    }
}

fn vendor_from_full_name(full: &str) -> Option<String> {
    // OpenVINO's FULL_DEVICE_NAME strings usually start with the
    // vendor: "Intel(R) Core...", "NVIDIA GeForce...", etc.
    // Strip any trademark punctuation and take the leading
    // whitespace-delimited word.
    let head = full.split_whitespace().next()?;
    let clean: String = head
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect();
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

impl MetaDevice {
    /// Parse a raw OpenVINO device string into a
    /// [`MetaDevice`], returning `None` when it's a concrete
    /// device.
    ///
    /// The parser is deliberately permissive — it accepts empty
    /// device lists (`"AUTO"` → `Auto(vec![])`) and normalizes
    /// whitespace inside the comma-delimited priority list.
    pub fn parse(raw: &str) -> Option<Self> {
        let (prefix, rest) = match raw.split_once(':') {
            Some((p, r)) => (p, Some(r)),
            None => (raw, None),
        };
        let devices: Vec<String> = rest
            .map(|r| {
                r.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        match prefix {
            "AUTO" => Some(Self::Auto(devices)),
            "HETERO" => Some(Self::Hetero(devices)),
            "MULTI" => Some(Self::Multi(devices)),
            _ => None,
        }
    }
}

/// Normalize a list of raw device strings (typically from
/// [`crate::OpenVinoEngine::list_available_devices`]) into
/// descriptors.
///
/// Meta-device strings are dropped — this returns only concrete
/// hardware. A planner that wants to know whether AUTO is
/// available should ask the engine separately.
pub fn descriptors_from_raw_list<I, S>(raw: I) -> Vec<DeviceDescriptor>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    raw.into_iter()
        .filter_map(|s| {
            let s = s.as_ref();
            if MetaDevice::parse(s).is_some() {
                None
            } else {
                Some(DeviceDescriptor::from_raw(s))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_cpu_gpu_npu() {
        assert_eq!(classify_raw("CPU"), DeviceClass::Cpu);
        assert_eq!(classify_raw("GPU"), DeviceClass::Gpu);
        assert_eq!(classify_raw("GPU.0"), DeviceClass::Gpu);
        assert_eq!(classify_raw("GPU.1"), DeviceClass::Gpu);
        assert_eq!(classify_raw("NPU"), DeviceClass::Npu);
    }

    #[test]
    fn classify_meta_devices_are_other() {
        assert_eq!(classify_raw("AUTO"), DeviceClass::Other);
        assert_eq!(classify_raw("HETERO:GPU,CPU"), DeviceClass::Other);
        assert_eq!(classify_raw("MULTI:GPU,CPU"), DeviceClass::Other);
    }

    #[test]
    fn classify_accelerators() {
        assert_eq!(classify_raw("MYRIAD"), DeviceClass::Accelerator);
        assert_eq!(classify_raw("GNA"), DeviceClass::Accelerator);
        assert_eq!(classify_raw("FPGA"), DeviceClass::Accelerator);
    }

    #[test]
    fn descriptor_from_raw_shape() {
        let d = DeviceDescriptor::from_raw("GPU.1");
        assert_eq!(d.id, "openvino:GPU.1");
        assert_eq!(d.class, DeviceClass::Gpu);
        assert_eq!(d.engine, "cognition:openvino");
        assert_eq!(d.engine_device, "GPU.1");
        assert!(!d.is_meta());
    }

    #[test]
    fn descriptor_from_properties_pulls_vendor() {
        let props = DeviceProperties {
            name: "CPU".into(),
            full_name: Some("Intel(R) Core(TM) Ultra 7 155H".into()),
            capabilities: vec!["FP32".into()],
        };
        let d = DeviceDescriptor::from_properties(&props);
        assert_eq!(d.class, DeviceClass::Cpu);
        assert_eq!(d.vendor.as_deref(), Some("IntelR"));
        assert!(d.architecture.is_some());
    }

    #[test]
    fn descriptors_filters_out_meta() {
        let raws = vec!["CPU", "GPU.0", "AUTO", "HETERO:GPU,CPU"];
        let d = descriptors_from_raw_list(raws);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].engine_device, "CPU");
        assert_eq!(d[1].engine_device, "GPU.0");
    }

    #[test]
    fn meta_device_parse_roundtrips() {
        let m = MetaDevice::parse("AUTO").unwrap();
        assert!(matches!(m, MetaDevice::Auto(ref v) if v.is_empty()));

        let m = MetaDevice::parse("AUTO:GPU,CPU").unwrap();
        assert_eq!(m.to_device_string(), "AUTO:GPU,CPU");

        let m = MetaDevice::parse("HETERO:GPU,CPU").unwrap();
        assert_eq!(m.to_device_string(), "HETERO:GPU,CPU");

        let m = MetaDevice::parse("MULTI:GPU.0,GPU.1,CPU").unwrap();
        assert_eq!(m.to_device_string(), "MULTI:GPU.0,GPU.1,CPU");

        assert!(MetaDevice::parse("CPU").is_none());
        assert!(MetaDevice::parse("GPU.0").is_none());
    }

    #[test]
    fn meta_device_parse_trims_whitespace() {
        let m = MetaDevice::parse("AUTO: GPU , CPU").unwrap();
        assert_eq!(m.to_device_string(), "AUTO:GPU,CPU");
    }
}
