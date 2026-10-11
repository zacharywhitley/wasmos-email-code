//! §59/§60 Component metadata — the immutable descriptor the
//! OpenVINO component (native + browser) exposes to callers.
//!
//! Applications never read this directly — the planner + the
//! model manager consult it when picking an engine. It's here
//! as a typed shape rather than a stringly-typed manifest so
//! callers can build against a stable Rust surface.

/// Component metadata carrying every field §59 calls out.
///
/// Populated by [`ComponentMetadata::for_this_build`]; a caller
/// can override individual fields with `with_*` builders.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentMetadata {
    /// The Cognition engine identifier —
    /// `"cognition:openvino"`.
    pub engine_id: String,
    /// Human-readable component name. `"OpenVINO"` by default.
    pub name: String,
    /// This adapter crate's version — `env!("CARGO_PKG_VERSION")`.
    pub adapter_version: String,
    /// OpenVINO runtime version this build was compiled
    /// against. `"unknown"` in stub builds.
    pub runtime_version: String,
    /// Target triple this build was compiled for
    /// (e.g. `"aarch64-apple-darwin"`, `"wasm32-wasip2"`).
    pub target: String,
    /// Enabled build features (`"cpu"`, `"simd"`, `"threads"`).
    pub features: Vec<String>,
    /// Supported model formats (`"onnx"`, `"openvino-ir"`).
    pub formats: Vec<String>,
    /// Supported element types (`"f32"`, `"f16"`, `"i8"`).
    pub supported_element_types: Vec<String>,
    /// Advertised device classes (`"cpu"`, `"gpu"`, `"npu"`).
    /// Discovered from the plugin registry at runtime under
    /// `--features real-runtime`.
    pub supported_devices: Vec<String>,
}

impl ComponentMetadata {
    /// Build a default record for this crate's build. Every
    /// field can be overridden via the `with_*` builders.
    pub fn for_this_build() -> Self {
        Self {
            engine_id: "cognition:openvino".to_string(),
            name: "OpenVINO".to_string(),
            adapter_version: env!("CARGO_PKG_VERSION").to_string(),
            runtime_version: default_runtime_version().to_string(),
            target: default_target().to_string(),
            features: default_features(),
            formats: vec!["onnx".to_string(), "openvino-ir".to_string()],
            supported_element_types: vec![
                "f32".to_string(),
                "f16".to_string(),
                "i8".to_string(),
                "i32".to_string(),
                "i64".to_string(),
                "u8".to_string(),
            ],
            supported_devices: Vec::new(),
        }
    }

    pub fn with_runtime_version(mut self, v: impl Into<String>) -> Self {
        self.runtime_version = v.into();
        self
    }

    pub fn with_supported_devices<I, S>(mut self, devs: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.supported_devices = devs.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_features<I, S>(mut self, feats: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.features = feats.into_iter().map(Into::into).collect();
        self
    }

    /// Simple stable-key JSON rendering that matches the shape
    /// spec §60 illustrates. Manual serialization keeps `serde`
    /// out of this crate's dependency tree — one string only.
    pub fn to_json(&self) -> String {
        fn arr(items: &[String]) -> String {
            let inner: Vec<String> = items
                .iter()
                .map(|s| format!("\"{}\"", escape(s)))
                .collect();
            format!("[{}]", inner.join(","))
        }
        format!(
            "{{\"engine\":\"{engine}\",\"name\":\"{name}\",\"adapterVersion\":\"{av}\",\"runtimeVersion\":\"{rv}\",\"target\":\"{target}\",\"features\":{feats},\"formats\":{fmts},\"supportedElementTypes\":{els},\"supportedDevices\":{devs}}}",
            engine = escape(&self.engine_id),
            name = escape(&self.name),
            av = escape(&self.adapter_version),
            rv = escape(&self.runtime_version),
            target = escape(&self.target),
            feats = arr(&self.features),
            fmts = arr(&self.formats),
            els = arr(&self.supported_element_types),
            devs = arr(&self.supported_devices),
        )
    }
}

fn escape(s: &str) -> String {
    s.replace('\\', r"\\").replace('"', r#"\""#)
}

fn default_target() -> &'static str {
    if cfg!(target_arch = "wasm32") {
        "wasm32-wasip2"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "aarch64-apple-darwin"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "x86_64-unknown-linux-gnu"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "aarch64-unknown-linux-gnu"
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "x86_64-pc-windows-msvc"
    } else {
        "unknown"
    }
}

fn default_runtime_version() -> &'static str {
    // Under real-runtime the build.rs eventually stamps the
    // linked OpenVINO version; the stub build knows nothing
    // and reports "stub".
    if cfg!(feature = "real-runtime") {
        // Best-effort constant — populated by a future
        // build-time stamp. Callers can override with
        // `with_runtime_version`.
        "linked"
    } else {
        "stub"
    }
}

