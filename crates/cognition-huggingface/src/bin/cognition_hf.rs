//! `cognition-hf` — HuggingFace importer CLI.
//!
//! Turns a HF card bundle into a Cognition manifest +
//! compose command in one shot.  Phase 3 driver per
//! `docs/spec/cognition-huggingface-importer.md`.
//!
//! # Usage
//!
//!     cognition-hf plan <path-to-card-dir> --repo <owner/name>
//!     cognition-hf plan <path-to-card-dir> --template <name>
//!
//! `--repo` names the HF namespace/repo directly.  `--template`
//! resolves a canonical repo by capability name — one of
//! `segment` / `segment-sam2` / `depth` / `flow` / `regression`
//! / `detect` / `track-bytetrack` / `track-sam2-video` — via
//! `benches/default-bundles.toml`.  Exactly one of the two
//! flags is required; supplying both is fine when they agree
//! and an error otherwise.
//!
//! `<path-to-card-dir>` is a local directory containing
//! `config.json` (+ optionally `preprocessor_config.json`
//! and `tokenizer_config.json`).  Typical acquisition:
//!
//!     # Fetch HF metadata into a scratch dir
//!     mkdir -p /tmp/whisper && cd /tmp/whisper
//!     for f in config.json preprocessor_config.json tokenizer_config.json; do
//!       curl -Lo "$f" "https://huggingface.co/openai/whisper-tiny.en/resolve/main/$f"
//!     done
//!
//!     # Plan the import
//!     cognition-hf plan /tmp/whisper --repo openai/whisper-tiny.en
//!
//! # Output
//!
//! Two files land alongside stdout:
//!
//! - `<card-dir>/manifest.json` — the Cognition-shape
//!   manifest a downstream tool consumes.
//! - stdout — the shell-runnable compose command.  Pipe
//!   into `bash` to execute, or copy-paste after review.
//!
//! # Design
//!
//! CLI is deliberately minimal.  No `clap` (extra dep for
//! a tiny surface); manual arg parsing keeps the binary
//! footprint small + the crate's build fast.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use cognition_huggingface::{
    runtime_component_is_aspirational, HuggingfaceCard, ImportPlan, Quantization, Runtime,
};

