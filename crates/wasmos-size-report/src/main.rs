//! `wasmos-size` — report the on-disk footprint of the WasmOS
//! delivery artifacts.
//!
//! ```text
//! wasmos-size [--dir DIR] [--json] [PATH ...]
//! ```
//!
//! With no arguments: scans `dist/` in the current working directory.
//! With `--dir DIR`: scans that directory instead. Positional paths
//! are added to the scan set (files or directories).
//!
//! For each file:
//! - on-disk size in bytes
//! - brotli-compressed size (max quality) — what a properly-configured
//!   CDN actually ships over the wire
//! - for `.wasm`: per-section breakdown (types / imports / functions /
//!   tables / memories / globals / exports / start / element / data /
//!   code / custom).
//!
//! Human-readable table by default; `--json` emits machine-readable
//! JSON. Exit code 0 on any successful scan; 1 on bad arguments; 2 on
//! I/O failure walking the tree.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use brotli::enc::BrotliEncoderParams;
use serde::Serialize;
use wasmparser::{Parser, Payload};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print_usage();
        return ExitCode::SUCCESS;
    }
    match parse_args(&args) {
        Ok(cli) => match run(&cli) {
            Ok(()) => ExitCode::SUCCESS,
            Err(msg) => {
                eprintln!("wasmos-size: {msg}");
                ExitCode::from(2)
            }
        },
        Err(msg) => {
            eprintln!("wasmos-size: {msg}");
            print_usage();
            ExitCode::from(1)
        }
    }
}

fn print_usage() {
    eprintln!(
        "\
wasmos-size — report on-disk footprint of WasmOS delivery artifacts

USAGE:
    wasmos-size [--dir DIR] [--json] [--brotli-quality N] [PATH ...]

DEFAULT:
    Scans `dist/` in the current working directory when no --dir or
    positional PATH is given.

FLAGS:
    --dir DIR              scan this directory (default: dist/)
    --json                 emit machine-readable JSON to stdout
    --brotli-quality N     0-11; default 5 (10-20× faster than 11 at
                           ~3% size penalty). Use 11 for CDN-accurate
                           numbers on release artifacts.
    PATH                   additional file/dir to include in the scan

Exit codes: 0 ok, 1 bad args, 2 I/O failure.\
        "
    );
}

struct Cli {
    dir: Option<PathBuf>,
    extra: Vec<PathBuf>,
    json: bool,
    brotli_quality: i32,
}

fn parse_args(args: &[String]) -> Result<Cli, String> {
    let mut dir: Option<PathBuf> = None;
    let mut extra: Vec<PathBuf> = Vec::new();
    let mut json = false;
    let mut brotli_quality: i32 = 5;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--dir" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value for --dir".to_string())?;
                dir = Some(PathBuf::from(v));
                i += 2;
            }
            "--json" => {
                json = true;
                i += 1;
            }
            "--brotli-quality" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value for --brotli-quality".to_string())?;
                brotli_quality = v.parse::<i32>().map_err(|_| {
                    format!("--brotli-quality expects an integer 0-11, got `{v}`")
                })?;
                if !(0..=11).contains(&brotli_quality) {
                    return Err(format!(
                        "--brotli-quality out of range: expected 0-11, got {brotli_quality}"
                    ));
                }
                i += 2;
            }
            positional if !positional.starts_with('-') => {
                extra.push(PathBuf::from(positional));
                i += 1;
            }
            other => return Err(format!("unknown flag `{other}`")),
        }
    }
    Ok(Cli {
        dir,
        extra,
        json,
        brotli_quality,
    })
}

#[derive(Debug, Serialize)]
struct ArtifactReport {
    path: String,
    bytes: u64,
    brotli_bytes: u64,
    kind: ArtifactKind,
    /// Per-section sums for wasm files (bytes contributed by each
    /// section, keyed by section name). Absent for non-wasm.
    #[serde(skip_serializing_if = "Option::is_none")]
    wasm_sections: Option<BTreeMap<String, u64>>,
}

#[derive(Debug, Serialize, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
enum ArtifactKind {
    Wasm,
    JavaScript,
    Json,
    Sourcemap,
    Brotli,
    Other,
}

impl ArtifactKind {
    // Extension check via suffix on the lowercased filename rather
    // than `Path::extension()`: multi-dot extensions like `.js.br` and
    // `.js.map` need the whole tail, not just the last dot-separated
    // piece. Clippy's suffix-comparison lint wants Path::extension,
    // which does not model this correctly here.
    #[allow(clippy::case_sensitive_file_extension_comparisons)]
    fn from_extension(path: &Path) -> Self {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if name.ends_with(".br") {
            Self::Brotli
        } else if name.ends_with(".js.map") || name.ends_with(".map") {
            Self::Sourcemap
        } else if name.ends_with(".wasm") {
            Self::Wasm
        } else if name.ends_with(".js") {
            Self::JavaScript
        } else if name.ends_with(".json") {
            Self::Json
        } else {
            Self::Other
        }
    }
}

