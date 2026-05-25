//! Admission-time derivation and validation from the component itself.
//!
//! A component already declares whether it is runnable (it exports
//! `wasi:cli/run`) and what it needs (its imports). Rather than trust the
//! manifest's hand-authored `kind` / `wit_world` / `requires` (which drift), the
//! loader derives a [`ComponentShape`] from the artifact and checks it against
//! the manifest's capability grants:
//!
//! * runnable: does the entrypoint component actually export `wasi:cli/run`?
//! * under-grant: every import is covered by a granted capability category.
//! * over-grant: every granted category is actually needed by some import.
//!
//! The mapping import→capability and the [`check`] pass are pure (and tested
//! here). Deriving the shape from bytes needs the component decoder and lives
//! behind the `introspect` feature, which the daemon enables.

use crate::capability::CapabilityManifest;
use crate::package::BundleManifest;

/// What a component declares about itself, derived from its WIT.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ComponentShape {
    /// Exports `wasi:cli/run` — i.e. has an executable main.
    pub is_command: bool,
    /// Imported interface names, e.g. `wasi:filesystem/types@0.2.6`.
    pub imports: Vec<String>,
    /// Exported interface names, e.g. `wasi:cli/run@0.2.6`.
    pub exports: Vec<String>,
}

/// Capability categories a manifest can grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    Filesystem,
    Network,
    Commands,
    Model,
}

impl Capability {
    fn label(self) -> &'static str {
        match self {
            Capability::Filesystem => "filesystem",
            Capability::Network => "network",
            Capability::Commands => "commands",
            Capability::Model => "model",
        }
    }

    /// Is this category granted (non-empty) in the manifest?
    fn granted(self, caps: &CapabilityManifest) -> bool {
        match self {
            Capability::Filesystem => !caps.filesystem.is_empty(),
            Capability::Network => !caps.network.is_empty(),
            Capability::Commands => !caps.commands.is_empty(),
            Capability::Model => !caps.model.is_empty(),
        }
    }
}

/// Map an imported interface to the capability category it requires, or `None`
/// for interfaces the runtime provides unconditionally (ambient WASI: io, cli,
/// clocks, random, plus the host terminal).
pub fn required_capability(import: &str) -> Option<Capability> {
    let name = import.split('@').next().unwrap_or(import);
    match name {
        _ if name.starts_with("wasi:filesystem/") => Some(Capability::Filesystem),
        _ if name.starts_with("wasi:sockets/") => Some(Capability::Network),
        _ if name.starts_with("wasi:http/") => Some(Capability::Network),
        _ if name.starts_with("wasmmachine:command/") => Some(Capability::Commands),
        _ if name.starts_with("wasmmachine:ai/") => Some(Capability::Model),
        _ => None,
    }
}

/// Whether an import is an ambient WASI interface the runtime always provides.
fn is_ambient(import: &str) -> bool {
    let name = import.split('@').next().unwrap_or(import);
    matches!(name.split('/').next(), Some(ns) if matches!(ns,
        "wasi:io" | "wasi:cli" | "wasi:clocks" | "wasi:random"))
        || name.starts_with("wasmmachine:terminal")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// Blocks admission.
    Error,
    /// Advisory; admission still succeeds.
    Warning,
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub severity: Severity,
    pub message: String,
}

/// The result of checking a manifest against a component's derived shape.
#[derive(Debug, Clone, Default)]
pub struct AdmissionReport {
    pub findings: Vec<Finding>,
}

impl AdmissionReport {
    fn error(&mut self, message: impl Into<String>) {
        self.findings.push(Finding { severity: Severity::Error, message: message.into() });
    }
    fn warn(&mut self, message: impl Into<String>) {
        self.findings.push(Finding { severity: Severity::Warning, message: message.into() });
    }
    pub fn errors(&self) -> impl Iterator<Item = &Finding> {
        self.findings.iter().filter(|f| f.severity == Severity::Error)
    }
    pub fn warnings(&self) -> impl Iterator<Item = &Finding> {
        self.findings.iter().filter(|f| f.severity == Severity::Warning)
    }
    /// Admitted iff there are no error findings.
    pub fn is_admitted(&self) -> bool {
        self.errors().next().is_none()
    }
}

