use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

use wit_js_bindgen::{
    generate_typed_client, generate_with_options, load_wit, select_world,
    transpile_component_with_options, walk_component, AsyncFallback, AsyncImports, EmitOptions,
    Role,
};

#[derive(Parser)]
#[command(
    name = "wit-js-bindgen",
    about = "Generate JavaScript + TypeScript bindings from a WIT world",
    // A leaf-level subcommand keeps the historical `wit-js-bindgen
    // <wit> -o <out>` invocation working while adding new verbs
    // (`inspect`, `--` future emitters). Preserves ADR-independence
    // of the generator vs the inspector.
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true
)]
struct Cli {
    /// Legacy positional invocation (defaults to `generate`). Kept
    /// for backward compatibility with existing bench + CI runners
    /// that shell out `wit-js-bindgen <wit_path> -o <out>`.
    #[command(flatten)]
    legacy: LegacyArgs,

    #[command(subcommand)]
    command: Option<Command>,
}

/// The historical flat CLI surface. Every field is optional at the
/// `clap` level (so the `inspect` subcommand can be invoked without
/// dragging `--out` along) but at least `wit_path` + `out` must be
/// supplied when no subcommand is used — enforced at runtime in
/// `main`.
#[derive(clap::Args, Clone)]
struct LegacyArgs {
    wit_path: Option<PathBuf>,

    #[arg(short = 'w', long = "world")]
    world: Option<String>,

    #[arg(short = 'o', long = "out")]
    out: Option<PathBuf>,

    /// Which side of the wasm/JS boundary to emit for.
    ///   `consumer`      (default) — JS calls a wasm module that exports the WIT.
    ///   `implementer`   — JS satisfies a WIT that a wasm module imports.
    ///   `runtime-guest` — JS drives a component through the
    ///                     `@tegmentum/wasmos-browser` runtime-guest
    ///                     driver (byte-frame codec; no jco needed).
    /// Comma-separated list emits multiple roles in one invocation.
    #[arg(long = "role", default_value = "consumer")]
    role: String,

    /// Imports whose JS implementations should be wrapped in
    /// `WebAssembly.Suspending` (JSPI). Accepts comma-separated
    /// entries and may be given multiple times. Entry forms:
    ///   `pkg:ns/iface[@ver]#fn` — one function on an interface
    ///   `pkg:ns/iface[@ver]`    — every function on an interface
    ///   `fn`                    — a world-level freestanding import
    ///
    /// The WIT stays sync; this is a JS-side transpile choice for
    /// sync-declared imports whose implementation is inherently async
    /// on some target (e.g. `wasmos:host/http#fetch` in a browser).
    ///
    /// On JSPI-capable hosts (Chrome, Node >= 22) the emitted module
    /// runs unchanged. On hosts without JSPI the module still loads;
    /// only invocations that would actually suspend throw with a
    /// message pointing at `--async-fallback=asyncify` as the fix.
    /// See `docs/design-async-phase-b.md`.
    #[arg(long = "async-imports", value_delimiter = ',')]
    async_imports: Vec<String>,

    /// Which suspension-fallback backend the generated module should
    /// bundle alongside the JSPI backend.
    ///
    ///   `none`     (default) — JSPI only. Non-JSPI hosts throw only
    ///                          when a suspending call is actually
    ///                          invoked (module still loads).
    ///   `asyncify` — (Phase B PR 3) Run `wasm-opt --asyncify` against
    ///                the emitted wasm with an allow-list built from
    ///                `--async-imports`; bundle the driver alongside.
    ///   `dual`     — (Phase B PR 4) Emit both an unmodified and an
    ///                Asyncify-transformed wasm; loader picks at
    ///                runtime.
    ///
    /// No-op when `--async-imports` is empty. See
    /// `docs/design-async-phase-b.md` for the phasing narrative.
    #[arg(long = "async-fallback", default_value = "none")]
    async_fallback: String,

    /// Also emit the D-003 typed-client bindings. Produces one
    /// additional file pair per world:
    ///   `<world>.client.mjs` + `<world>.client.d.ts`
    /// The typed-client bindings marshal through the wasm-cm value-
    /// frame codec (@wasmos/sdk `encodeFrame` / `decodeFrame`), not the
    /// canonical CM ABI, and are consumed by wasmos apps via
    /// `LiveInstance`. See `elena-wasm/docs/generator-design.md`.
    #[arg(long = "typed-client")]
    typed_client: bool,

