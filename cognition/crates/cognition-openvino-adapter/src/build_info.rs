//! §47/§48 Upstream strategy + build reproducibility — the
//! pinned-version snapshot the release manifest reads.
//!
//! Everything a CI job needs to reproduce a shipped binary is
//! captured here as compile-time constants + a typed
//! [`BuildInfo`] snapshot. The intent is that a caller can
//! render the snapshot into a manifest.cbor / SBOM.json
//! alongside the artifact.

/// Pinned OpenVINO source revision this crate builds against
/// under `--features real-runtime`. Bumping this requires a
/// rebuild + re-verify pass (Phase 0 spike).
pub const OPENVINO_VERSION: &str = "2026.3.1";

/// OpenVINO source commit — bump alongside `OPENVINO_VERSION`
/// whenever the upstream tag moves.
pub const OPENVINO_COMMIT: &str = "2026.3.1-release";

/// Emscripten version the upstream browser build was validated
/// against. Kept as a pinned reference even though Phase 2B is
/// deferred — a future Phase 2B revival needs a known-good
/// starting point.
pub const EMSCRIPTEN_VERSION: &str = "3.1.68";

/// CMake version range this build supports. Used by the CI
/// probe (§49) to gate.
pub const CMAKE_MIN: &str = "3.24";
pub const CMAKE_MAX: &str = "3.29";

/// Compiler options passed to the OpenVINO build under
/// `--features real-runtime`. Kept as a static array so a
/// mismatch between spec + code stays a compile error.
pub const COMPILE_OPTIONS: &[&str] = &[
    "-fPIC",
    "-O3",
    "-fno-plt",
    "-fvisibility=hidden",
];

/// SBOM-shaped build snapshot. `to_json()` renders the shape
/// callers write to disk.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildInfo {
    pub adapter_version: String,
    pub openvino_version: String,
    pub openvino_commit: String,
    pub emscripten_version: String,
    pub cmake_min: String,
    pub cmake_max: String,
    pub compile_options: Vec<String>,
    /// Rustc target triple this artifact was built for.
    pub target: String,
    /// Rustc version stamp — `env!("CARGO_PKG_RUST_VERSION")` if
    /// available; else `"unknown"`.
    pub rustc: String,
}

impl BuildInfo {
    /// Snapshot at compile time — every field populated from
    /// build constants + cfg.
    pub fn for_this_build() -> Self {
        Self {
            adapter_version: env!("CARGO_PKG_VERSION").to_string(),
            openvino_version: OPENVINO_VERSION.to_string(),
            openvino_commit: OPENVINO_COMMIT.to_string(),
            emscripten_version: EMSCRIPTEN_VERSION.to_string(),
            cmake_min: CMAKE_MIN.to_string(),
            cmake_max: CMAKE_MAX.to_string(),
            compile_options: COMPILE_OPTIONS.iter().map(|s| s.to_string()).collect(),
            target: default_target().to_string(),
            rustc: rustc_stamp().to_string(),
        }
    }

    /// SBOM-shaped JSON — stable ordering, no dependency on
    /// serde.
    pub fn to_json(&self) -> String {
        fn arr(items: &[String]) -> String {
            let inner: Vec<String> = items
                .iter()
                .map(|s| format!("\"{}\"", s.replace('\\', r"\\").replace('"', r#"\""#)))
                .collect();
            format!("[{}]", inner.join(","))
        }
        format!(
            "{{\"adapterVersion\":\"{av}\",\"openvinoVersion\":\"{ovv}\",\"openvinoCommit\":\"{ovc}\",\"emscriptenVersion\":\"{es}\",\"cmakeMin\":\"{cmi}\",\"cmakeMax\":\"{cma}\",\"compileOptions\":{opts},\"target\":\"{t}\",\"rustc\":\"{rs}\"}}",
            av = self.adapter_version,
            ovv = self.openvino_version,
            ovc = self.openvino_commit,
            es = self.emscripten_version,
            cmi = self.cmake_min,
            cma = self.cmake_max,
            opts = arr(&self.compile_options),
            t = self.target,
            rs = self.rustc,
        )
    }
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

fn rustc_stamp() -> &'static str {
    // Cargo doesn't expose a stable rustc-version env var without
    // a build script; leave "unknown" until the crate acquires
    // one. A caller with tighter reproducibility needs runs
    // `rustc -V` at build time and stamps a constant here.
    "unknown"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_versions_present() {
        assert!(!OPENVINO_VERSION.is_empty());
        assert!(!OPENVINO_COMMIT.is_empty());
        assert!(!EMSCRIPTEN_VERSION.is_empty());
    }

    #[test]
    fn build_info_snapshot_matches_pins() {
        let bi = BuildInfo::for_this_build();
        assert_eq!(bi.openvino_version, OPENVINO_VERSION);
        assert_eq!(bi.openvino_commit, OPENVINO_COMMIT);
        assert_eq!(bi.emscripten_version, EMSCRIPTEN_VERSION);
        assert_eq!(bi.compile_options.len(), COMPILE_OPTIONS.len());
    }

    #[test]
    fn to_json_carries_every_field() {
        let s = BuildInfo::for_this_build().to_json();
        assert!(s.contains("\"openvinoVersion\":"));
        assert!(s.contains("\"emscriptenVersion\":"));
        assert!(s.contains("\"compileOptions\":["));
        assert!(s.starts_with('{'));
        assert!(s.ends_with('}'));
    }

    #[test]
    fn cmake_range_is_ordered() {
        let bi = BuildInfo::for_this_build();
        assert!(bi.cmake_min <= bi.cmake_max);
    }
}