/// Validate a manifest against the derived shape of its entrypoint component.
///
/// `shape` is the entrypoint (runnable) component's shape; import coverage is
/// checked against that component's imports.
pub fn check(manifest: &BundleManifest, shape: &ComponentShape) -> AdmissionReport {
    let mut report = AdmissionReport::default();
    let caps = manifest.default_capabilities.clone().unwrap_or_default();
    let declares_entrypoint = !manifest.entrypoints.is_empty();

    // --- runnable derivation ------------------------------------------------
    if declares_entrypoint && !shape.is_command {
        report.error(format!(
            "manifest declares an entrypoint ({}) but the component does not export \
             wasi:cli/run (it is not runnable)",
            manifest.entrypoints[0].path
        ));
    }
    if shape.is_command && !declares_entrypoint {
        report.warn("component is runnable (exports wasi:cli/run) but the manifest declares no entrypoint");
    }

    // --- under-grant: every import is covered -------------------------------
    let mut needed: Vec<Capability> = Vec::new();
    for import in &shape.imports {
        match required_capability(import) {
            Some(cap) => {
                if !needed.contains(&cap) {
                    needed.push(cap);
                }
                if !cap.granted(&caps) {
                    report.error(format!(
                        "component imports `{import}` but the manifest grants no {} capability",
                        cap.label()
                    ));
                }
            }
            None if is_ambient(import) => {}
            None => report.warn(format!(
                "component imports `{import}` which maps to no known capability category"
            )),
        }
    }

    // The command mailbox: a component that imports filesystem and is granted
    // `/run/wasm/ipc` reaches the command service over that mailbox, so a
    // `commands` grant is legitimately required even without a `command/exec`
    // import (the composed/IPC uv builds work this way).
    let uses_mailbox = shape.imports.iter().any(|i| i.starts_with("wasi:filesystem/"))
        && caps.filesystem.iter().any(|g| g.path.starts_with("/run/wasm/ipc"));
    if uses_mailbox && !needed.contains(&Capability::Commands) {
        needed.push(Capability::Commands);
    }

    // --- over-grant: every granted category is needed -----------------------
    for cap in [Capability::Filesystem, Capability::Network, Capability::Commands, Capability::Model] {
        if cap.granted(&caps) && !needed.contains(&cap) {
            report.warn(format!(
                "manifest grants {} but the component imports nothing that requires it",
                cap.label()
            ));
        }
    }

    report
}

/// Derive a [`ComponentShape`] from component bytes by decoding its WIT.
#[cfg(feature = "introspect")]
pub fn shape_from_component(bytes: &[u8]) -> Result<ComponentShape, String> {
    let decoded = wit_component::decode(bytes).map_err(|e| e.to_string())?;
    let (resolve, world_id) = match decoded {
        wit_component::DecodedWasm::Component(resolve, world) => (resolve, world),
        _ => return Err("artifact is a WIT package, not a component".into()),
    };
    let world = &resolve.worlds[world_id];
    let imports: Vec<String> = world.imports.keys().map(|k| resolve.name_world_key(k)).collect();
    let exports: Vec<String> = world.exports.keys().map(|k| resolve.name_world_key(k)).collect();
    let is_command = exports.iter().any(|e| e.starts_with("wasi:cli/run"));
    Ok(ComponentShape { is_command, imports, exports })
}