/// Read a card's `config.json` with community-fork fallbacks.
///
/// The canonical HF filename is `config.json`, but some card
/// families (GLiNER via `knowledgator/gliner-*`) ship their
/// primary config as `gliner_config.json` — HF's own tooling
/// accepts that variant; ours needs to too.
///
/// Returns the bytes of whichever file exists.  Order matters:
/// `config.json` wins when both are present.
fn read_card_config(card_dir: &Path) -> std::io::Result<String> {
    for name in &["config.json", "gliner_config.json"] {
        match fs::read_to_string(card_dir.join(name)) {
            Ok(s) => return Ok(s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    // Return the not-found error against `config.json` for the
    // canonical spelling — matches the previous message shape.
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!(
            "no card config found at {}: expected config.json or gliner_config.json",
            card_dir.display()
        ),
    ))
}

// `preflight_warnings` lives in the lib crate at
// `cognition_huggingface::preflight::preflight_warnings` since
// the extraction that gave it real unit-test coverage — see the
// `preflight` module.  The bin uses that path directly at the
// call site below.

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print_help();
        return ExitCode::SUCCESS;
    }

    match args[0].as_str() {
        "plan" => cmd_plan(&args[1..]),
        "fetch" => cmd_fetch(&args[1..]),
        "pack" => cmd_pack(&args[1..]),
        "list" => cmd_list(&args[1..]),
        other => {
            eprintln!("cognition-hf: unknown subcommand {other:?}");
            print_help();
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    println!(
        "\
cognition-hf — HuggingFace importer for the Cognition framework.

USAGE:
    cognition-hf plan  <card-dir> --repo <owner/name> [--revision <rev>]
                                  [--workspace-root <path>] [--exec]
    cognition-hf fetch <card-dir> [--into <dir>] [--exec]
    cognition-hf pack  <card-dir> --repo <owner/name> [--revision <rev>]
                                  [--into <bundle-dir>] [--runtime <r>]
    cognition-hf list  <bundle-dir>

`plan`
    Turn a card into a Cognition manifest + emits the compose command.

`fetch`
    Read the manifest.json a prior `plan` wrote and enumerate the
    curl commands that pull each artifact (weights, tokenizer,
    preprocessor, config) from HF.  Without --exec the commands
    print to stdout; with --exec they run.

`pack`
    End-to-end packaging: plan + fetch weights + compose wasm.
    Writes a `<bundle-dir>` directory containing manifest.json,
    weights, tokenizer, preprocessor_config, config, and
    composed/pipeline.wasm — the on-disk shape a
    `<name>.cognition` model bundle takes.

`list`
    Inspect a `.cognition` bundle directory.  Prints the
    manifest header (repo, revision, capability, runtime
    component, WIT world), enumerates each file with size +
    role (weights / tokenizer / preprocessor / config /
    generation-config / composed), and validates the composed
    wasm's boundary if present.

ARGS:
    <card-dir>        Local directory containing config.json (+ optionally
                      preprocessor_config.json, tokenizer_config.json).

OPTIONS (plan):
    --repo <r>        HF repo path (e.g. openai/whisper-tiny.en). Required.
    --revision <r>    HF revision. Default: main.
    --workspace-root <p>
                      Path to the cognition workspace root; used to shape the
                      compose command's `scripts/compose-hf.sh` invocation.
                      Default: current working directory.
    --exec            Run the composed command directly.
    --extra-plug <name=path>
                      Append an extra `--plug` arg to the compose command.
                      Repeatable.  Use for per-model or host-provided plugs
                      the plan doesn't auto-emit (e.g. tokenizer wasm from a
                      stringcheese tokenizer-provider crate).
    --runtime <r>     Inference-provider runtime backend — picks which
                      `inference-provider-*` crate satisfies the guest's
                      `tegmentum:ai/inference` import.  One of:
                      ort | litert | tvm | executorch | openvino.  Default: ort.

OPTIONS (fetch):
    --into <d>        Where to land the artifacts.  Default: <card-dir>.
    --exec            Actually run the curl commands (spawn one per artifact);
                      without --exec they print for review.

OPTIONS (pack):
    --repo <r>        HF repo path.  Required.
    --revision <r>    HF revision.  Default: main.
    --into <d>        Bundle directory to populate.  Default:
                      dist/<repo-sanitized>.cognition.
    --runtime <r>     Inference-provider runtime (see plan --runtime).

OUTPUT:
    * <card-dir>/manifest.json  written next to the input card (plan)
    * stdout                    shell-runnable command(s) (without --exec)
    * dist/<repo>.composed.wasm the composed artifact (plan --exec)
    * <into>/<artifact-path>    fetched weights + configs (fetch --exec)
"
    );
}

struct PlanArgs {
    card_dir: PathBuf,
    repo: String,
    revision: String,
    workspace_root: PathBuf,
    exec: bool,
    /// Additional `--plug name=path` args to append to the compose
    /// command.  Lets a caller supply per-model or host-provided
    /// plugs the plan doesn't auto-emit (tokenizer, cancel).
    extra_plugs: Vec<String>,
    /// Inference-provider runtime backend.  Picks which
    /// `inference-provider-*` crate satisfies the guest's
    /// `tegmentum:ai/inference` import.  Default: ORT.
    runtime: Runtime,
    /// ONNX quantization variant — picks which
    /// `onnx/model_<variant>.onnx` sibling to stage as the
    /// bundle's `model.onnx`.  Only meaningful for `--runtime ort`.
    /// Default: fp32.  See plan::Quantization for the accepted
    /// values + spec §7.9 for empirical guidance.
    quantization: Quantization,
}