#[derive(Debug, Serialize)]
struct Report {
    artifacts: Vec<ArtifactReport>,
    totals: Totals,
}

#[derive(Debug, Serialize, Default)]
struct Totals {
    files: usize,
    bytes: u64,
    brotli_bytes: u64,
    by_kind: BTreeMap<String, KindTotal>,
}

#[derive(Debug, Serialize, Default)]
struct KindTotal {
    files: usize,
    bytes: u64,
    brotli_bytes: u64,
}

fn run(cli: &Cli) -> Result<(), String> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(d) = &cli.dir {
        roots.push(d.clone());
    } else if cli.extra.is_empty() {
        roots.push(PathBuf::from("dist"));
    }
    roots.extend(cli.extra.iter().cloned());

    let mut files: Vec<PathBuf> = Vec::new();
    for root in &roots {
        let meta = fs::metadata(root)
            .map_err(|e| format!("stat {}: {e}", root.display()))?;
        if meta.is_dir() {
            collect_files(root, &mut files)?;
        } else {
            files.push(root.clone());
        }
    }
    files.sort();

    let mut artifacts: Vec<ArtifactReport> = Vec::with_capacity(files.len());
    let mut totals = Totals::default();

    for path in files {
        let bytes = fs::read(&path)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        let kind = ArtifactKind::from_extension(&path);
        // Brotli sizing rules, in order:
        //   1. If the file is itself a .br, its on-disk size IS the
        //      brotli size.
        //   2. If a sibling `.br` file exists (build step already
        //      compressed it), read that size — avoids re-compressing
        //      multi-MB artifacts at every invocation.
        //   3. Otherwise compress in-process at the caller's chosen
        //      quality (default 5; --brotli-quality 11 for release
        //      artifact reports).
        let brotli_bytes = if matches!(kind, ArtifactKind::Brotli) {
            bytes.len() as u64
        } else if let Some(sibling_size) = sibling_brotli_size(&path) {
            sibling_size
        } else {
            brotli_compress(&bytes, cli.brotli_quality)
                .map_err(|e| format!("brotli {}: {e}", path.display()))? as u64
        };
        let wasm_sections = if matches!(kind, ArtifactKind::Wasm) {
            Some(parse_wasm_sections(&bytes)
                .map_err(|e| format!("parse wasm {}: {e}", path.display()))?)
        } else {
            None
        };

        let report = ArtifactReport {
            path: path.to_string_lossy().to_string(),
            bytes: bytes.len() as u64,
            brotli_bytes,
            kind,
            wasm_sections,
        };

        totals.files += 1;
        totals.bytes += report.bytes;
        totals.brotli_bytes += report.brotli_bytes;
        let key = format!("{:?}", report.kind).to_lowercase();
        let kt = totals.by_kind.entry(key).or_default();
        kt.files += 1;
        kt.bytes += report.bytes;
        kt.brotli_bytes += report.brotli_bytes;

        artifacts.push(report);
    }

    let report = Report { artifacts, totals };

    if cli.json {
        let s = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("json: {e}"))?;
        println!("{s}");
    } else {
        print_human(&report);
    }
    Ok(())
}