/// Decode a component and validate it against the manifest in one step.
#[cfg(feature = "introspect")]
pub fn admit(manifest: &BundleManifest, component_bytes: &[u8]) -> Result<AdmissionReport, String> {
    Ok(check(manifest, &shape_from_component(component_bytes)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::{CommandGrant, FilesystemGrant};
    use crate::package::{BundleManifest, Entrypoint, PackageKind};

    fn manifest(caps: CapabilityManifest, entrypoint: bool) -> BundleManifest {
        BundleManifest {
            name: "uv".into(),
            version: "0.1.0".into(),
            kind: PackageKind::Application,
            description: String::new(),
            components: Vec::new(),
            entrypoints: if entrypoint {
                vec![Entrypoint { name: "uv".into(), component: "uv".into(), path: "/bin/uv".into(), args: vec![] }]
            } else {
                vec![]
            },
            requires: Vec::new(),
            provides: Vec::new(),
            filesystem: Vec::new(),
            default_capabilities: Some(caps),
            dependencies: Vec::new(),
            identity: None,
        }
    }

    fn fs_caps() -> CapabilityManifest {
        CapabilityManifest {
            filesystem: vec![FilesystemGrant { path: "/run/wasm/ipc/**".into(), mode: "read-write".into() }],
            ..Default::default()
        }
    }

    #[test]
    fn maps_imports_to_capabilities() {
        assert_eq!(required_capability("wasi:filesystem/types@0.2.6"), Some(Capability::Filesystem));
        assert_eq!(required_capability("wasmmachine:command/exec@0.1.0"), Some(Capability::Commands));
        assert_eq!(required_capability("wasi:http/outgoing-handler@0.2.0"), Some(Capability::Network));
        assert_eq!(required_capability("wasi:cli/run@0.2.6"), None); // ambient
        assert!(is_ambient("wasi:io/streams@0.2.6"));
        assert!(!is_ambient("wasi:filesystem/types@0.2.6"));
    }

    #[test]
    fn admits_runnable_with_matching_grants() {
        // uv-wit/uv-ipc shape: runnable, imports filesystem + wasi ambient.
        let shape = ComponentShape {
            is_command: true,
            imports: vec![
                "wasi:cli/exit@0.2.6".into(),
                "wasi:filesystem/types@0.2.6".into(),
                "wasi:filesystem/preopens@0.2.6".into(),
            ],
            exports: vec!["wasi:cli/run@0.2.6".into()],
        };
        let report = check(&manifest(fs_caps(), true), &shape);
        assert!(report.is_admitted(), "{:?}", report.findings);
        assert_eq!(report.warnings().count(), 0);
    }

    #[test]
    fn rejects_import_without_grant() {
        // imports command/exec but the manifest grants no commands capability.
        let shape = ComponentShape {
            is_command: true,
            imports: vec!["wasmmachine:command/exec@0.1.0".into()],
            exports: vec!["wasi:cli/run@0.2.6".into()],
        };
        let report = check(&manifest(CapabilityManifest::default(), true), &shape);
        assert!(!report.is_admitted());
        assert!(report.errors().any(|f| f.message.contains("command/exec") && f.message.contains("commands")));
    }

    #[test]
    fn warns_on_over_grant() {
        // grants commands but the component never imports command/exec.
        let caps = CapabilityManifest {
            commands: vec![CommandGrant { command: "python".into(), allowed_args: vec![] }],
            ..Default::default()
        };
        let shape = ComponentShape {
            is_command: true,
            imports: vec!["wasi:cli/exit@0.2.6".into()],
            exports: vec!["wasi:cli/run@0.2.6".into()],
        };
        let report = check(&manifest(caps, true), &shape);
        assert!(report.is_admitted()); // warning, not error
        assert!(report.warnings().any(|f| f.message.contains("grants commands")));
    }

    /// Manual end-to-end check against a real artifact + manifest. Runs only
    /// when WM_TEST_WASM and WM_TEST_MANIFEST are set; prints the derived shape
    /// and the admission report.
    #[cfg(feature = "introspect")]
    #[test]
    fn admit_real_artifact_when_env_set() {
        let (Ok(wasm), Ok(mani)) =
            (std::env::var("WM_TEST_WASM"), std::env::var("WM_TEST_MANIFEST"))
        else {
            return;
        };
        let bytes = std::fs::read(&wasm).unwrap();
        let manifest: BundleManifest =
            serde_json::from_str(&std::fs::read_to_string(&mani).unwrap()).unwrap();
        let shape = super::shape_from_component(&bytes).unwrap();
        eprintln!(
            "shape: is_command={} imports={} exports={:?}",
            shape.is_command,
            shape.imports.len(),
            shape.exports
        );
        let report = check(&manifest, &shape);
        eprintln!("admitted={}", report.is_admitted());
        for f in &report.findings {
            eprintln!("  [{:?}] {}", f.severity, f.message);
        }
    }

    #[test]
    fn command_mailbox_grant_is_not_over_grant() {
        // uv-wit / uv-ipc: imports filesystem (for the mailbox) and is granted
        // /run/wasm/ipc + commands, but does NOT import command/exec.
        let caps = CapabilityManifest {
            filesystem: vec![
                FilesystemGrant { path: "/workspace/**".into(), mode: "read-write".into() },
                FilesystemGrant { path: "/run/wasm/ipc/**".into(), mode: "read-write".into() },
            ],
            commands: vec![CommandGrant { command: "python".into(), allowed_args: vec![] }],
            ..Default::default()
        };
        let shape = ComponentShape {
            is_command: true,
            imports: vec!["wasi:filesystem/types@0.2.6".into()],
            exports: vec!["wasi:cli/run@0.2.6".into()],
        };
        let report = check(&manifest(caps, true), &shape);
        assert!(report.is_admitted());
        assert_eq!(report.warnings().count(), 0, "{:?}", report.findings);
    }

    #[test]
    fn rejects_entrypoint_on_non_runnable() {
        // manifest claims an entrypoint, but the component is a reactor.
        let shape = ComponentShape {
            is_command: false,
            imports: vec![],
            exports: vec!["uv:core/engine@0.1.0".into()],
        };
        let report = check(&manifest(CapabilityManifest::default(), true), &shape);
        assert!(!report.is_admitted());
        assert!(report.errors().any(|f| f.message.contains("not runnable")));
    }
}