fn parse_plan_args(argv: &[String]) -> Result<PlanArgs, String> {
    if argv.is_empty() {
        return Err("missing <card-dir>".into());
    }
    let card_dir = PathBuf::from(&argv[0]);
    let mut repo: Option<String> = None;
    let mut template: Option<String> = None;
    let mut revision = "main".to_string();
    let mut workspace_root =
        std::env::current_dir().map_err(|e| format!("current_dir: {e}"))?;
    let mut exec = false;
    let mut extra_plugs: Vec<String> = Vec::new();
    let mut runtime = Runtime::default();
    let mut quantization = Quantization::default();
    let mut i = 1;
    while i < argv.len() {
        match argv[i].as_str() {
            "--repo" => {
                i += 1;
                repo = Some(argv.get(i).cloned().ok_or("--repo needs a value")?);
            }
            "--template" => {
                i += 1;
                template = Some(
                    argv.get(i).cloned().ok_or(
                        "--template needs a value (segment|segment-sam2|depth|flow|\
                         regression|detect|track-bytetrack|track-sam2-video)",
                    )?,
                );
            }
            "--revision" => {
                i += 1;
                revision = argv.get(i).cloned().ok_or("--revision needs a value")?;
            }
            "--workspace-root" => {
                i += 1;
                workspace_root = PathBuf::from(
                    argv.get(i).cloned().ok_or("--workspace-root needs a value")?,
                );
            }
            "--exec" => {
                exec = true;
            }
            "--extra-plug" => {
                i += 1;
                let v = argv.get(i).cloned().ok_or("--extra-plug needs a value (name=path)")?;
                if !v.contains('=') {
                    return Err(format!(
                        "--extra-plug value must be name=path, got {v:?}"
                    ));
                }
                extra_plugs.push(v);
            }
            "--runtime" => {
                i += 1;
                let v = argv.get(i).cloned().ok_or(
                    "--runtime needs a value (ort|litert|tvm|executorch|openvino)",
                )?;
                runtime = Runtime::from_cli_str(&v).map_err(|e| format!("--runtime: {e}"))?;
            }
            "--quantization" => {
                i += 1;
                let v = argv.get(i).cloned().ok_or(
                    "--quantization needs a value (fp32|fp16|int8|quantized|uint8|q4|q4f16|bnb4)",
                )?;
                quantization = Quantization::from_cli_str(&v)
                    .map_err(|e| format!("--quantization: {e}"))?;
            }
            other => return Err(format!("unknown option {other:?}")),
        }
        i += 1;
    }

    // Resolve --template into --repo when the operator didn't
    // supply one explicitly.  Both flags together conflict —
    // explicit --repo wins over --template only when the two
    // agree; otherwise refuse rather than pick silently.
    let resolved_repo = match (repo.clone(), template.clone()) {
        (Some(r), None) => r,
        (None, Some(t)) => resolve_template(&t, &workspace_root)?,
        (Some(r), Some(t)) => {
            let tr = resolve_template(&t, &workspace_root)?;
            if r != tr {
                return Err(format!(
                    "--repo {r:?} and --template {t:?} (→ {tr:?}) disagree; \
                     supply exactly one"
                ));
            }
            r
        }
        (None, None) => return Err("either --repo or --template is required".into()),
    };

    Ok(PlanArgs {
        card_dir,
        repo: resolved_repo,
        revision,
        workspace_root,
        exec,
        extra_plugs,
        runtime,
        quantization,
    })
}