fn default_features() -> Vec<String> {
    let mut features = vec!["cpu".to_string()];
    if cfg!(target_feature = "simd128") {
        features.push("simd".to_string());
    }
    #[cfg(feature = "real-runtime")]
    {
        features.push("real-runtime".to_string());
    }
    features
}

/// §46 versioning quintuple — every field the spec calls out
/// tracked separately.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VersionRecord {
    /// Cognition engine interface (Engine trait) semver.
    pub engine_interface: String,
    /// This adapter crate's semver.
    pub adapter: String,
    /// OpenVINO runtime version.
    pub runtime: String,
    /// Model artifact version — the caller's product-level
    /// version (e.g. "resnet50-v2").
    pub model: String,
    /// Compiled-cache schema version — bumping invalidates
    /// every cached compile.
    pub compiled_cache_schema: String,
}

impl VersionRecord {
    /// Build a version record for THIS binary + a caller-supplied
    /// model version.
    pub fn for_this_build(model_version: impl Into<String>) -> Self {
        Self {
            engine_interface: "0.1.0".to_string(),
            adapter: env!("CARGO_PKG_VERSION").to_string(),
            runtime: default_runtime_version().to_string(),
            model: model_version.into(),
            compiled_cache_schema: "1".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_metadata_carries_expected_fields() {
        let m = ComponentMetadata::for_this_build();
        assert_eq!(m.engine_id, "cognition:openvino");
        assert!(m.formats.contains(&"onnx".to_string()));
        assert!(m.formats.contains(&"openvino-ir".to_string()));
        assert!(m.supported_element_types.contains(&"f32".to_string()));
    }

    #[test]
    fn to_json_is_valid_shape() {
        let m = ComponentMetadata::for_this_build()
            .with_runtime_version("2026.3.1")
            .with_supported_devices(["CPU", "GPU.0"]);
        let s = m.to_json();
        assert!(s.starts_with('{'));
        assert!(s.ends_with('}'));
        assert!(s.contains("\"engine\":\"cognition:openvino\""));
        assert!(s.contains("\"runtimeVersion\":\"2026.3.1\""));
        assert!(s.contains("\"supportedDevices\":[\"CPU\",\"GPU.0\"]"));
    }

    #[test]
    fn to_json_escapes_quotes_and_backslashes() {
        let m = ComponentMetadata::for_this_build().with_runtime_version(r#"a\b"c"#);
        let s = m.to_json();
        assert!(
            s.contains(r#"\"runtimeVersion\":\"a\\\\b\\\"c\""#)
                || s.contains(r#""runtimeVersion":"a\\b\"c""#)
        );
    }

    #[test]
    fn version_record_populates_defaults() {
        let v = VersionRecord::for_this_build("resnet50-v2");
        assert_eq!(v.engine_interface, "0.1.0");
        assert_eq!(v.model, "resnet50-v2");
        assert!(!v.adapter.is_empty());
        assert_eq!(v.compiled_cache_schema, "1");
    }

    #[test]
    fn with_supported_devices_replaces() {
        let m = ComponentMetadata::for_this_build().with_supported_devices(["CPU"]);
        assert_eq!(m.supported_devices, vec!["CPU".to_string()]);
    }
}
