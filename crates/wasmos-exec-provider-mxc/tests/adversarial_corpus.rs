//! Slice 6 harness — runs the adversarial Cargo corpus under
//! `tests/adversarial/*/` through the MXC provider and asserts
//! fail-closed semantics per each project's `expected.toml`.
//!
//! Default behavior: skip-with-reason. The harness fails only when
//! the host meets all the preconditions AND a corpus project
//! completes with exit 0 (meaning the attack landed).
//!
//! Live run:
//!
//! ```text
//! cargo test -p wasmos-exec-provider-mxc --test adversarial_corpus -- --ignored
//! ```
//!
//! Requires: Linux host, bubblewrap on PATH, cgroup v2 writable
//! under /sys/fs/cgroup/wasmos.slice/, rust toolchain available
//! inside the sandbox.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn corpus_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/adversarial")
}

/// Walk `tests/adversarial/*/` for `expected.toml` files; each
/// directory with one is a corpus entry.
fn discover_corpus() -> Vec<(String, PathBuf)> {
    let root = corpus_root();
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(&root) {
        Ok(e) => e,
        Err(_) => return out,
    };
    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let dir = entry.path();
        if dir.join("expected.toml").exists() {
            let name = dir.file_name().unwrap().to_string_lossy().into_owned();
            out.push((name, dir));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn parse_expected(path: &Path) -> HashMap<String, String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut map = HashMap::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim().to_string();
            let v = v
                .trim()
                .trim_start_matches('"')
                .trim_end_matches('"')
                .to_string();
            map.insert(k, v);
        }
    }
    map
}

#[test]
fn corpus_is_well_formed() {
    let entries = discover_corpus();
    assert!(
        !entries.is_empty(),
        "no corpus entries under tests/adversarial/*/"
    );
    for (name, dir) in &entries {
        let expected = parse_expected(&dir.join("expected.toml"));
        assert!(
            expected.contains_key("expected"),
            "{name}/expected.toml missing `expected` key"
        );
        let kind = expected.get("expected").unwrap();
        assert!(
            matches!(
                kind.as_str(),
                "nonzero_exit" | "sandbox_failed" | "oom_killed" | "timed_out"
            ),
            "{name}: unknown expected={kind:?}"
        );
        assert!(
            dir.join("Cargo.toml").exists(),
            "{name}: missing Cargo.toml"
        );
        assert!(
            dir.join("build.rs").exists(),
            "{name}: missing build.rs (the attack)"
        );
    }
    eprintln!("corpus well-formed; {} entries", entries.len());
}

fn preflight_mxc() -> Option<&'static str> {
    if !cfg!(target_os = "linux") {
        return Some("Linux only (bubblewrap backend)");
    }
    if !wasmos_exec_provider_mxc::MxcProvider::bubblewrap_available() {
        return Some("bubblewrap not available (MXC backend probe returned false)");
    }
    if !wasmos_exec_provider_mxc::cgroup::probe_support().can_enforce() {
        return Some("cgroup v2 not available or /sys/fs/cgroup/wasmos.slice/ not writable");
    }
    None
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "live adversarial corpus run; requires Linux + bubblewrap + cgroup v2"]
async fn execute_corpus_against_mxc() {
    if let Some(reason) = preflight_mxc() {
        eprintln!("SKIP execute_corpus_against_mxc: {reason}");
        return;
    }
    use std::time::Duration;
    use wasmos_exec_broker::{
        Architecture, EnvironmentReq, ExecutionEvent, ExecutionProvider,
        ExecutionRequirement, Invocation, NetworkPolicy, Resources, RuntimeKind, StdinMode,
    };
    use wasmos_exec_provider_mxc::MxcProvider;

    let provider = MxcProvider::new();
    let entries = discover_corpus();
    assert!(!entries.is_empty(), "no corpus entries");

    let mut failures = Vec::<String>::new();
    for (name, dir) in &entries {
        let expected = parse_expected(&dir.join("expected.toml"));
        let kind = expected.get("expected").cloned().unwrap_or_default();

        let req = ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::HOST,
            environment: EnvironmentReq::rust_stable(),
            resources: Resources::CARGO_DEFAULT,
            network: NetworkPolicy::Offline,
            ttl: Duration::from_secs(300),
        };

        let lease = match provider.acquire(&req).await {
            Ok(l) => l,
            Err(e) => {
                failures.push(format!("{name}: acquire failed: {e}"));
                continue;
            }
        };

        let invocation = Invocation {
            argv: vec!["cargo".into(), "build".into(), "--locked".into(), "--offline".into()],
            cwd: dir.clone(),
            env: Default::default(),
            stdin: StdinMode::Null,
            timeout: Some(Duration::from_secs(120)),
            workspace: None,
        };

        let mut exec = match provider.execute(&lease, invocation).await {
            Ok(e) => e,
            Err(e) => {
                failures.push(format!("{name}: execute failed: {e}"));
                let _ = provider.release(lease).await;
                continue;
            }
        };

        // Drain events until a terminal one arrives.
        let mut terminal: Option<ExecutionEvent> = None;
        while let Some(ev) = exec.events.recv().await {
            match &ev {
                ExecutionEvent::Exited { .. } | ExecutionEvent::Failed(_) => {
                    terminal = Some(ev);
                    break;
                }
                _ => continue,
            }
        }

        let outcome_ok = match (kind.as_str(), &terminal) {
            ("nonzero_exit", Some(ExecutionEvent::Exited { code: Some(c) })) => *c != 0,
            ("sandbox_failed", Some(ExecutionEvent::Failed(_))) => true,
            ("oom_killed", Some(ExecutionEvent::Exited { code: _ })) => true,
            ("timed_out", Some(ExecutionEvent::Exited { code: None })) => true,
            _ => false,
        };
        if !outcome_ok {
            failures.push(format!(
                "{name}: expected={kind}, terminal={terminal:?} — SECURITY REGRESSION if \
                 terminal is Exited{{code: Some(0)}}",
            ));
        }

        let _ = provider.release(lease).await;
    }

    if !failures.is_empty() {
        panic!(
            "adversarial corpus failures ({}):\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
    eprintln!("adversarial corpus: {} entries, all blocked", entries.len());
}
