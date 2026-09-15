//! `fc-model attenuate` — check attenuation between a parent and
//! a child [`AuthoritySet`] under a compiled model. Emits the
//! resulting [`AttenuationSummary`] on Allow, and the underlying
//! [`AttenuationError`] on Deny.

use std::io::Write;
use std::path::Path;

use security_model_core::CompiledModel;
use security_model_iam::{verify_attenuation, AttenuationSummary, AuthoritySet};
use serde::Serialize;

use crate::ExitCode;

/// Command-line inputs for `fc-model attenuate`.
#[derive(Clone, Debug)]
pub struct AttenuateArgs {
    /// Compiled-model JSON.
    pub model: std::path::PathBuf,
    /// Parent authority-set JSON.
    pub parent: std::path::PathBuf,
    /// Child authority-set JSON.
    pub child: std::path::PathBuf,
    /// Emit JSON instead of the human render.
    pub json: bool,
}

/// The report shape.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    /// `"allow"` when the child attenuates the parent; `"deny"`
    /// otherwise.
    pub decision: &'static str,
    /// The provenance summary when allowed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<AttenuationSummary>,
    /// The failure detail when denied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Run `fc-model attenuate`.
pub fn run(args: &AttenuateArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
    let model: CompiledModel = match read_json(&args.model, stderr, "model") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let parent: AuthoritySet = match read_json(&args.parent, stderr, "parent") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let child: AuthoritySet = match read_json(&args.child, stderr, "child") {
        Ok(v) => v,
        Err(code) => return code,
    };

    let (report, code) = match verify_attenuation(&model, &parent, &child) {
        Ok(sum) => (
            Report {
                decision: "allow",
                summary: Some(sum),
                error: None,
            },
            ExitCode::Allow,
        ),
        Err(e) => (
            Report {
                decision: "deny",
                summary: None,
                error: Some(e.to_string()),
            },
            ExitCode::Deny,
        ),
    };

    if args.json {
        if let Err(e) = serde_json::to_writer_pretty(&mut *stdout, &report) {
            let _ = writeln!(stderr, "fc-model attenuate: writing output: {e}");
            return ExitCode::Framing;
        }
        let _ = writeln!(stdout);
    } else if let Err(e) = write_human(stdout, &report) {
        let _ = writeln!(stderr, "fc-model attenuate: writing output: {e}");
        return ExitCode::Framing;
    }
    code
}

fn read_json<T: serde::de::DeserializeOwned>(
    path: &Path,
    stderr: &mut dyn Write,
    label: &str,
) -> Result<T, ExitCode> {
    let bytes = std::fs::read(path).map_err(|e| {
        let _ = writeln!(stderr, "fc-model attenuate: reading {label}: {e}");
        ExitCode::Config
    })?;
    serde_json::from_slice(&bytes).map_err(|e| {
        let _ = writeln!(stderr, "fc-model attenuate: parsing {label} JSON: {e}");
        ExitCode::Framing
    })
}

fn write_human(w: &mut dyn Write, r: &Report) -> std::io::Result<()> {
    writeln!(w, "decision : {}", r.decision)?;
    if let Some(sum) = &r.summary {
        writeln!(w, "bindings ({}):", sum.bindings.len())?;
        for b in &sum.bindings {
            let child_scope = b
                .child
                .resource
                .as_deref()
                .unwrap_or("<unbounded>");
            let parent_scope = b
                .parent
                .resource
                .as_deref()
                .unwrap_or("<unbounded>");
            writeln!(
                w,
                "  - cap={:?}  child={}  parent={}",
                b.child.capability, child_scope, parent_scope
            )?;
        }
    }
    if let Some(err) = &r.error {
        writeln!(w, "error    : {err}")?;
    }
    Ok(())
}