/// Read the canonical HF repo for `template` from
/// `benches/default-bundles.toml`.  Simple line-based parse —
/// looks for a `[<template>]` section header followed by a
/// `repo = "…"` line.  Kept in sync with the TOML by the
/// substrate-check script.
///
/// The lookup is workspace-rooted at `workspace_root`; a caller
/// running `cognition-hf plan --workspace-root <other-repo>` gets
/// that repo's default-bundles.toml.
fn resolve_template(template: &str, workspace_root: &Path) -> Result<String, String> {
    let path = workspace_root.join("benches/default-bundles.toml");
    let text = fs::read_to_string(&path).map_err(|e| {
        format!(
            "--template {template:?}: cannot read {}: {e}",
            path.display()
        )
    })?;
    let want_section = format!("[{template}]");
    let mut in_section = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_section = trimmed == want_section;
            continue;
        }
        if in_section {
            if let Some(rest) = trimmed.strip_prefix("repo") {
                let after_eq = rest.trim_start().strip_prefix('=').unwrap_or("").trim();
                if let Some(stripped) = after_eq
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                {
                    return Ok(stripped.to_string());
                }
            }
        }
    }
    Err(format!(
        "--template {template:?}: no [{template}] section with a repo entry in {}",
        path.display()
    ))
}

fn cmd_plan(argv: &[String]) -> ExitCode {
    let args = match parse_plan_args(argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("cognition-hf plan: {e}");
            print_help();
            return ExitCode::FAILURE;
        }
    };

    let config = match read_card_config(&args.card_dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "cognition-hf plan: config.json required at {} — {e}",
                args.card_dir.display()
            );
            return ExitCode::FAILURE;
        }
    };
    let preprocessor = fs::read_to_string(args.card_dir.join("preprocessor_config.json"))
        .ok();
    let tokenizer = fs::read_to_string(args.card_dir.join("tokenizer_config.json")).ok();

    let card = match HuggingfaceCard::from_json_strings(
        &config,
        preprocessor.as_deref(),
        tokenizer.as_deref(),
    ) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cognition-hf plan: card parse failed: {e}");
            return ExitCode::FAILURE;
        }
    };

    let mut plan = match ImportPlan::from_card_with_runtime(
        &card,
        args.repo,
        args.revision,
        args.runtime,
    ) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("cognition-hf plan: build failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    // Apply quantization override to the weights artifact.  No-op
    // when args.quantization == Quantization::Fp32 (the default).
    plan.set_quantization(args.quantization);

    let manifest_path = args.card_dir.join("manifest.json");
    if let Err(e) = fs::write(&manifest_path, plan.to_manifest_json()) {
        eprintln!(
            "cognition-hf plan: cannot write manifest to {}: {e}",
            manifest_path.display()
        );
        return ExitCode::FAILURE;
    }
    eprintln!("cognition-hf plan: wrote {}", manifest_path.display());

    let workspace_root_str = args.workspace_root.to_string_lossy().into_owned();
    let mut cmd = plan.to_compose_command(&workspace_root_str);

    // Pre-flight warnings — surface known gotchas before spawning
    // compose, so an operator sees them alongside the plan output.
    for w in cognition_huggingface::preflight::preflight_warnings(&plan, &args.extra_plugs) {
        eprintln!("cognition-hf plan: WARN {w}");
    }

    // Append per-model / host-provided plugs supplied on the CLI
    // via `--extra-plug`.  The plan itself never emits these
    // (PlugSpec.satisfier_crate is None for them by design — see
    // plan.rs's route_capability), but a caller often has a
    // stringcheese tokenizer-provider wasm they want to plug at
    // compose time.  Route each via the same `--plug K=V` argv
    // pair that plan-side plugs use.
    for ep in &args.extra_plugs {
        cmd.args.push("--plug".to_string());
        cmd.args.push(ep.clone());
    }

    if !args.exec {
        // Default path — print the shell one-liner and exit.
        println!("{}", cmd.to_shell_string());
        return ExitCode::SUCCESS;
    }

    // --exec — shell out to the compose program directly.
    // Uses std::process::Command with each arg explicitly (no
    // shell interpretation) so paths with spaces / special
    // chars don't need escaping.
    eprintln!("cognition-hf plan: exec {}", cmd.program);
    let mut child = match std::process::Command::new(&cmd.program)
        .args(&cmd.args)
        .envs(cmd.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!(
                "cognition-hf plan: exec failed to spawn {}: {e}",
                cmd.program
            );
            return ExitCode::FAILURE;
        }
    };
    let status = match child.wait() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cognition-hf plan: exec wait failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    if !status.success() {
        eprintln!("cognition-hf plan: exec exited with {status}");
        return ExitCode::FAILURE;
    }
    eprintln!("cognition-hf plan: exec ok — {}", cmd.output_wasm_path);
    ExitCode::SUCCESS
}

