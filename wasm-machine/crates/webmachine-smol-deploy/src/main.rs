//! `webmachine-smol-deploy` — the host-side CLI that POSTs a
//! [`SmolDeploySpec`] to webmachine-controld's `/v1/machines/smol`
//! endpoint, closing the smol-target follow-up plan's expanded C.3
//! "bin-to-controld" wire.
//!
//! The v86 bin targets `wasm32-wasip2` and does not carry a general
//! HTTP client — this is the architecturally honest home for the
//! wire. Operators (or an outer orchestrator) invoke it with either
//! flags or a stdin-piped `SmolDeploySpec` JSON.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use smol_realizer::{SmolArch, SmolDeploySpec, SmolMachineHandle, SmolResources};

#[derive(Parser, Debug)]
#[command(
    name = "webmachine-smol-deploy",
    about = "POST a SmolDeploySpec to webmachine-controld /v1/machines/smol."
)]
struct Cli {
    /// Base URL of the webmachine-controld to POST to. Falls back to
    /// $WASMOS_CONTROLD_URL. Required unless `--dry-run` is passed.
    #[arg(long, env = "WASMOS_CONTROLD_URL")]
    controld_url: Option<String>,

    /// Registry reference (`namespace/name:tag` or `...@sha256:...`).
    #[arg(long, conflicts_with = "stdin")]
    reference: Option<String>,

    #[arg(long)]
    cpus: Option<u32>,

    #[arg(long)]
    memory_mb: Option<u32>,

    #[arg(long)]
    disk_gb: Option<u64>,

    /// Local `.smolmachine` file to push before create. Optional.
    #[arg(long)]
    pack_path: Option<PathBuf>,

    /// Optional display name for the machine.
    #[arg(long)]
    name: Option<String>,

    /// Optional arch (`amd64` | `arm64`).
    #[arg(long)]
    arch: Option<String>,

    /// Env vars to inject into the guest, repeatable: `--env KEY=VALUE`.
    #[arg(long = "env", value_parser = parse_kv)]
    env: Vec<(String, String)>,

    /// Read the full `SmolDeploySpec` from stdin as JSON instead of
    /// building it from flags.
    #[arg(long)]
    stdin: bool,

    /// Don't POST; print the serialized `SmolDeploySpec` to stdout.
    #[arg(long)]
    dry_run: bool,
}

fn parse_kv(s: &str) -> Result<(String, String), String> {
    s.split_once('=')
        .map(|(k, v)| (k.into(), v.into()))
        .ok_or_else(|| format!("expected KEY=VALUE, got {s:?}"))
}

fn build_spec_from_cli(cli: &Cli) -> anyhow::Result<SmolDeploySpec> {
    let reference = cli
        .reference
        .clone()
        .ok_or_else(|| anyhow::anyhow!("--reference is required unless --stdin is set"))?;
    let arch = cli
        .arch
        .as_deref()
        .map(|a| match a {
            "amd64" => Ok(SmolArch::Amd64),
            "arm64" => Ok(SmolArch::Arm64),
            other => Err(anyhow::anyhow!(
                "unknown arch {other:?}; expected amd64|arm64"
            )),
        })
        .transpose()?;
    let mut env = BTreeMap::new();
    for (k, v) in &cli.env {
        env.insert(k.clone(), v.clone());
    }
    Ok(SmolDeploySpec {
        pack_path: cli.pack_path.clone(),
        registry_ref: reference,
        registry_base: None,
        api_base: None,
        resources: SmolResources {
            cpus: cli.cpus,
            memory_mb: cli.memory_mb,
            disk_gb: cli.disk_gb,
        },
        env,
        arch,
        name: cli.name.clone(),
    })
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("webmachine-smol-deploy: {e}");
            ExitCode::from(1)
        }
    }
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    let spec: SmolDeploySpec = if cli.stdin {
        let bytes = tokio::task::spawn_blocking(|| {
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut std::io::stdin(), &mut buf)?;
            Ok::<Vec<u8>, std::io::Error>(buf)
        })
        .await
        .map_err(|e| anyhow::anyhow!("join stdin reader: {e}"))??;
        serde_json::from_slice(&bytes)?
    } else {
        build_spec_from_cli(&cli)?
    };

    if cli.dry_run {
        println!("{}", serde_json::to_string_pretty(&spec)?);
        return Ok(());
    }

    let controld_url = cli.controld_url.ok_or_else(|| {
        anyhow::anyhow!("--controld-url is required (or set $WASMOS_CONTROLD_URL)")
    })?;
    let endpoint = format!("{}/v1/machines/smol", controld_url.trim_end_matches('/'));

    let client = reqwest::Client::new();
    let resp = client
        .post(&endpoint)
        .json(&spec)
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("POST {endpoint}: {e}"))?;

    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow::anyhow!("controld returned {status}: {body}"));
    }

    if let Ok(handle) = serde_json::from_str::<SmolMachineHandle>(&body) {
        println!("{}", serde_json::to_string_pretty(&handle)?);
    } else {
        print!("{body}");
    }
    Ok(())
}
