//! decision-composed-host — CLI runner for the composed
//! decision-guest-llama artifact.
//!
//! Four subcommands mirror the four semantic ops the WIT
//! interface exposes:
//!
//!   * `choose`   — argmax over an unordered candidate set.
//!   * `score`    — expected value over an ordered rung set.
//!   * `judge`    — P(true) over a proposition.
//!   * `decide`   — batch (one shared state, N specs).
//!
//! All four print one distribution entry per line
//! (`<probability>  <id>`) plus the op-specific summary
//! (winner / expected / p_true) and wall-clock on stderr.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

use decision_composed_host::{
    run_choose, run_decide, run_judge, run_score, ChoiceRequest, DecideOp, DecideOutcome,
    DecideRequest, DecideSpec, JudgeRequest, Rung, ScoreRequest, State,
};

#[derive(Parser, Debug)]
#[command(
    name = "decision-composed-host",
    about = "Wasmos-runtime-driven embedder for the composed decision-guest-llama artifact"
)]
struct Cli {
    /// Path to the composed decision wasm.  Must appear
    /// before the subcommand.
    #[arg(long, default_value = "dist/decision-llama.wasm")]
    component: PathBuf,

    /// Parent directory the guest reads its GGUF from.  The
    /// guest expects `${MODEL_PATH}/llm/model.gguf` (default
    /// `MODEL_PATH=/models`); preopened at `/models` inside
    /// the wasi ctx.  Required.  Must appear before the
    /// subcommand.
    #[arg(long)]
    model_dir: PathBuf,

    /// Evidence text handed to the model as state.  Shared
    /// by every subcommand.  Must appear before the subcommand.
    #[arg(long, default_value = "")]
    state: String,

    #[command(subcommand)]
    op: Op,
}

#[derive(Subcommand, Debug)]
enum Op {
    /// Argmax over an unordered candidate set.
    Choose {
        /// Instructions the model reads at the top of the prompt.
        #[arg(long)]
        instructions: String,
        /// Candidate ids, comma-separated.
        #[arg(long, value_delimiter = ',')]
        candidates: Vec<String>,
    },
    /// Expected value over ordered rungs.  Rungs are
    /// specified as `id:description` pairs, comma-separated
    /// (e.g. `low:barely,mid:average,high:definitely`).  Rung
    /// index in the list is the score value.
    Score {
        #[arg(long)]
        instructions: String,
        #[arg(long, value_delimiter = ',')]
        rungs: Vec<String>,
    },
    /// P(true) over a proposition.
    Judge {
        #[arg(long)]
        proposition: String,
    },
    /// Batch — one shared state, N specs.  Specs are given as
    /// `key=op:payload` shorthand where op ∈
    /// `{choose, score, judge, evaluate}`:
    ///
    ///   * choose payload: `instructions;;candidates=a,b,c`
    ///   * score payload:  `instructions;;rungs=id:desc,id:desc,...`
    ///   * judge payload:  `proposition`
    ///   * evaluate payload: same as choose.
    ///
    /// The CLI shape is deliberately compact; richer callers
    /// use the library API directly.
    Decide {
        /// One `--spec key=op:payload` per batch entry.
        #[arg(long = "spec", num_args = 1.., value_delimiter = '|')]
        specs: Vec<String>,
    },
}

fn parse_rungs(input: &[String]) -> Result<Vec<Rung>> {
    input
        .iter()
        .map(|entry| {
            let (id, description) = entry
                .split_once(':')
                .with_context(|| format!("rung {entry:?} must be `id:description`"))?;
            Ok(Rung {
                id: id.trim().to_string(),
                description: description.trim().to_string(),
            })
        })
        .collect()
}

fn parse_candidates(input: &[String]) -> Vec<(String, Option<String>)> {
    input.iter().map(|id| (id.trim().to_string(), None)).collect()
}

