use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};

use wasmos_component_opt::inspect::format_report;
use wasmos_component_opt::survey::{format_markdown, survey_dir};
use wasmos_component_opt::verify::verify_ir;
use wasmos_component_opt::{
    encode, inspect_bytes, make_pass, parse, registered_passes, validate_binary, OptLevel,
    PassContext, Pipeline,
};

#[derive(Parser, Debug)]
#[command(
    name = "component-opt",
    version,
    about = "Optimizer and transformation framework for WebAssembly Component Model binaries",
    long_about = None,
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Validate a WebAssembly module or component against wasmparser.
    Validate {
        /// Path to the input binary, or `-` for stdin.
        input: PathBuf,
    },

    /// Parse a component into IR and re-emit it, then validate the output.
    ///
    /// Not yet fully functional — the reader and writer only cover a
    /// small subset of Component Model constructs. Wired into the CLI
    /// so the pipeline shape exists.
    Roundtrip {
        /// Path to the input binary, or `-` for stdin.
        input: PathBuf,

        /// Optional output path. Defaults to stdout.
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
    },

    /// Print a structural summary of a component or core module.
    ///
    /// Streams `wasmparser` payloads and tallies constructs; no IR is
    /// built. Doubles as the Phase 0 corpus inspection tool.
    Inspect {
        /// Path to the input binary, or `-` for stdin.
        input: PathBuf,

        /// Output format.
        #[arg(long, value_enum, default_value_t = InspectFormat::Text)]
        format: InspectFormat,
    },

    /// Recursively walk a directory of `.wasm` files, run inspect on
    /// each, and emit an aggregate report. Backs the Phase 0
    /// corpus deliverable in §46.
    Survey {
        /// Root directory to scan.
        dir: PathBuf,

        /// Output format.
        #[arg(long, value_enum, default_value_t = SurveyFormat::Text)]
        format: SurveyFormat,

        /// Optional output path. Defaults to stdout.
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
    },

    /// Run an optimization pipeline against a component and emit the
    /// result. `--level` picks a pre-configured pipeline (§23) or
    /// `--passes name1,name2,…` runs a bespoke sequence (§39).
    Optimize {
        /// Path to the input binary, or `-` for stdin.
        input: PathBuf,

        /// Optimization level. Ignored if `--passes` is given.
        #[arg(short = 'O', long = "level", value_enum, default_value_t = CliOptLevel::O1)]
        level: CliOptLevel,

        /// Comma-separated list of pass names. See `component-opt passes`.
        #[arg(long, value_delimiter = ',')]
        passes: Option<Vec<String>>,

        /// Keep only exports with these names, then let DCE remove the
        /// entities the dropped exports uniquely required (§19).
        /// Repeatable.
        #[arg(long = "retain-export")]
        retain_export: Vec<String>,

        /// Keep only imports with these names, then let DCE remove the
        /// entities the dropped imports uniquely kept alive (§19 / §51).
        /// Repeatable. Dual of `--retain-export`: use when downstream
        /// composition has already pinned the imports you don't list.
        #[arg(long = "retain-import")]
        retain_import: Vec<String>,

        /// Strip the `name` and `component-name` custom sections (§41).
        #[arg(long)]
        strip_names: bool,

        /// Strip the `producers` custom section (§41).
        #[arg(long)]
        strip_producers: bool,

        /// Strip `.debug*` custom sections (§41).
        #[arg(long)]
        strip_debug: bool,

        /// Strip every custom section at component scope (§41).
        #[arg(long)]
        strip_custom: bool,

        /// Also run a core-Wasm optimizer over every embedded core
        /// module (§22, §50). Requires `wasm-opt` (Binaryen) on PATH
        /// unless `--core-opt-cmd` is set.
        ///
        /// Defaults to ON at `-O 2` and above (empirically the byte
        /// savings live here — ~-15.6% aggregate on real Component
        /// Model artifacts vs ~-0.01% from plain -O2). At -O 0/-O 1
        /// the default is OFF. Opt out with `--no-core-opt` when
        /// `wasm-opt` is unavailable or you deliberately want the
        /// component-only pass surface.
        #[arg(long)]
        core_opt: bool,

        /// Force `--core-opt` OFF even at `-O 2`+. Higher precedence
        /// than `--core-opt`.
        #[arg(long)]
        no_core_opt: bool,

        /// Optimization level to pass through to the core optimizer
        /// (§22). One of 0, 1, 2, 3, 4, s, z. Default 2.
        #[arg(long)]
        core_opt_level: Option<String>,

        /// Command name for the core optimizer subprocess.
        #[arg(long, default_value = "wasm-opt")]
        core_opt_cmd: String,

        /// Explicit Binaryen pass name to run on every embedded core
        /// module. Repeatable — the order given here is preserved and
        /// hands the list to both the `wasm-opt` subprocess (as
        /// `-p <name>` per pass) and the in-process
        /// `binaryen-component` backend (which sees `passes: Some([…])`
        /// on the WIT call). When any `--core-opt-pass` is supplied,
        /// the caller's list REPLACES Binaryen's default -O pipeline.
        #[arg(long = "core-opt-pass")]
        core_opt_pass: Vec<String>,

        /// Repeat the `--core-opt-pass` list until the module's
        /// serialized byte size stabilizes or N iterations elapse.
        /// Requires at least one `--core-opt-pass NAME` — Binaryen's
        /// WIT contract requires an explicit pass list on the
        /// fixpoint path because the default -O pipeline runs an
        /// opaque internal composite whose sub-steps aren't
        /// observable. Without an explicit pass list the flag is a
        /// no-op and the standard one-shot path runs. Only the
        /// in-process `binaryen-component` backend implements true
        /// fixpoint today; the `wasm-opt` subprocess backend treats
        /// this as a hint and runs the passes once.
        #[arg(long = "core-opt-fixpoint", value_name = "N")]
        core_opt_fixpoint: Option<u32>,

        /// Print a per-pass account of what was removed (§29).
        #[arg(long)]
        explain: bool,

        /// Print before/after entity totals (§30).
        #[arg(long)]
        stats: bool,

        /// Run the IR verifier before and after every pass (§32).
        #[arg(long)]
        verify_each: bool,

        /// Print parse/pass/encode wall-clock times (§37).
        #[arg(long)]
        timings: bool,

        /// Skip the wasmparser re-validation of the emitted binary (§31).
        /// Debug/advanced option — the default is to always validate.
        #[arg(long)]
        no_validate: bool,

        /// Disable recursion into nested-component subcomponents. By
        /// default every NestedComponent's bytes flow through the same
        /// strip + pipeline; turn off for tools that intentionally
        /// hold the nested payloads opaque.
        #[arg(long)]
        no_recurse_nested: bool,

        /// Run a dedicated canonical-boundary-elision fixed-point
        /// pipeline (design §48 — elision → alias-cleanup → DCE →
        /// unused-imports → elision → alias-cleanup → DCE) BEFORE
        /// the standard `-O` pipeline. As of 2026-09-13 the CBE
        /// pass is `PassSafety::Safe` and already runs inline at
        /// `-O2` (Milestone::Cbe5), so this flag is only useful
        /// when you want to (a) accept a wider milestone (e.g.
        /// `cbe-7` / `cbe-9`) or (b) run CBE twice with a
        /// dedicated fixed-point before -O2's dedup/DCE round.
        /// The flag name is kept for backward compatibility.
        #[arg(long = "experimental-canonical-elision")]
        experimental_canonical_elision: bool,

        /// Which CBE domain milestone to accept when the CBE-
        /// dedicated pipeline flag is set (design §40). Defaults
        /// to `cbe-3`; -O2's inline CBE pass uses `cbe-5`
        /// independently of this flag.
        #[arg(long, value_enum, default_value_t = CliCbeMilestone::Cbe3)]
        canonical_elision_milestone: CliCbeMilestone,

        /// Optional output path. Defaults to stdout.
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
    },

    /// List every registered optimization pass (§39).
    Passes,

    /// Print the component's dependency graph rooted at each export (§28).
    Graph {
        /// Path to the input binary, or `-` for stdin.
        input: PathBuf,

        /// Output format.
        #[arg(long, value_enum, default_value_t = GraphFormat::Text)]
        format: GraphFormat,
    },

    /// Analyze which imports are reachable from external exports (§20).
    Capabilities {
        /// Path to the input binary, or `-` for stdin.
        input: PathBuf,

        /// Output format.
        #[arg(long, value_enum, default_value_t = CapabilitiesFormat::Text)]
        format: CapabilitiesFormat,
    },

    /// Show structural differences between two components (§25).
    Diff {
        /// Baseline binary.
        before: PathBuf,
        /// New binary.
        after: PathBuf,

        /// Output format.
        #[arg(long, value_enum, default_value_t = DiffFormat::Text)]
        format: DiffFormat,
    },

    /// Report canonical-ABI boundary patterns worth optimizing (§18, §52).
    Canonical {
        /// Path to the input binary, or `-` for stdin.
        input: PathBuf,

        /// Output format.
        #[arg(long, value_enum, default_value_t = CanonicalFormat::Text)]
        format: CanonicalFormat,
    },

    /// Analyze `lift(lower(F)) => F` candidates. See
    /// `docs/canonical-boundary-elision.md` §27. Analysis-only —
    /// no rewrite. Elision itself lands as an experimental pass in
    /// CBE-3+.
    #[command(name = "canonical-boundaries")]
    CanonicalBoundaries {
        /// Path to the input binary, or `-` for stdin.
        input: PathBuf,

        /// Output format.
        #[arg(long, value_enum, default_value_t = CanonicalFormat::Text)]
        format: CanonicalFormat,
    },

    /// Compute SHA-256 content hashes for every embedded core module (§42).
    ContentHash {
        /// Path to the input binary, or `-` for stdin.
        input: PathBuf,
    },

    /// Pretty-print the input using wasmprinter — helpful for debugging.
    Wat {
        /// Path to the input binary, or `-` for stdin.
        input: PathBuf,
    },

    /// Micro-benchmark parse + pipeline + encode against the input.
    Bench {
        /// Path to the input binary, or `-` for stdin.
        input: PathBuf,

        /// Optimization level to use for the pipeline body.
        #[arg(short = 'O', long = "level", value_enum, default_value_t = CliOptLevel::O1)]
        level: CliOptLevel,

        /// Number of iterations (default 20).
        #[arg(long, default_value_t = 20)]
        iterations: usize,
    },

    /// Print the parsed IR in a compact, pass-author-friendly notation.
    Ir {
        /// Path to the input binary, or `-` for stdin.
        input: PathBuf,
    },

    /// Report a cost score for the input under a chosen cost model (§55).
    Cost {
        /// Path to the input binary, or `-` for stdin.
        input: PathBuf,

        /// Which cost model to use.
        #[arg(long, value_enum, default_value_t = CostModelKind::Size)]
        model: CostModelKind,
    },

    /// Report component-fusion opportunities (§54). Report-only.
    Fusion {
        /// Path to the input binary, or `-` for stdin.
        input: PathBuf,
    },

    /// Have the rule-based Metabolix policy pick the best pipeline for
    /// this input under a chosen cost model, then emit the winner (§56).
    Metabolix {
        /// Path to the input binary, or `-` for stdin.
        input: PathBuf,

        /// Cost model used to select among candidate pipelines.
        #[arg(long, value_enum, default_value_t = CostModelKind::Size)]
        model: CostModelKind,

        /// Optional output path. Defaults to stdout.
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
    },
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum InspectFormat {
    Text,
    Json,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum SurveyFormat {
    Text,
    Json,
    Markdown,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum GraphFormat {
    Text,
    Dot,
    Json,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum CapabilitiesFormat {
    Text,
    Json,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum DiffFormat {
    Text,
    Json,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum CanonicalFormat {
    Text,
    Json,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum CostModelKind {
    Size,
    Startup,
    Capability,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum CliCbeMilestone {
    #[value(name = "cbe-3", alias = "3")]
    Cbe3,
    #[value(name = "cbe-4", alias = "4")]
    Cbe4,
    #[value(name = "cbe-5", alias = "5")]
    Cbe5,
    #[value(name = "cbe-7", alias = "7")]
    Cbe7,
    #[value(name = "cbe-9", alias = "9")]
    Cbe9,
}

impl From<CliCbeMilestone> for wasmos_component_opt::passes::Milestone {
    fn from(m: CliCbeMilestone) -> Self {
        use wasmos_component_opt::passes::Milestone as M;
        match m {
            CliCbeMilestone::Cbe3 => M::Cbe3,
            CliCbeMilestone::Cbe4 => M::Cbe4,
            CliCbeMilestone::Cbe5 => M::Cbe5,
            CliCbeMilestone::Cbe7 => M::Cbe7,
            CliCbeMilestone::Cbe9 => M::Cbe9,
        }
    }
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum CliOptLevel {
    #[value(name = "0")]
    O0,
    #[value(name = "1")]
    O1,
    #[value(name = "2")]
    O2,
    #[value(name = "3")]
    O3,
    #[value(name = "s")]
    Os,
    #[value(name = "z")]
    Oz,
}

impl From<CliOptLevel> for OptLevel {
    fn from(l: CliOptLevel) -> Self {
        match l {
            CliOptLevel::O0 => OptLevel::O0,
            CliOptLevel::O1 => OptLevel::O1,
            CliOptLevel::O2 => OptLevel::O2,
            CliOptLevel::O3 => OptLevel::O3,
            CliOptLevel::Os => OptLevel::Os,
            CliOptLevel::Oz => OptLevel::Oz,
        }
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Validate { input } => cmd_validate(&input),
        Command::Roundtrip { input, output } => cmd_roundtrip(&input, output.as_deref()),
        Command::Inspect { input, format } => cmd_inspect(&input, format),
        Command::Survey {
            dir,
            format,
            output,
        } => cmd_survey(&dir, format, output.as_deref()),
        Command::Optimize {
            input,
            level,
            passes,
            retain_export,
            retain_import,
            strip_names,
            strip_producers,
            strip_debug,
            strip_custom,
            core_opt,
            no_core_opt,
            core_opt_level,
            core_opt_cmd,
            core_opt_pass,
            core_opt_fixpoint,
            explain,
            stats,
            verify_each,
            timings,
            no_validate,
            no_recurse_nested,
            experimental_canonical_elision,
            canonical_elision_milestone,
            output,
        } => {
            // At -O 2 and above, wasm-opt is on by default (matches
            // where the empirical byte savings live). `--core-opt`
            // is now redundant at -O 2 but still respected for -O 0
            // and -O 1. `--no-core-opt` forces off.
            let effective_core_opt = if no_core_opt {
                false
            } else if core_opt {
                true
            } else {
                matches!(
                    level,
                    CliOptLevel::O2 | CliOptLevel::O3 | CliOptLevel::Os | CliOptLevel::Oz
                )
            };
            cmd_optimize(OptimizeArgs {
                input: input.clone(),
                level: level.into(),
                passes: passes.clone(),
                retain_export,
                retain_import,
                strip_names,
                strip_producers,
                strip_debug,
                strip_custom,
                core_opt: effective_core_opt,
                core_opt_level,
                core_opt_cmd,
                core_opt_pass,
                core_opt_fixpoint,
                explain,
                stats,
                verify_each,
                timings,
                no_validate,
                no_recurse_nested,
                experimental_canonical_elision,
                canonical_elision_milestone: canonical_elision_milestone.into(),
                output,
            })
        }
        Command::Passes => cmd_passes(),
        Command::Graph { input, format } => cmd_graph(&input, format),
        Command::Capabilities { input, format } => cmd_capabilities(&input, format),
        Command::Diff {
            before,
            after,
            format,
        } => cmd_diff(&before, &after, format),
        Command::Canonical { input, format } => cmd_canonical(&input, format),
        Command::CanonicalBoundaries { input, format } => cmd_canonical_boundaries(&input, format),
        Command::ContentHash { input } => cmd_content_hash(&input),
        Command::Wat { input } => cmd_wat(&input),
        Command::Bench {
            input,
            level,
            iterations,
        } => cmd_bench(&input, level.into(), iterations),
        Command::Ir { input } => cmd_ir(&input),
        Command::Cost { input, model } => cmd_cost(&input, model),
        Command::Fusion { input } => cmd_fusion(&input),
        Command::Metabolix {
            input,
            model,
            output,
        } => cmd_metabolix(&input, model, output.as_deref()),
    }
}

fn cmd_cost(input: &Path, model: CostModelKind) -> Result<()> {
    use wasmos_component_opt::cost::{
        render_text, CapabilityCostModel, CostModel, SizeCostModel, StartupCostModel,
    };
    let bytes = read_input(input)?;
    let ir = parse(&bytes)?;
    match model {
        CostModelKind::Size => {
            let m = SizeCostModel;
            let c = m.score(&ir);
            print!("{}", render_text(m.name(), &c, m.scalar(&c)));
        }
        CostModelKind::Startup => {
            let m = StartupCostModel;
            let c = m.score(&ir);
            print!("{}", render_text(m.name(), &c, m.scalar(&c)));
        }
        CostModelKind::Capability => {
            let m = CapabilityCostModel;
            let c = m.score(&ir);
            print!("{}", render_text(m.name(), &c, m.scalar(&c)));
        }
    }
    Ok(())
}

fn cmd_fusion(input: &Path) -> Result<()> {
    let bytes = read_input(input)?;
    let ir = parse(&bytes)?;
    let report = wasmos_component_opt::fusion::analyze(&ir);
    print!("{}", wasmos_component_opt::fusion::render_text(&report));
    Ok(())
}

fn cmd_metabolix(input: &Path, model: CostModelKind, output: Option<&Path>) -> Result<()> {
    use wasmos_component_opt::cost::{CapabilityCostModel, SizeCostModel, StartupCostModel};
    use wasmos_component_opt::metabolix::{select_best, RuleBasedMetabolix};
    let bytes = read_input(input)?;
    let ir = parse(&bytes)?;
    let outcome = match model {
        CostModelKind::Size => select_best(&RuleBasedMetabolix, &SizeCostModel, ir)?,
        CostModelKind::Startup => select_best(&RuleBasedMetabolix, &StartupCostModel, ir)?,
        CostModelKind::Capability => select_best(&RuleBasedMetabolix, &CapabilityCostModel, ir)?,
    };
    eprintln!(
        "Metabolix picked {} (scalar {:.2})",
        outcome.winner, outcome.scalar
    );
    for e in &outcome.log {
        eprintln!("  [{}] {}", e.pass, e.message);
    }
    let out = encode(&outcome.component)?;
    validate_binary(&out)?;
    write_output(output, &out)
}

fn cmd_ir(input: &Path) -> Result<()> {
    let bytes = read_input(input)?;
    let ir = parse(&bytes)?;
    print!("{}", wasmos_component_opt::ir::pretty::render(&ir));
    Ok(())
}

fn cmd_content_hash(input: &Path) -> Result<()> {
    let bytes = read_input(input)?;
    let ir = parse(&bytes)?;
    if ir.core_modules.is_empty() {
        println!("(no embedded core modules)");
        return Ok(());
    }
    use wasmos_component_opt::ir::ArenaId;
    for (id, module) in ir.core_modules.iter() {
        let hash = sha256_hex(&module.bytes);
        println!(
            "core module #{}  {}  {} B",
            id.index(),
            hash,
            module.bytes.len()
        );
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    // Use the same SHA-256 from module_dedup via a small wrapper.
    let hash = {
        // Re-implement small helper so we don't expose an internal one.
        // (module_dedup's sha256 is private; duplicating 60 LOC is
        // undesirable — instead call through wasmprinter's dependency
        // if present, or just reuse the same algorithm. Simplest:
        // call the pass's internal function via a small public shim.)
        wasmos_component_opt_sha256(bytes)
    };
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

fn wasmos_component_opt_sha256(bytes: &[u8]) -> [u8; 32] {
    // A local inline SHA-256 — same algorithm as passes::module_dedup
    // uses internally.
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut padded: Vec<u8> = Vec::with_capacity(bytes.len() + 64);
    padded.extend_from_slice(bytes);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut a = h[0];
        let mut b = h[1];
        let mut c = h[2];
        let mut d = h[3];
        let mut e = h[4];
        let mut f = h[5];
        let mut g = h[6];
        let mut hh = h[7];
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn cmd_wat(input: &Path) -> Result<()> {
    let bytes = read_input(input)?;
    let text = wasmprinter::print_bytes(&bytes).context("wasmprinter failed")?;
    print!("{text}");
    Ok(())
}

fn cmd_bench(input: &Path, level: OptLevel, iterations: usize) -> Result<()> {
    let bytes = read_input(input)?;
    let mut parse_total = std::time::Duration::ZERO;
    let mut pipe_total = std::time::Duration::ZERO;
    let mut encode_total = std::time::Duration::ZERO;
    for _ in 0..iterations {
        let t = std::time::Instant::now();
        let mut ir = parse(&bytes)?;
        parse_total += t.elapsed();
        let mut pipeline = Pipeline::new();
        for b in wasmos_component_opt::pipeline_boxes_for_level(level) {
            pipeline.add_boxed(b);
        }
        let mut ctx = PassContext::default();
        let t = std::time::Instant::now();
        pipeline.run_fixed_point(&mut ir, &mut ctx, 16)?;
        pipe_total += t.elapsed();
        let t = std::time::Instant::now();
        let _out = encode(&ir)?;
        encode_total += t.elapsed();
    }
    let n = iterations as u32;
    eprintln!("input:  {} bytes over {n} iterations", bytes.len());
    eprintln!("parse   avg: {:?}", parse_total / n);
    eprintln!("passes  avg: {:?}", pipe_total / n);
    eprintln!("encode  avg: {:?}", encode_total / n);
    eprintln!(
        "total   avg: {:?}",
        (parse_total + pipe_total + encode_total) / n
    );
    Ok(())
}

fn cmd_diff(before_path: &Path, after_path: &Path, format: DiffFormat) -> Result<()> {
    let before_bytes = read_input(before_path)?;
    let after_bytes = read_input(after_path)?;
    let before = wasmos_component_opt::inspect_bytes(&before_bytes)?;
    let after = wasmos_component_opt::inspect_bytes(&after_bytes)?;
    match format {
        DiffFormat::Text => print!(
            "{}",
            format_diff_text(&before_bytes, &after_bytes, &before, &after)
        ),
        DiffFormat::Json => {
            #[derive(serde::Serialize)]
            struct DiffJson<'a> {
                before: &'a wasmos_component_opt::UnitReport,
                after: &'a wasmos_component_opt::UnitReport,
                before_bytes: usize,
                after_bytes: usize,
                byte_delta: i64,
            }
            let json = DiffJson {
                before: &before,
                after: &after,
                before_bytes: before_bytes.len(),
                after_bytes: after_bytes.len(),
                byte_delta: after_bytes.len() as i64 - before_bytes.len() as i64,
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&json).context("failed to serialize diff")?
            );
        }
    }
    Ok(())
}

fn format_diff_text(
    before_bytes: &[u8],
    after_bytes: &[u8],
    before: &wasmos_component_opt::UnitReport,
    after: &wasmos_component_opt::UnitReport,
) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let bb = before_bytes.len() as i64;
    let ab = after_bytes.len() as i64;
    let _ = writeln!(out, "binary bytes: {bb} → {ab} ({:+})", ab - bb);
    let rows: [(&str, i64, i64); 12] = [
        (
            "component imports",
            before.sections.component_imports as i64,
            after.sections.component_imports as i64,
        ),
        (
            "component exports",
            before.sections.component_exports as i64,
            after.sections.component_exports as i64,
        ),
        (
            "component types",
            before.sections.component_types as i64,
            after.sections.component_types as i64,
        ),
        (
            "component instances",
            before.sections.component_instances as i64,
            after.sections.component_instances as i64,
        ),
        (
            "core instances",
            before.sections.component_core_instances as i64,
            after.sections.component_core_instances as i64,
        ),
        (
            "core types",
            before.sections.component_core_types as i64,
            after.sections.component_core_types as i64,
        ),
        (
            "aliases",
            before.sections.component_aliases as i64,
            after.sections.component_aliases as i64,
        ),
        (
            "canonical funcs",
            before.sections.component_canonicals as i64,
            after.sections.component_canonicals as i64,
        ),
        (
            "nested modules",
            before.sections.component_nested_modules as i64,
            after.sections.component_nested_modules as i64,
        ),
        (
            "nested components",
            before.sections.component_nested_components as i64,
            after.sections.component_nested_components as i64,
        ),
        (
            "lifts",
            before.canonicals.lifts as i64,
            after.canonicals.lifts as i64,
        ),
        (
            "lowers",
            before.canonicals.lowers as i64,
            after.canonicals.lowers as i64,
        ),
    ];
    for (label, b, a) in rows {
        if b != a {
            let _ = writeln!(out, "  {label:22} {b:>5} → {a:>5} ({:+})", a - b);
        }
    }
    if let Some(_i) = if bb == ab { Some(()) } else { None } {
        let _ = writeln!(
            out,
            "\n(no size delta; structural differences above are the only changes)"
        );
    }
    out
}

fn cmd_canonical(input: &Path, format: CanonicalFormat) -> Result<()> {
    let bytes = read_input(input)?;
    let ir = parse(&bytes)?;
    let report = wasmos_component_opt::canonical_analysis::analyze(&ir);
    match format {
        CanonicalFormat::Text => print!(
            "{}",
            wasmos_component_opt::canonical_analysis::render_text(&report)
        ),
        CanonicalFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(&report).context("failed to serialize canonical")?
        ),
    }
    Ok(())
}

fn cmd_canonical_boundaries(input: &Path, format: CanonicalFormat) -> Result<()> {
    use wasmos_component_opt::canonical::{
        find_boundary_candidates, prove_elidable, ElisionVerdict,
    };
    let bytes = read_input(input)?;
    let ir = parse(&bytes)?;
    let candidates = find_boundary_candidates(&ir);
    match format {
        CanonicalFormat::Text => {
            let mut out = String::new();
            use std::fmt::Write as _;
            if candidates.is_empty() {
                let _ = writeln!(
                    out,
                    "no lift(lower(F)) sandwich candidates in this component"
                );
            }
            let mut elidable = 0usize;
            for (i, cand) in candidates.iter().enumerate() {
                let proof = prove_elidable(cand, &ir);
                if proof.verdict.is_elidable() {
                    elidable += 1;
                }
                let _ = writeln!(out, "Boundary candidate CB{i}");
                let _ = writeln!(out);
                let _ = writeln!(out, "source:");
                let _ = writeln!(out, "  component func {:?}", cand.lower_source_func);
                let _ = writeln!(out, "lower:");
                let _ = writeln!(out, "  core func {:?}", cand.lower_owner);
                let _ = writeln!(out, "core path:");
                for node in &cand.core_path {
                    match node {
                        wasmos_component_opt::canonical::CorePathNode::Alias {
                            core_func,
                            name,
                        } => {
                            let _ = writeln!(out, "  alias {:?} ({})", core_func, name);
                        }
                        wasmos_component_opt::canonical::CorePathNode::InstanceItem {
                            core_func,
                            name,
                        } => {
                            let _ = writeln!(out, "  instance item {:?} ({})", core_func, name);
                        }
                    }
                }
                let _ = writeln!(out, "lift:");
                let _ = writeln!(out, "  core func {:?}", cand.lift_core_func);
                let _ = writeln!(out, "result:");
                let _ = writeln!(out, "  component func {:?}", cand.result_func);
                let _ = writeln!(out);
                let _ = writeln!(
                    out,
                    "type equivalence:       {}",
                    render_row(&proof.type_equivalence)
                );
                let _ = writeln!(
                    out,
                    "core path identity:     {}",
                    render_row(&proof.core_path_identity)
                );
                let _ = writeln!(
                    out,
                    "canonical options:      {}",
                    render_row(&proof.canonical_option_equivalence)
                );
                let _ = writeln!(
                    out,
                    "resource safety:        {}",
                    render_row(&proof.resource_safety)
                );
                let _ = writeln!(
                    out,
                    "post-return:            {}",
                    render_row(&proof.post_return_safety)
                );
                let _ = writeln!(
                    out,
                    "async:                  {}",
                    render_row(&proof.async_safety)
                );
                let _ = writeln!(
                    out,
                    "reentrancy:             {}",
                    render_row(&proof.reentrancy_safety)
                );
                let _ = writeln!(
                    out,
                    "start-effect:           {}",
                    render_row(&proof.start_effect_safety)
                );
                let _ = writeln!(out);
                match &proof.verdict {
                    ElisionVerdict::Elidable => {
                        let _ = writeln!(out, "VERDICT: ELIDABLE");
                    }
                    ElisionVerdict::Rejected(bs) => {
                        let _ = writeln!(out, "VERDICT: NOT ELIDABLE");
                        for b in bs {
                            let _ = writeln!(out, "  barrier: {b}");
                        }
                    }
                }
                let _ = writeln!(out);
            }
            let _ = writeln!(
                out,
                "summary: {} candidate(s), {} elidable, {} rejected",
                candidates.len(),
                elidable,
                candidates.len() - elidable
            );
            print!("{out}");
        }
        CanonicalFormat::Json => {
            let items: Vec<serde_json::Value> = candidates
                .iter()
                .enumerate()
                .map(|(i, cand)| {
                    let proof = prove_elidable(cand, &ir);
                    render_json(i, cand, &proof)
                })
                .collect();
            let doc = serde_json::json!({
                "count": candidates.len(),
                "candidates": items,
            });
            println!("{}", serde_json::to_string_pretty(&doc)?);
        }
    }
    Ok(())
}

fn render_row(r: &wasmos_component_opt::canonical::ProofResult) -> String {
    match r {
        wasmos_component_opt::canonical::ProofResult::Pass => "PASS".to_string(),
        wasmos_component_opt::canonical::ProofResult::Fail(b) => format!("FAIL ({b})"),
    }
}

fn render_json(
    idx: usize,
    cand: &wasmos_component_opt::canonical::BoundaryCandidate,
    proof: &wasmos_component_opt::canonical::BoundaryElisionProof,
) -> serde_json::Value {
    use wasmos_component_opt::canonical::{ElisionVerdict, ProofResult};
    fn pass(r: &ProofResult) -> bool {
        matches!(r, ProofResult::Pass)
    }
    let verdict = match &proof.verdict {
        ElisionVerdict::Elidable => serde_json::json!("elidable"),
        ElisionVerdict::Rejected(bs) => serde_json::json!({
            "rejected": bs.iter().map(|b| b.to_string()).collect::<Vec<_>>(),
        }),
    };
    serde_json::json!({
        "candidate": format!("CB{idx}"),
        "source": format!("{:?}", cand.lower_source_func),
        "result": format!("{:?}", cand.result_func),
        "lower": format!("{:?}", cand.lower_owner),
        "lift": format!("{:?}", cand.lift_core_func),
        "verdict": verdict,
        "proof": {
            "type_equivalence": pass(&proof.type_equivalence),
            "core_path_identity": pass(&proof.core_path_identity),
            "canonical_options": pass(&proof.canonical_option_equivalence),
            "resource_free": pass(&proof.resource_safety),
            "post_return_free": pass(&proof.post_return_safety),
            "synchronous": pass(&proof.async_safety),
            "reentrancy_safe": pass(&proof.reentrancy_safety),
            "start_effect_safe": pass(&proof.start_effect_safety),
        }
    })
}

fn cmd_graph(input: &Path, format: GraphFormat) -> Result<()> {
    let bytes = read_input(input)?;
    let ir = parse(&bytes)?;
    match format {
        GraphFormat::Text => print!("{}", wasmos_component_opt::graph::render_text(&ir)),
        GraphFormat::Dot => print!("{}", wasmos_component_opt::graph::render_dot(&ir)),
        GraphFormat::Json => {
            let json = wasmos_component_opt::graph::render_json(&ir);
            println!(
                "{}",
                serde_json::to_string_pretty(&json).context("failed to serialize graph JSON")?
            );
        }
    }
    Ok(())
}

fn cmd_capabilities(input: &Path, format: CapabilitiesFormat) -> Result<()> {
    let bytes = read_input(input)?;
    let ir = parse(&bytes)?;
    let report = wasmos_component_opt::capabilities::analyze(&ir);
    match format {
        CapabilitiesFormat::Text => {
            print!(
                "{}",
                wasmos_component_opt::capabilities::render_text(&report)
            )
        }
        CapabilitiesFormat::Json => {
            println!(
                "{}",
                serde_json::to_string_pretty(&report)
                    .context("failed to serialize capabilities")?
            );
        }
    }
    Ok(())
}

fn cmd_validate(input: &Path) -> Result<()> {
    let bytes = read_input(input)?;
    validate_binary(&bytes)?;
    eprintln!("ok: {} bytes validated", bytes.len());
    Ok(())
}

fn cmd_roundtrip(input: &Path, output: Option<&Path>) -> Result<()> {
    let bytes = read_input(input)?;
    let component = parse(&bytes)?;
    let out = encode(&component)?;
    validate_binary(&out)?;
    write_output(output, &out)?;
    Ok(())
}

fn cmd_inspect(input: &Path, format: InspectFormat) -> Result<()> {
    let bytes = read_input(input)?;
    let report = inspect_bytes(&bytes)?;
    match format {
        InspectFormat::Text => print!("{}", format_report(&report)),
        InspectFormat::Json => {
            let json = serde_json::to_string_pretty(&report)
                .context("failed to serialize inspect report")?;
            println!("{json}");
        }
    }
    Ok(())
}

fn cmd_survey(dir: &Path, format: SurveyFormat, output: Option<&Path>) -> Result<()> {
    let report = survey_dir(dir)?;
    let rendered = match format {
        SurveyFormat::Text => format_survey_text(&report),
        SurveyFormat::Json => {
            serde_json::to_string_pretty(&report).context("failed to serialize survey report")?
        }
        SurveyFormat::Markdown => format_markdown(&report),
    };
    match output {
        Some(p) => std::fs::write(p, rendered)
            .with_context(|| format!("failed to write {}", p.display()))?,
        None => print!("{rendered}"),
    }
    Ok(())
}

fn format_survey_text(report: &wasmos_component_opt::CorpusReport) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(out, "Root: {}", report.root);
    let _ = writeln!(out, "Files scanned: {}", report.files_scanned);
    let _ = writeln!(out, "Successful:    {}", report.successful);
    let _ = writeln!(out, "Failed:        {}", report.failed);
    let a = &report.aggregate;
    let _ = writeln!(out);
    let _ = writeln!(out, "Components (incl. nested): {}", a.components);
    let _ = writeln!(out, "Modules (incl. nested):    {}", a.modules);
    let _ = writeln!(out, "Max nesting depth:         {}", a.max_nesting_depth);
    let _ = writeln!(out, "Nested modules total:      {}", a.total_nested_modules);
    let _ = writeln!(
        out,
        "Nested components total:   {}",
        a.total_nested_components
    );
    let _ = writeln!(out);
    if report.failed > 0 {
        let _ = writeln!(out, "Failures:");
        for e in &report.entries {
            if let wasmos_component_opt::survey::CorpusOutcome::Error { error } = &e.outcome {
                let _ = writeln!(out, "  {}: {}", e.path, error.lines().next().unwrap_or(""));
            }
        }
    }
    out
}

#[derive(Clone)]
struct OptimizeArgs {
    input: PathBuf,
    level: OptLevel,
    passes: Option<Vec<String>>,
    retain_export: Vec<String>,
    retain_import: Vec<String>,
    strip_names: bool,
    strip_producers: bool,
    strip_debug: bool,
    strip_custom: bool,
    core_opt: bool,
    core_opt_level: Option<String>,
    core_opt_cmd: String,
    core_opt_pass: Vec<String>,
    core_opt_fixpoint: Option<u32>,
    explain: bool,
    stats: bool,
    verify_each: bool,
    timings: bool,
    no_validate: bool,
    output: Option<PathBuf>,
    no_recurse_nested: bool,
    experimental_canonical_elision: bool,
    canonical_elision_milestone: wasmos_component_opt::passes::Milestone,
}

/// Sub-optimization helper: recursively optimize a nested-component's
/// bytes using the same config as the outer run. Avoids the file-I/O
/// path — takes bytes in, returns bytes out.
fn optimize_bytes(bytes: &[u8], args: &OptimizeArgs) -> Result<Vec<u8>> {
    use std::collections::HashSet;
    use wasmos_component_opt::core_opt::{CoreOptConfig, CoreOptimizer, ExternalCoreOptimizer};
    use wasmos_component_opt::passes::{
        NarrowInstanceExports, RetainExports, RetainImports, StripCustom, StripCustomConfig,
    };

    let mut component = parse(bytes)?;

    let strip_cfg = StripCustomConfig {
        strip_names: args.strip_names,
        strip_producers: args.strip_producers,
        strip_debug: args.strip_debug,
        strip_all_custom: args.strip_custom,
    };
    let has_strip =
        args.strip_names || args.strip_producers || args.strip_debug || args.strip_custom;

    let mut pipeline: Pipeline = if let Some(names) = &args.passes {
        let mut p = Pipeline::new();
        for name in names {
            let pass = make_pass(name).with_context(|| format!("unknown pass name {name:?}"))?;
            p.add_boxed(pass);
        }
        p
    } else {
        let mut p = Pipeline::new();
        if !args.retain_export.is_empty() {
            let keep: HashSet<String> = args.retain_export.iter().cloned().collect();
            p.add(RetainExports { keep });
            let narrow = NarrowInstanceExports::from_retain_list(args.retain_export.iter());
            if !narrow.keep.is_empty() {
                p.add(narrow);
            }
        }
        if !args.retain_import.is_empty() {
            let keep: HashSet<String> = args.retain_import.iter().cloned().collect();
            p.add(RetainImports { keep });
        }
        if has_strip {
            p.add(StripCustom(strip_cfg));
        }
        for boxed in wasmos_component_opt::pipeline_boxes_for_level(args.level) {
            p.add_boxed(boxed);
        }
        p
    };
    let mut ctx = PassContext::new().with_explain(args.explain);
    // §30 + §48: when the experimental-canonical-elision flag is
    // set, run the CBE fixed-point BEFORE the standard pipeline
    // so downstream DCE / dedup passes see the trimmed graph.
    if args.experimental_canonical_elision {
        let mut cbe =
            wasmos_component_opt::pipeline_for_canonical_elision(args.canonical_elision_milestone);
        cbe.run_fixed_point(&mut component, &mut ctx, 8)?;
    }
    pipeline.run_fixed_point(&mut component, &mut ctx, 16)?;

    if !args.no_recurse_nested {
        for (_id, nested) in component.nested_components.iter_mut() {
            match optimize_bytes(&nested.bytes, args) {
                Ok(opt) => {
                    nested.bytes = opt;
                }
                Err(_) => {}
            }
        }
    }

    if args.core_opt {
        let cfg = CoreOptConfig {
            level: parse_core_opt_level(args.core_opt_level.as_deref())?,
            extra_args: Vec::new(),
            passes: args.core_opt_pass.clone(),
            fixpoint_iterations: args.core_opt_fixpoint,
        };
        let optimizer = ExternalCoreOptimizer {
            program: args.core_opt_cmd.clone(),
            ..ExternalCoreOptimizer::wasm_opt()
        };
        wasmos_component_opt::core_opt::optimize_all_modules(
            &mut component,
            &optimizer as &dyn CoreOptimizer,
            &cfg,
        )?;
    }

    let out = encode(&component)?;
    Ok(out)
}

fn cmd_optimize(args: OptimizeArgs) -> Result<()> {
    use std::collections::HashSet;
    use std::fmt::Write as _;
    use wasmos_component_opt::core_opt::{CoreOptConfig, CoreOptimizer, ExternalCoreOptimizer};
    use wasmos_component_opt::passes::{
        NarrowInstanceExports, RetainExports, RetainImports, StripCustom, StripCustomConfig,
    };

    let bytes = read_input(&args.input)?;
    let before_len = bytes.len();

    let t_parse_start = std::time::Instant::now();
    let mut component = parse(&bytes)?;
    let parse_time = t_parse_start.elapsed();
    let before = snapshot_counts(&component);

    if args.verify_each {
        verify_ir(&component).context("IR verification failed before running any pass")?;
    }

    let strip_cfg = StripCustomConfig {
        strip_names: args.strip_names,
        strip_producers: args.strip_producers,
        strip_debug: args.strip_debug,
        strip_all_custom: args.strip_custom,
    };
    let has_strip =
        args.strip_names || args.strip_producers || args.strip_debug || args.strip_custom;

    let mut pipeline: Pipeline = if let Some(names) = &args.passes {
        let mut p = Pipeline::new();
        for name in names {
            let pass = make_pass(name).with_context(|| format!("unknown pass name {name:?}"))?;
            p.add_boxed(pass);
        }
        p
    } else {
        let mut p = Pipeline::new();
        if !args.retain_export.is_empty() {
            let keep: HashSet<String> = args.retain_export.iter().cloned().collect();
            p.add(RetainExports { keep });
            let narrow = NarrowInstanceExports::from_retain_list(args.retain_export.iter());
            if !narrow.keep.is_empty() {
                p.add(narrow);
            }
        }
        if !args.retain_import.is_empty() {
            let keep: HashSet<String> = args.retain_import.iter().cloned().collect();
            p.add(RetainImports { keep });
        }
        if has_strip {
            p.add(StripCustom(strip_cfg));
        }
        for boxed in wasmos_component_opt::pipeline_boxes_for_level(args.level) {
            p.add_boxed(boxed);
        }
        p
    };

    let mut ctx = PassContext::new().with_explain(args.explain);

    let t_pipe_start = std::time::Instant::now();
    let iterations = pipeline.run_fixed_point(&mut component, &mut ctx, 16)?;
    let pipe_time = t_pipe_start.elapsed();

    // Core-optimize embedded modules after all component-level passes
    // run (per §22 the pipeline: extract → wasm-opt → validate → replace).
    let core_opt_time = if args.core_opt {
        let t = std::time::Instant::now();
        let cfg = CoreOptConfig {
            level: parse_core_opt_level(args.core_opt_level.as_deref())?,
            extra_args: Vec::new(),
            passes: args.core_opt_pass.clone(),
            fixpoint_iterations: args.core_opt_fixpoint,
        };
        let optimizer = ExternalCoreOptimizer {
            program: args.core_opt_cmd.clone(),
            ..ExternalCoreOptimizer::wasm_opt()
        };
        let s = wasmos_component_opt::core_opt::optimize_all_modules(
            &mut component,
            &optimizer as &dyn CoreOptimizer,
            &cfg,
        )?;
        if args.explain {
            eprintln!(
                "[core-opt] {} module(s): {} → {} bytes",
                s.modules_touched, s.bytes_before, s.bytes_after
            );
        }
        Some(t.elapsed())
    } else {
        None
    };

    // Recurse into nested-component subcomponents and run the same
    // strip + pipeline over each. Where the real per-artifact size
    // wins live for WIT-generated composed components — the outer
    // shell is thin plumbing; the bulk is inside. Failures on any
    // one nested component fall back to keeping its original bytes.
    if !args.no_recurse_nested {
        for (_id, nested) in component.nested_components.iter_mut() {
            let before = nested.bytes.len();
            let mut sub_args = args.clone();
            sub_args.no_recurse_nested = false;
            sub_args.stats = false;
            sub_args.timings = false;
            sub_args.no_validate = true; // outer validates the whole
            match optimize_bytes(&nested.bytes, &sub_args) {
                Ok(optimized) => {
                    if args.explain && optimized.len() != before {
                        eprintln!(
                            "[nested] {} → {} bytes ({:+})",
                            before,
                            optimized.len(),
                            optimized.len() as i64 - before as i64
                        );
                    }
                    nested.bytes = optimized;
                }
                Err(e) => {
                    if args.explain {
                        eprintln!("[nested] skipped: {e}");
                    }
                }
            }
        }
    }

    if args.verify_each {
        verify_ir(&component).context("IR verification failed after running the pipeline")?;
    }

    let t_encode = std::time::Instant::now();
    let out = encode(&component)?;
    let encode_time = t_encode.elapsed();
    if !args.no_validate {
        validate_binary(&out)?;
    }

    if args.explain {
        for entry in &ctx.log {
            eprintln!("[{}] {}", entry.pass, entry.message);
        }
        eprintln!("(pipeline ran {iterations} iteration(s) to reach fixed point)");
    }
    if args.stats {
        let after = snapshot_counts(&component);
        let mut msg = String::new();
        let _ = writeln!(msg, "Before");
        write_counts(&mut msg, before_len, &before);
        let _ = writeln!(msg, "After");
        write_counts(&mut msg, out.len(), &after);
        eprint!("{msg}");
    }
    if args.timings {
        let mut msg = String::new();
        let _ = writeln!(msg, "Timings");
        let _ = writeln!(msg, "  parse:    {:?}", parse_time);
        let _ = writeln!(msg, "  passes:   {:?}", pipe_time);
        if let Some(t) = core_opt_time {
            let _ = writeln!(msg, "  core-opt: {:?}", t);
        }
        let _ = writeln!(msg, "  encode:   {:?}", encode_time);
        eprint!("{msg}");
    }

    write_output(args.output.as_deref(), &out)
}

fn parse_core_opt_level(s: Option<&str>) -> Result<wasmos_component_opt::core_opt::CoreOptLevel> {
    use wasmos_component_opt::core_opt::CoreOptLevel as L;
    Ok(match s.unwrap_or("2") {
        "0" => L::O0,
        "1" => L::O1,
        "2" => L::O2,
        "3" => L::O3,
        "4" => L::O4,
        "s" | "S" => L::Os,
        "z" | "Z" => L::Oz,
        other => anyhow::bail!("unknown --core-opt-level {other:?} (expected 0-4, s, z)"),
    })
}

// CLI callers use `wasmos_component_opt::pipeline_boxes_for_level`
// directly — see the three call sites in this file. The library-
// side function is the single source of truth for the -O2 pass
// list; adding a local shim would just be a place to drift.

fn cmd_passes() -> Result<()> {
    for info in registered_passes() {
        println!(
            "{:<20} {:<14} {}",
            info.name,
            info.safety.to_string(),
            info.description
        );
    }
    Ok(())
}

fn snapshot_counts(c: &wasmos_component_opt::Component) -> [usize; 8] {
    [
        c.component_types.len(),
        c.core_types.len(),
        c.imports.len(),
        c.exports.len(),
        c.component_funcs.len(),
        c.core_funcs.len(),
        c.core_modules.len(),
        c.core_instances.len(),
    ]
}

fn write_counts(out: &mut String, bytes: usize, counts: &[usize; 8]) {
    use std::fmt::Write as _;
    let _ = writeln!(out, "  binary bytes:      {bytes}");
    let labels = [
        "component types",
        "core types",
        "imports",
        "exports",
        "component funcs",
        "core funcs",
        "core modules",
        "core instances",
    ];
    for (label, n) in labels.iter().zip(counts.iter()) {
        let _ = writeln!(out, "  {label:16}   {n}");
    }
}

fn read_input(path: &Path) -> Result<Vec<u8>> {
    if path == Path::new("-") {
        let mut buf = Vec::new();
        std::io::stdin()
            .read_to_end(&mut buf)
            .context("failed to read stdin")?;
        Ok(buf)
    } else {
        std::fs::read(path).with_context(|| format!("failed to read {}", path.display()))
    }
}

fn write_output(path: Option<&Path>, bytes: &[u8]) -> Result<()> {
    match path {
        Some(p) => {
            std::fs::write(p, bytes).with_context(|| format!("failed to write {}", p.display()))
        }
        None => std::io::stdout()
            .write_all(bytes)
            .context("failed to write stdout"),
    }
}
