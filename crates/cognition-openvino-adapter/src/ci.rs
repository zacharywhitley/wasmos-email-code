//! §49 Continuous Integration — the build matrix + phase
//! taxonomy the CI configuration script consumes.
//!
//! No YAML is generated here; the shape is exposed as Rust
//! constants so the source of truth stays with the adapter
//! and downstream CI templates render off it.

/// One target in the required build matrix per spec §49.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CiTarget {
    /// Linux x86_64 native (native `-real-runtime`).
    LinuxX86_64Native,
    /// Windows x86_64 native (native `-real-runtime`).
    WindowsX86_64Native,
    /// macOS aarch64 native — non-spec addition, matches this
    /// crate's primary dev target.
    MacosAarch64Native,
    /// Wasm browser baseline (no SIMD, no threads).
    WasmBrowserBaseline,
    /// Wasm browser + SIMD.
    WasmBrowserSimd,
    /// Wasm browser + SIMD + threads.
    WasmBrowserSimdThreads,
}

impl CiTarget {
    /// Stable identifier — matches conventional CI-job labels.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LinuxX86_64Native => "linux-x86_64-native",
            Self::WindowsX86_64Native => "windows-x86_64-native",
            Self::MacosAarch64Native => "macos-aarch64-native",
            Self::WasmBrowserBaseline => "wasm-browser-baseline",
            Self::WasmBrowserSimd => "wasm-browser-simd",
            Self::WasmBrowserSimdThreads => "wasm-browser-simd-threads",
        }
    }

    /// Rustc target triple.
    pub fn triple(self) -> &'static str {
        match self {
            Self::LinuxX86_64Native => "x86_64-unknown-linux-gnu",
            Self::WindowsX86_64Native => "x86_64-pc-windows-msvc",
            Self::MacosAarch64Native => "aarch64-apple-darwin",
            Self::WasmBrowserBaseline
            | Self::WasmBrowserSimd
            | Self::WasmBrowserSimdThreads => "wasm32-wasip2",
        }
    }

    /// True if this target requires the real OpenVINO runtime
    /// (`--features real-runtime`).
    pub fn needs_real_runtime(self) -> bool {
        matches!(
            self,
            Self::LinuxX86_64Native
                | Self::WindowsX86_64Native
                | Self::MacosAarch64Native
        )
    }

    /// True if this target is currently blocked (Phase 2B
    /// deferred per Phase 0 verdict). Callers rendering a CI
    /// config typically skip these until Phase 2B lands.
    pub fn is_deferred(self) -> bool {
        matches!(
            self,
            Self::WasmBrowserBaseline
                | Self::WasmBrowserSimd
                | Self::WasmBrowserSimdThreads
        )
    }
}

/// The full §49 build matrix, in the order the spec lists.
pub const CI_MATRIX: &[CiTarget] = &[
    CiTarget::LinuxX86_64Native,
    CiTarget::WindowsX86_64Native,
    CiTarget::MacosAarch64Native,
    CiTarget::WasmBrowserBaseline,
    CiTarget::WasmBrowserSimd,
    CiTarget::WasmBrowserSimdThreads,
];

/// One CI phase per §49 — the pipeline stage a job runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CiPhase {
    BuildVerification,
    UnitTests,
    ModelConformance,
    PerformanceRegression,
    BinarySizeRegression,
}

impl CiPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BuildVerification => "build-verification",
            Self::UnitTests => "unit-tests",
            Self::ModelConformance => "model-conformance",
            Self::PerformanceRegression => "performance-regression",
            Self::BinarySizeRegression => "binary-size-regression",
        }
    }
}

/// The five §49 phases in canonical order.
pub const CI_PHASES: &[CiPhase] = &[
    CiPhase::BuildVerification,
    CiPhase::UnitTests,
    CiPhase::ModelConformance,
    CiPhase::PerformanceRegression,
    CiPhase::BinarySizeRegression,
];

/// Render the full matrix × phases plan as a text plan a CI
/// author can eyeball. One line per (target, phase) pair.
pub fn render_matrix_plan() -> String {
    let mut out = String::new();
    for target in CI_MATRIX {
        for phase in CI_PHASES {
            let deferred = if target.is_deferred() {
                " (deferred - Phase 2B)"
            } else {
                ""
            };
            out.push_str(&format!(
                "{:<28}  {:<26}{}\n",
                target.as_str(),
                phase.as_str(),
                deferred
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spec_target_present() {
        for expected in [
            CiTarget::LinuxX86_64Native,
            CiTarget::WindowsX86_64Native,
            CiTarget::WasmBrowserBaseline,
            CiTarget::WasmBrowserSimd,
            CiTarget::WasmBrowserSimdThreads,
        ] {
            assert!(CI_MATRIX.contains(&expected));
        }
    }

    #[test]
    fn every_spec_phase_present() {
        for expected in [
            CiPhase::BuildVerification,
            CiPhase::UnitTests,
            CiPhase::ModelConformance,
            CiPhase::PerformanceRegression,
            CiPhase::BinarySizeRegression,
        ] {
            assert!(CI_PHASES.contains(&expected));
        }
    }

    #[test]
    fn native_targets_need_real_runtime() {
        assert!(CiTarget::LinuxX86_64Native.needs_real_runtime());
        assert!(CiTarget::MacosAarch64Native.needs_real_runtime());
        assert!(CiTarget::WindowsX86_64Native.needs_real_runtime());
    }

    #[test]
    fn wasm_targets_deferred() {
        assert!(CiTarget::WasmBrowserBaseline.is_deferred());
        assert!(CiTarget::WasmBrowserSimd.is_deferred());
        assert!(CiTarget::WasmBrowserSimdThreads.is_deferred());
    }

    #[test]
    fn matrix_plan_renders_every_pair() {
        let plan = render_matrix_plan();
        let lines = plan.lines().count();
        assert_eq!(lines, CI_MATRIX.len() * CI_PHASES.len());
        assert!(plan.contains("linux-x86_64-native"));
        assert!(plan.contains("build-verification"));
        assert!(plan.contains("(deferred - Phase 2B)"));
    }
}