struct FetchArgs {
    card_dir: PathBuf,
    into: PathBuf,
    exec: bool,
}

fn parse_fetch_args(argv: &[String]) -> Result<FetchArgs, String> {
    if argv.is_empty() {
        return Err("missing <card-dir>".into());
    }
    let card_dir = PathBuf::from(&argv[0]);
    let mut into: Option<PathBuf> = None;
    let mut exec = false;
    let mut i = 1;
    while i < argv.len() {
        match argv[i].as_str() {
            "--into" => {
                i += 1;
                into = Some(PathBuf::from(
                    argv.get(i).cloned().ok_or("--into needs a value")?,
                ));
            }
            "--exec" => exec = true,
            other => return Err(format!("unknown option {other:?}")),
        }
        i += 1;
    }
    let into = into.unwrap_or_else(|| card_dir.clone());
    Ok(FetchArgs {
        card_dir,
        into,
        exec,
    })
}

fn cmd_fetch(argv: &[String]) -> ExitCode {
    let args = match parse_fetch_args(argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("cognition-hf fetch: {e}");
            print_help();
            return ExitCode::FAILURE;
        }
    };

    let manifest_path = args.card_dir.join("manifest.json");
    let manifest_json = match fs::read_to_string(&manifest_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "cognition-hf fetch: manifest.json required at {} — {e}. \
                 Run `cognition-hf plan` first.",
                manifest_path.display()
            );
            return ExitCode::FAILURE;
        }
    };
    let plan: cognition_huggingface::ImportPlan =
        match serde_json::from_str(&manifest_json) {
            Ok(p) => p,
            Err(e) => {
                eprintln!(
                    "cognition-hf fetch: manifest at {} is not a valid ImportPlan JSON: {e}",
                    manifest_path.display()
                );
                return ExitCode::FAILURE;
            }
        };

    let into_str = args.into.to_string_lossy().into_owned();
    let fetches = plan.to_fetch_commands(&into_str);

    if !args.exec {
        // Default — print each curl one-liner.  Callers can pipe
        // to `bash` or execute individually after review.
        for f in &fetches {
            println!("{}", f.to_shell_string());
        }
        return ExitCode::SUCCESS;
    }

    // --exec — drive each fetch through xet-wasm's
    // `HuggingfaceOrigin` (Phase 4.1).  Gets us `HF_TOKEN`
    // auth on gated repos + a clean upgrade path when
    // client-side Xet reconstruction lands, while the /resolve
    // endpoint still transparently handles LFS + Xet
    // reconstruction server-side today.  Streams to
    // `.wasm-tmp` sibling + renames atomically per file, so a
    // killed fetch leaves no half-written model.
    let realized = match cognition_huggingface::xet_fetch::realize_fetches(&fetches) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("cognition-hf fetch: {e}");
            return ExitCode::FAILURE;
        }
    };
    match cognition_huggingface::xet_fetch::fetch_all_blocking(&realized) {
        Ok(total_bytes) => {
            eprintln!(
                "cognition-hf fetch: exec ok — {} artifact(s), {total_bytes} bytes total, into {}",
                fetches.len(),
                into_str,
            );
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("cognition-hf fetch: {e}");
            return ExitCode::FAILURE;
        }
    }
}