    /// Emit `_wasmImports` aliases for older wasi `0.2.<N>` versions.
    ///
    /// For every declared `wasi:*@0.2.<D>` interface in the world, the
    /// generated `instantiate()` (or implementer `createImportBag()`)
    /// also assigns `_wasmImports["wasi:<pkg>/<iface>@0.2.<N>"]` for
    /// each `N` in `0..D` to the same stub object as the `0.2.<D>`
    /// entry. Lets a core module produced by
    /// `wasm-tools component unbundle` — which may import the same
    /// wasi interface at multiple `0.2.<N>` tags — link against one
    /// set of stubs. Safe because the wasi 0.2 ABI is stable across
    /// the `0.2.x` track for the interfaces this covers.
    #[arg(long = "auto-alias-wasi")]
    auto_alias_wasi: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Walk a composed component (.wasm) and print a JSON summary
    /// of its byte-level structure — core modules, core instances,
    /// component instances, aliases, top-level imports / exports.
    ///
    /// Data-collection only; does NOT emit any JS or otherwise
    /// transpile. Purpose is (1) drive Option E Phase 2c's emitter
    /// against a stable structural inventory and (2) give a
    /// snapshot-testable exercise of the walker itself.
    Inspect {
        /// Path to a composed component `.wasm`.
        component: PathBuf,

        /// Emit the JSON as pretty-printed multi-line output
        /// instead of a compact single-line blob. Off by default so
        /// the summary composes cleanly through `| jq`.
        #[arg(long = "pretty")]
        pretty: bool,
    },

    /// Transpile a composed component (`.wasm`) to a self-contained
    /// `.mjs` module (Option E Phase 2c). The output base64-embeds
    /// every core module, chains their `WebAssembly.instantiate`
    /// calls with the correct cross-module wiring, and exposes the
    /// top-level component exports as JS async functions.
    ///
    /// Unlike `--role consumer` (which emits a `.mjs` that expects
    /// the caller to pass a `WebAssembly.Module`), the transpile
    /// output is self-instantiating — pass only the host-side
    /// `imports` bag when calling `instantiate()`.
    Transpile {
        /// Path to a composed component `.wasm`.
        component: PathBuf,

        /// Output `.mjs` path. Written as UTF-8; parent dirs are
        /// NOT created — mirror the `-o` semantics of the legacy
        /// `generate` verb which required the dir to exist.
        #[arg(short = 'o', long = "out")]
        out: PathBuf,

        /// Imports whose JS implementations should be wrapped in
        /// `WebAssembly.Suspending` (JSPI). Same grammar as the
        /// legacy `generate` verb's `--async-imports` — see that
        /// help text for the full spec. Wrapping is a no-op on
        /// interfaces not present in the composed component; the
        /// matcher fails soft.
        ///
        /// On JSPI-capable hosts (Chrome, Node >= 22) the emitted
        /// module runs unchanged. On hosts without JSPI the module
        /// still loads; only invocations that would actually suspend
        /// throw with a message pointing at `--async-fallback=asyncify`
        /// as the fix — mirror the js.rs consumer/implementer
        /// discipline. See `docs/design-async-phase-b.md`.
        #[arg(long = "async-imports", value_delimiter = ',')]
        async_imports: Vec<String>,

        /// Suspension-fallback backend to bundle. See the same-named
        /// flag on the `generate` verb for the full description.
        #[arg(long = "async-fallback", default_value = "none")]
        async_fallback: String,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Some(Command::Inspect { component, pretty }) => run_inspect(&component, pretty),
        Some(Command::Transpile {
            component,
            out,
            async_imports,
            async_fallback,
        }) => run_transpile(&component, &out, &async_imports, &async_fallback),
        None => run_generate(cli.legacy),
    }
}

fn run_transpile(
    component: &std::path::Path,
    out: &std::path::Path,
    async_imports: &[String],
    async_fallback: &str,
) -> Result<()> {
    let bytes = fs::read(component)
        .with_context(|| format!("failed to read component: {}", component.display()))?;
    let async_imports = AsyncImports::from_specs(async_imports.iter())
        .context("failed to parse --async-imports")?;
    let async_fallback = AsyncFallback::parse(async_fallback)
        .context("failed to parse --async-fallback")?;
    warn_if_fallback_unimplemented(async_fallback, async_imports.is_empty());
    let options = EmitOptions {
        async_imports,
        async_fallback,
        auto_alias_wasi: false,
    };
    let js = transpile_component_with_options(&bytes, options)
        .with_context(|| format!("transpile failed for: {}", component.display()))?;
    fs::write(out, js.as_bytes())
        .with_context(|| format!("failed to write transpile output: {}", out.display()))?;
    eprintln!("wrote {}", out.display());
    Ok(())
}