fn parse_spec(entry: &str) -> Result<DecideSpec> {
    let (key, rest) = entry
        .split_once('=')
        .with_context(|| format!("spec {entry:?} must start with `key=`"))?;
    let (op_name, payload) = rest
        .split_once(':')
        .with_context(|| format!("spec {entry:?} missing `:payload`"))?;
    let key = key.trim().to_string();
    let op = match op_name.trim() {
        "choose" | "evaluate" => {
            let (instructions, cand_str) = payload
                .split_once(";;candidates=")
                .with_context(|| format!("choose/evaluate spec {entry:?} needs `;;candidates=a,b,c`"))?;
            let candidates = cand_str
                .split(',')
                .map(|id| (id.trim().to_string(), None))
                .collect();
            if op_name.trim() == "choose" {
                DecideOp::Choose {
                    instructions: instructions.to_string(),
                    candidates,
                }
            } else {
                DecideOp::Evaluate {
                    instructions: instructions.to_string(),
                    candidates,
                }
            }
        }
        "score" => {
            let (instructions, rung_str) = payload
                .split_once(";;rungs=")
                .with_context(|| format!("score spec {entry:?} needs `;;rungs=...`"))?;
            let rung_entries: Vec<String> =
                rung_str.split(',').map(|s| s.to_string()).collect();
            let rungs = parse_rungs(&rung_entries)?;
            DecideOp::Score {
                instructions: instructions.to_string(),
                rungs,
            }
        }
        "judge" => DecideOp::Judge {
            proposition: payload.to_string(),
        },
        other => anyhow::bail!("unknown decide op {other:?}"),
    };
    Ok(DecideSpec { key, op })
}

fn print_distribution(dist: &[decision_composed_host::DistributionEntry]) {
    for e in dist {
        println!("{:.6}  {}", e.probability, e.id);
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    let state = State::Text(cli.state.clone());

    eprintln!("mode:        composed (wasmos-linked, llama-runtime)");
    eprintln!("component:   {}", cli.component.display());
    eprintln!("model-dir:   {}", cli.model_dir.display());

    match cli.op {
        Op::Choose { instructions, candidates } => {
            if candidates.is_empty() {
                anyhow::bail!("--candidates is required");
            }
            let req = ChoiceRequest {
                component_wasm: cli.component.clone(),
                model_dir: cli.model_dir.clone(),
                state,
                instructions,
                candidates: parse_candidates(&candidates),
            };
            let out = run_choose(&req).context("run_choose")?;
            eprintln!(
                "inference:   {:.3}s  op=choose  winner={:?}  confidence={:?}",
                out.inference_seconds, out.winner, out.confidence,
            );
            print_distribution(&out.distribution);
        }
        Op::Score { instructions, rungs } => {
            if rungs.is_empty() {
                anyhow::bail!("--rungs is required (each entry `id:description`)");
            }
            let req = ScoreRequest {
                component_wasm: cli.component.clone(),
                model_dir: cli.model_dir.clone(),
                state,
                instructions,
                rungs: parse_rungs(&rungs)?,
            };
            let out = run_score(&req).context("run_score")?;
            eprintln!(
                "inference:   {:.3}s  op=score  expected={:.4}  confidence={:?}",
                out.inference_seconds, out.expected_value, out.confidence,
            );
            print_distribution(&out.distribution);
        }
        Op::Judge { proposition } => {
            let req = JudgeRequest {
                component_wasm: cli.component.clone(),
                model_dir: cli.model_dir.clone(),
                state,
                proposition,
            };
            let out = run_judge(&req).context("run_judge")?;
            eprintln!(
                "inference:   {:.3}s  op=judge  p_true={:.6}  confidence={:?}",
                out.inference_seconds, out.p_true, out.confidence,
            );
            print_distribution(&out.distribution);
        }
        Op::Decide { specs } => {
            if specs.is_empty() {
                anyhow::bail!("--spec is required; pass one per entry");
            }
            let parsed: Vec<DecideSpec> = specs
                .iter()
                .map(|s| parse_spec(s))
                .collect::<Result<Vec<_>>>()?;
            let req = DecideRequest {
                component_wasm: cli.component.clone(),
                model_dir: cli.model_dir.clone(),
                state,
                specs: parsed,
            };
            let out = run_decide(&req).context("run_decide")?;
            eprintln!(
                "inference:   {:.3}s  op=decide  entries={}",
                out.inference_seconds,
                out.entries.len(),
            );
            for (key, outcome) in &out.entries {
                match outcome {
                    DecideOutcome::Choose(c) => {
                        println!("--- {key} (choose) winner={} ---", c.winner);
                        print_distribution(&c.distribution);
                    }
                    DecideOutcome::Score(s) => {
                        println!("--- {key} (score) expected={:.4} ---", s.expected_value);
                        print_distribution(&s.distribution);
                    }
                    DecideOutcome::Judge(j) => {
                        println!("--- {key} (judge) p_true={:.6} ---", j.p_true);
                        print_distribution(&j.distribution);
                    }
                    DecideOutcome::Evaluate { distribution } => {
                        println!("--- {key} (evaluate) ---");
                        print_distribution(distribution);
                    }
                }
            }
        }
    }

    Ok(())
}