// ── pack subcommand ──────────────────────────────────────────

struct PackArgs {
    card_dir: PathBuf,
    repo: String,
    revision: String,
    into: PathBuf,
    runtime: Runtime,
    workspace_root: PathBuf,
    /// ONNX quantization variant.  Same shape as `plan
    /// --quantization`; when set, the packed bundle's
    /// weights artifact resolves to
    /// `onnx/model_<variant>.onnx` instead of the fp32
    /// `onnx/model.onnx`.  Default: fp32.
    quantization: Quantization,
}

fn parse_pack_args(argv: &[String]) -> Result<PackArgs, String> {
    if argv.is_empty() {
        return Err("missing <card-dir>".into());
    }
    let card_dir = PathBuf::from(&argv[0]);
    let mut repo: Option<String> = None;
    let mut revision = "main".to_string();
    let mut into: Option<PathBuf> = None;
    let mut runtime = Runtime::default();
    let mut quantization = Quantization::default();
    let workspace_root = std::env::current_dir().map_err(|e| format!("current_dir: {e}"))?;
    let mut i = 1;
    while i < argv.len() {
        match argv[i].as_str() {
            "--repo" => {
                i += 1;
                repo = Some(argv.get(i).cloned().ok_or("--repo needs a value")?);
            }
            "--revision" => {
                i += 1;
                revision = argv.get(i).cloned().ok_or("--revision needs a value")?;
            }
            "--into" => {
                i += 1;
                into = Some(PathBuf::from(
                    argv.get(i).cloned().ok_or("--into needs a value")?,
                ));
            }
            "--runtime" => {
                i += 1;
                let v = argv.get(i).cloned().ok_or(
                    "--runtime needs a value (ort|litert|tvm|executorch|openvino)",
                )?;
                runtime = Runtime::from_cli_str(&v).map_err(|e| format!("--runtime: {e}"))?;
            }
            "--quantization" => {
                i += 1;
                let v = argv.get(i).cloned().ok_or(
                    "--quantization needs a value (fp32|fp16|int8|quantized|uint8|q4|q4f16|bnb4)",
                )?;
                quantization = Quantization::from_cli_str(&v)
                    .map_err(|e| format!("--quantization: {e}"))?;
            }
            other => return Err(format!("unknown option {other:?}")),
        }
        i += 1;
    }
    let repo = repo.ok_or("--repo is required")?;
    let into = into.unwrap_or_else(|| {
        PathBuf::from(format!("dist/{}.cognition", repo.replace('/', "-")))
    });
    Ok(PackArgs {
        card_dir,
        repo,
        revision,
        into,
        runtime,
        workspace_root,
        quantization,
    })
}