fn run_generate(args: LegacyArgs) -> Result<()> {
    let wit_path = args
        .wit_path
        .ok_or_else(|| anyhow::anyhow!("missing WIT path (positional)"))?;
    let out = args
        .out
        .ok_or_else(|| anyhow::anyhow!("--out <dir> required for generate"))?;

    let roles: Vec<Role> = args
        .role
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(Role::parse)
        .collect::<Result<_>>()?;
    if roles.is_empty() {
        anyhow::bail!("--role requires at least one of `consumer`, `implementer`, `runtime-guest`");
    }
    // `--typed-client` targets the D-003 typed-client stack, which sits
    // on top of `LiveInstance` (jco-shaped). It is not meaningful in the
    // runtime-guest lane — the runtime-guest emitter already produces a
    // typed factory (`bindRuntimeGuest`) that speaks the byte-frame
    // codec directly, without a `LiveInstance` layer. Rejecting the
    // combination up front keeps two subtly different typed surfaces
    // from being emitted side-by-side into the same out dir.
    if args.typed_client && roles.iter().any(|r| matches!(r, Role::RuntimeGuest)) {
        anyhow::bail!(
            "--typed-client is incompatible with --role runtime-guest \
             (the runtime-guest emitter already produces the typed factory `bindRuntimeGuest`)"
        );
    }

    let async_imports = AsyncImports::from_specs(args.async_imports.iter())
        .context("failed to parse --async-imports")?;
    let async_fallback = AsyncFallback::parse(&args.async_fallback)
        .context("failed to parse --async-fallback")?;
    warn_if_fallback_unimplemented(async_fallback, async_imports.is_empty());
    let options = EmitOptions {
        async_imports,
        async_fallback,
        auto_alias_wasi: args.auto_alias_wasi,
    };

    let (resolve, worlds) = load_wit(&wit_path)?;
    let world = select_world(&resolve, &worlds, args.world.as_deref())?;

    fs::create_dir_all(&out)
        .with_context(|| format!("failed to create out dir: {}", out.display()))?;

    for role in roles {
        let generated = generate_with_options(&resolve, world, role, options.clone())?;
        let stem = format!("{}{}", generated.world_name, role.file_stem_suffix());
        let js_path = out.join(format!("{stem}.mjs"));
        let ts_path = out.join(format!("{stem}.d.ts"));
        fs::write(&js_path, &generated.js)?;
        fs::write(&ts_path, &generated.ts)?;
        eprintln!("wrote {}", js_path.display());
        eprintln!("wrote {}", ts_path.display());
    }

    if args.typed_client {
        let generated = generate_typed_client(&resolve, world)?;
        let stem = format!("{}.client", generated.world_name);
        let js_path = out.join(format!("{stem}.mjs"));
        let ts_path = out.join(format!("{stem}.d.ts"));
        fs::write(&js_path, &generated.js)?;
        fs::write(&ts_path, &generated.ts)?;
        eprintln!("wrote {}", js_path.display());
        eprintln!("wrote {}", ts_path.display());
    }

    Ok(())
}

/// PR 1 honesty check: the `--async-fallback` flag surface is stable,
/// but the Asyncify / Dual pipelines are not yet wired (Phase B PR 3+).
/// Warn the user so a build with a chosen fallback does not silently
/// degrade to `none` at runtime. The emitted module still loads and
/// its JSPI path still works — Firefox / Safari hosts just cannot
/// suspend until the driver is bundled.
// PR 3 — allow-list-and-emit: Asyncify is now implemented under the
// `asyncify` cargo feature; Dual remains unimplemented (its two-blob
// emit lives in a subsequent PR). Under `#[cfg(feature = "asyncify")]`
// only Dual triggers the warning; without the feature both Asyncify
// and Dual warn, and the transpile-side bail turns the actual attempt
// into a hard error at emit time.
fn warn_if_fallback_unimplemented(fallback: AsyncFallback, async_imports_empty: bool) {
    if async_imports_empty && fallback != AsyncFallback::None {
        eprintln!(
            "warning: --async-fallback={} has no effect without --async-imports",
            fallback.as_str()
        );
        return;
    }
    match fallback {
        AsyncFallback::None => {}
        AsyncFallback::Asyncify => {
            #[cfg(not(feature = "asyncify"))]
            eprintln!(
                "warning: --async-fallback=asyncify requires the `asyncify` cargo feature — \
                 rebuild with `cargo install wit-js-bindgen --features asyncify` or set \
                 WIT_JS_BINDGEN_WASM_OPT=path/to/wasm-opt to shell out. The current build \
                 will bail at emit time when the transform runs."
            );
            // With `asyncify` feature ON: the transform is wired end-to-end;
            // no warning fires. Silent success is the desired signal.
        }
        AsyncFallback::Dual => {
            eprintln!(
                "warning: --async-fallback=dual is accepted for CLI stability but the \
                 two-blob emit pipeline is not yet wired (Phase B PR 4). Falls back to \
                 Asyncify semantics (single blob). See docs/design-async-phase-b.md."
            );
        }
    }
}

fn run_inspect(component: &std::path::Path, pretty: bool) -> Result<()> {
    let bytes = fs::read(component)
        .with_context(|| format!("failed to read component: {}", component.display()))?;
    let tree = walk_component(&bytes)
        .with_context(|| format!("failed to walk component: {}", component.display()))?;

    let json = wit_js_bindgen::component::inspect_summary_json(&tree, pretty);
    println!("{json}");
    Ok(())
}