fn collect_files(root: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let read = fs::read_dir(root)
        .map_err(|e| format!("read_dir {}: {e}", root.display()))?;
    for entry in read {
        let entry = entry.map_err(|e| format!("dir entry: {e}"))?;
        let path = entry.path();
        let meta = entry
            .metadata()
            .map_err(|e| format!("stat {}: {e}", path.display()))?;
        if meta.is_dir() {
            collect_files(&path, out)?;
        } else if meta.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

fn brotli_compress(bytes: &[u8], quality: i32) -> Result<usize, std::io::Error> {
    let mut input = bytes;
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len() / 3);
    let params = BrotliEncoderParams {
        quality,
        ..Default::default()
    };
    brotli::BrotliCompress(&mut input, &mut out, &params)?;
    Ok(out.len())
}

/// If a `<path>.br` sibling exists, return its byte size (what the
/// build step pre-compressed for a CDN). Avoids expensive re-compression
/// of large artifacts on every `wasmos-size` invocation.
fn sibling_brotli_size(path: &Path) -> Option<u64> {
    let mut br = path.as_os_str().to_owned();
    br.push(".br");
    fs::metadata(PathBuf::from(br)).ok().map(|m| m.len())
}

fn parse_wasm_sections(bytes: &[u8]) -> Result<BTreeMap<String, u64>, String> {
    let mut sizes: BTreeMap<String, u64> = BTreeMap::new();
    let parser = Parser::new(0);

    for payload in parser.parse_all(bytes) {
        let payload = payload.map_err(|e| e.to_string())?;
        // Every arm returns `(name, size)` with only the literal
        // differing — clippy wants them collapsed but the point of
        // spelling each arm out is that the section-name literal is
        // load-bearing and the compiler catches typos + name drift
        // against the wasmparser API. Suppressing for clarity.
        #[allow(clippy::match_same_arms)]
        let (name, size) = match payload {
            Payload::Version { .. } => ("header", 8),
            Payload::TypeSection(reader) => ("types", reader.range().len()),
            Payload::ImportSection(reader) => ("imports", reader.range().len()),
            Payload::FunctionSection(reader) => ("functions", reader.range().len()),
            Payload::TableSection(reader) => ("tables", reader.range().len()),
            Payload::MemorySection(reader) => ("memories", reader.range().len()),
            Payload::TagSection(reader) => ("tags", reader.range().len()),
            Payload::GlobalSection(reader) => ("globals", reader.range().len()),
            Payload::ExportSection(reader) => ("exports", reader.range().len()),
            Payload::StartSection { range, .. } => ("start", range.len()),
            Payload::ElementSection(reader) => ("elements", reader.range().len()),
            Payload::DataCountSection { range, .. } => ("data-count", range.len()),
            Payload::DataSection(reader) => ("data", reader.range().len()),
            Payload::CodeSectionStart { range, .. } => ("code", range.len()),
            Payload::CodeSectionEntry(_) => continue, // rolled up into CodeSectionStart
            Payload::CustomSection(reader) => {
                let name = reader.name();
                let range = reader.range().len();
                *sizes.entry(format!("custom({name})")).or_insert(0) += range as u64;
                continue;
            }
            Payload::UnknownSection { range, .. } => ("unknown", range.len()),
            Payload::End(_) => continue,
            // Component-model sections: land in a separate bucket rather
            // than trying to attribute them to core-wasm section names
            // that don't apply.
            _ => ("component", 0),
        };
        *sizes.entry(name.to_string()).or_insert(0) += size as u64;
    }
    Ok(sizes)
}

fn print_human(report: &Report) {
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());

    for a in &report.artifacts {
        let ratio_pct = 100u64.saturating_sub(percent_of(a.brotli_bytes, a.bytes));
        let _ = writeln!(
            out,
            "{path}  {kind:>10}  {bytes:>10}  br {brotli:>10}  (-{pct}%)",
            path = a.path,
            kind = format!("{:?}", a.kind).to_lowercase(),
            bytes = human_bytes(a.bytes),
            brotli = human_bytes(a.brotli_bytes),
            pct = ratio_pct,
        );
        if let Some(sections) = &a.wasm_sections {
            let mut items: Vec<(&String, &u64)> = sections.iter().collect();
            items.sort_by(|a, b| b.1.cmp(a.1)); // largest first
            for (name, size) in items {
                let pct = percent_of(*size, a.bytes);
                let _ = writeln!(
                    out,
                    "    ├─ {name:<18} {size:>10}  ({pct}%)",
                    name = name,
                    size = human_bytes(*size),
                );
            }
        }
    }

    let _ = writeln!(out, "\n{:─<70}", "");
    let _ = writeln!(out, "totals — {} files", report.totals.files);
    let _ = writeln!(
        out,
        "  on-disk:         {}",
        human_bytes(report.totals.bytes)
    );
    let brotli_pct = 100u64
        .saturating_sub(percent_of(report.totals.brotli_bytes, report.totals.bytes));
    let _ = writeln!(
        out,
        "  brotli:          {}  (-{}%)",
        human_bytes(report.totals.brotli_bytes),
        brotli_pct,
    );
    let _ = writeln!(out, "\nby kind:");
    for (kind, kt) in &report.totals.by_kind {
        let _ = writeln!(
            out,
            "  {kind:<12} {files:>3} files  {bytes:>10}  br {brotli:>10}",
            files = kt.files,
            bytes = human_bytes(kt.bytes),
            brotli = human_bytes(kt.brotli_bytes),
        );
    }
    let _ = out.flush();
}

/// `numer * 100 / denom`, saturating to 0 when `denom` is 0 so
/// division-by-zero doesn't panic the display path.
fn percent_of(numer: u64, denom: u64) -> u64 {
    numer.saturating_mul(100) / denom.max(1)
}

// A bytes → human formatter. Precision loss on the u64→f64 cast is
// intentional and irrelevant at these scales — we're rendering a
// display string, not doing arithmetic.
#[allow(clippy::cast_precision_loss)]
fn human_bytes(n: u64) -> String {
    const UNITS: &[(&str, u64)] = &[
        ("GiB", 1 << 30),
        ("MiB", 1 << 20),
        ("KiB", 1 << 10),
    ];
    for (name, factor) in UNITS {
        if n >= *factor {
            return format!("{:.1} {name}", n as f64 / *factor as f64);
        }
    }
    format!("{n} B")
}