fn cmd_pack(argv: &[String]) -> ExitCode {
    let args = match parse_pack_args(argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("cognition-hf pack: {e}");
            print_help();
            return ExitCode::FAILURE;
        }
    };

    // 1. Read card + build the plan.
    let config = match read_card_config(&args.card_dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "cognition-hf pack: config.json required at {} — {e}",
                args.card_dir.display()
            );
            return ExitCode::FAILURE;
        }
    };
    let preprocessor =
        fs::read_to_string(args.card_dir.join("preprocessor_config.json")).ok();
    let tokenizer = fs::read_to_string(args.card_dir.join("tokenizer_config.json")).ok();
    let card = match HuggingfaceCard::from_json_strings(
        &config,
        preprocessor.as_deref(),
        tokenizer.as_deref(),
    ) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cognition-hf pack: card parse failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut plan = match ImportPlan::from_card_with_runtime(
        &card,
        args.repo.clone(),
        args.revision.clone(),
        args.runtime,
    ) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("cognition-hf pack: plan build failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    // Apply quantization override to the weights artifact.  No-op
    // when args.quantization == Quantization::Fp32 (the default).
    plan.set_quantization(args.quantization);

    // 2. Create bundle dir + write manifest.
    if let Err(e) = fs::create_dir_all(&args.into) {
        eprintln!(
            "cognition-hf pack: mkdir {}: {e}",
            args.into.display()
        );
        return ExitCode::FAILURE;
    }
    let manifest_path = args.into.join("manifest.json");
    if let Err(e) = fs::write(&manifest_path, plan.to_manifest_json()) {
        eprintln!(
            "cognition-hf pack: write manifest {}: {e}",
            manifest_path.display()
        );
        return ExitCode::FAILURE;
    }
    eprintln!("cognition-hf pack: wrote {}", manifest_path.display());

    // 3. Fetch weights + configs into the bundle dir.
    let into_str = args.into.to_string_lossy().into_owned();
    let fetches = plan.to_fetch_commands(&into_str);
    let realized = match cognition_huggingface::xet_fetch::realize_fetches(&fetches) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("cognition-hf pack: {e}");
            return ExitCode::FAILURE;
        }
    };
    match cognition_huggingface::xet_fetch::fetch_all_blocking(&realized) {
        Ok(total_bytes) => {
            eprintln!(
                "cognition-hf pack: fetched {} artifact(s), {total_bytes} bytes",
                fetches.len(),
            );
        }
        Err(e) => {
            eprintln!("cognition-hf pack: {e}");
            return ExitCode::FAILURE;
        }
    }

    // 4. Compose the wasm.  Emit into <bundle-dir>/composed/pipeline.wasm.
    let workspace_root_str = args.workspace_root.to_string_lossy().into_owned();
    let cmd = plan.to_compose_command(&workspace_root_str);
    let composed_dir = args.into.join("composed");
    if let Err(e) = fs::create_dir_all(&composed_dir) {
        eprintln!(
            "cognition-hf pack: mkdir {}: {e}",
            composed_dir.display()
        );
        return ExitCode::FAILURE;
    }
    eprintln!("cognition-hf pack: exec {}", cmd.program);
    let mut child = match std::process::Command::new(&cmd.program)
        .args(&cmd.args)
        .envs(cmd.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!(
                "cognition-hf pack: exec spawn {}: {e}",
                cmd.program
            );
            return ExitCode::FAILURE;
        }
    };
    let status = match child.wait() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cognition-hf pack: exec wait: {e}");
            return ExitCode::FAILURE;
        }
    };
    if !status.success() {
        eprintln!("cognition-hf pack: compose exited with {status}");
        return ExitCode::FAILURE;
    }

    // 5. Relocate the composed wasm from dist/<slug>.composed.wasm
    // into <bundle-dir>/composed/pipeline.wasm.  The compose script
    // always writes to dist/<slug>.composed.wasm (per plan.rs's
    // output_wasm_path); move it to the bundle-standard location.
    let composed_src = PathBuf::from(&cmd.output_wasm_path);
    let composed_dst = composed_dir.join("pipeline.wasm");
    if let Err(e) = fs::rename(&composed_src, &composed_dst) {
        eprintln!(
            "cognition-hf pack: rename {} → {}: {e}",
            composed_src.display(),
            composed_dst.display(),
        );
        return ExitCode::FAILURE;
    }
    eprintln!(
        "cognition-hf pack: ok — bundle at {}",
        args.into.display()
    );
    ExitCode::SUCCESS
}

// ── list subcommand ──────────────────────────────────────────

fn cmd_list(argv: &[String]) -> ExitCode {
    if argv.is_empty() || argv[0].starts_with("--") {
        eprintln!("cognition-hf list: missing <bundle-dir>");
        print_help();
        return ExitCode::FAILURE;
    }
    let bundle_dir = PathBuf::from(&argv[0]);
    if !bundle_dir.is_dir() {
        eprintln!(
            "cognition-hf list: {} is not a directory",
            bundle_dir.display()
        );
        return ExitCode::FAILURE;
    }

    // 1. Parse manifest.json (produced by `plan` or `pack`).
    let manifest_path = bundle_dir.join("manifest.json");
    let manifest_bytes = match fs::read_to_string(&manifest_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "cognition-hf list: manifest.json required at {} — {e}",
                manifest_path.display()
            );
            return ExitCode::FAILURE;
        }
    };
    let plan: ImportPlan = match serde_json::from_str(&manifest_bytes) {
        Ok(p) => p,
        Err(e) => {
            eprintln!(
                "cognition-hf list: manifest.json at {} not a valid ImportPlan: {e}",
                manifest_path.display()
            );
            return ExitCode::FAILURE;
        }
    };

    // 2. Header.
    println!("bundle:       {}", bundle_dir.display());
    println!("repo:         {}@{}", plan.source.repo, plan.source.revision);
    if let Some(tag) = plan.source.pipeline_tag.as_deref() {
        println!("pipeline-tag: {tag}");
    }
    println!("capability:   {:?}", plan.capability);
    println!("runtime:      {}", plan.runtime_component);
    println!("wit-world:    {}", plan.wit_world);
    if let Some(ref t) = plan.tokenizer {
        println!("tokenizer:    {}", t.class);
    }

    // 3. Enumerate files with size + role.
    println!();
    println!("files:");
    let mut entries: Vec<(String, u64, String)> = Vec::new();
    for artifact in &plan.artifacts {
        let p = bundle_dir.join(&artifact.path);
        let size = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        let role = &artifact.runtime;
        entries.push((artifact.path.clone(), size, role.clone()));
    }
    // Also include composed/pipeline.wasm if present.
    let composed_path = bundle_dir.join("composed/pipeline.wasm");
    if let Ok(m) = fs::metadata(&composed_path) {
        entries.push(("composed/pipeline.wasm".to_string(), m.len(), "composed".to_string()));
    }
    let max_path_len = entries.iter().map(|(p, _, _)| p.len()).max().unwrap_or(0);
    for (path, size, role) in &entries {
        let human = format_bytes(*size);
        let present = if *size > 0 { "  " } else { "!!" };
        println!(
            "  {present} {path:<pad$}  {size_str:>10}  ({role})",
            pad = max_path_len,
            size_str = human,
        );
    }

    // 4. If composed exists, print its boundary summary.
    if fs::metadata(&composed_path).is_ok() {
        println!();
        println!("composed boundary:");
        match std::process::Command::new("wasm-tools")
            .args(["component", "wit", &composed_path.to_string_lossy()])
            .output()
        {
            Ok(out) if out.status.success() => {
                let text = String::from_utf8_lossy(&out.stdout);
                let mut printed = 0usize;
                for line in text.lines() {
                    let trimmed = line.trim_start();
                    if (trimmed.starts_with("import ") || trimmed.starts_with("export "))
                        && !trimmed.contains("wasi:")
                    {
                        println!("  {}", trimmed);
                        printed += 1;
                    }
                }
                if printed == 0 {
                    println!("  (no non-wasi imports / exports found)");
                }
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr);
                println!(
                    "  (wasm-tools component wit failed: {})",
                    err.lines().next().unwrap_or("unknown error")
                );
            }
            Err(_) => {
                println!("  (wasm-tools not on PATH — install to inspect boundary)");
            }
        }
    }

    ExitCode::SUCCESS
}

/// Format a byte count as a compact human-readable string
/// (B / KB / MB / GB).  Symmetric with the sizes `du -h` prints.
fn format_bytes(n: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    if n >= GB {
        format!("{:.1} GB", n as f64 / GB as f64)
    } else if n >= MB {
        format!("{:.1} MB", n as f64 / MB as f64)
    } else if n >= KB {
        format!("{:.1} KB", n as f64 / KB as f64)
    } else {
        format!("{n} B")
    }
}
