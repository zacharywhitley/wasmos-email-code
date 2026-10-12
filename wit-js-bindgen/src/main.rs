use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

use wit_js_bindgen::{
    generate_typed_client, generate_with_options, load_wit, prepare_component_asyncify,
    select_world, transpile_component_with_options, walk_component, AsyncAbi, AsyncFallback,
    AsyncImports, EmitOptions, Role,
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
    ///
    /// Orthogonal to `--async-abi`, which governs `async func` (P3)
    /// emission. See `docs/design-async-phase-c.md`.
    #[arg(long = "async-imports", value_delimiter = ',')]
    async_imports: Vec<String>,

    /// Which suspension-fallback backend the generated module should
    /// bundle alongside the JSPI backend.
    ///
    ///   `none`     (default) — JSPI only. Non-JSPI hosts throw only
    ///                          when a suspending call is actually
    ///                          invoked (module still loads).
    ///   `asyncify` — Run `wasm-opt --asyncify` against the emitted
    ///                wasm with an allow-list built from
    ///                `--async-imports`; bundle the driver alongside.
    ///   `dual`     — (transpile verb only) Emit both an unmodified
    ///                and an Asyncify-transformed wasm as side-by-side
    ///                base64 blobs; a pre-compile picker feeds the
    ///                appropriate one to `WebAssembly.compile`. On
    ///                the generate verb this degrades to `asyncify`
    ///                with a warning (consumer/implementer roles do
    ///                not own the wasm bytes); runtime-guest role
    ///                hard-errors on Dual.
    ///
    /// No-op when `--async-imports` is empty. See
    /// `docs/design-async-phase-b.md` for the phasing narrative.
    #[arg(long = "async-fallback", default_value = "none")]
    async_fallback: String,

    /// Emitter-side switch for the Phase C P3 canonical-async ABI
    /// scaffolding (`_bridgeEndpoint`, `_makeScheduler`,
    /// `_lookupScheduler`, `JS_P3_WAITABLES`, `JS_P3_SCHEDULER`).
    ///
    ///   `off`  (default) — Emit scaffolding when the WIT's async
    ///                      surface (`async func`, `future<T>`,
    ///                      `stream<T>`) triggers `Ctx::async_surface_seen`
    ///                      (the C1-established classifier). Byte-
    ///                      compatible with every pre-C7 fixture.
    ///   `on`   — Require the WIT to have an async surface; hard-error
    ///            at emit time if none. CI guard for downstream repos
    ///            that expect every generated `.mjs` to be P3-shape.
    ///   `dual` — (deferred) Would ship both a WIT-driven and a
    ///            force-on emission side by side. Currently hard-errors
    ///            with a pointer to the follow-up task; see
    ///            `docs/design-async-phase-c7-cli-flag.md` §Deviation 5.
    ///
    /// Orthogonal to `--async-fallback` (which picks JSPI vs Asyncify
    /// vs two-blob backends for `--async-imports`). See
    /// `docs/design-async-phase-c.md` §CLI surface for the full
    /// four-mode roadmap that C7 lands the three-mode initial cut of.
    #[arg(long = "async-abi", default_value = "off")]
    async_abi: String,

    /// Also emit the D-003 typed-client bindings. Produces one
    /// additional file pair per world:
    ///   `<world>.client.mjs` + `<world>.client.d.ts`
    /// The typed-client bindings marshal through the wasm-cm value-
    /// frame codec (@wasmos/sdk `encodeFrame` / `decodeFrame`), not the
    /// canonical CM ABI, and are consumed by wasmos apps via
    /// `LiveInstance`. See `vela-wasm/docs/generator-design.md`.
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
        /// `dual` is fully wired on the transpile verb (two-blob
        /// emit with pre-compile picker) — this is the intended
        /// home of that mode; consumer/implementer roles on the
        /// generate verb only degrade to `asyncify`.
        #[arg(long = "async-fallback", default_value = "none")]
        async_fallback: String,

        /// Emitter-side P3 scaffolding switch. See the same-named flag
        /// on the `generate` verb for the full mode description.
        #[arg(long = "async-abi", default_value = "off")]
        async_abi: String,
    },

    /// Run the same `wasm-opt --asyncify` transform the transpile
    /// role runs in place, but against an externally-supplied wasm
    /// (component or raw core module). Emits a new wasm suitable for
    /// pairing with a Consumer- or Implementer-role `.mjs` on hosts
    /// without JSPI — the two-step flow the design calls out
    /// (`generate --role=consumer --async-fallback=asyncify` +
    /// `prepare-asyncify --async-imports=…`).
    ///
    /// `--async-imports` uses the same grammar as the `generate` /
    /// `transpile` verbs. Empty spec list is a no-op — the output is
    /// byte-identical to the input (parallels the transpile role's
    /// fail-soft discipline).
    ///
    /// Requires the `asyncify` cargo feature OR
    /// `WIT_JS_BINDGEN_WASM_OPT=<path>` on the environment.
    PrepareAsyncify {
        /// Path to a component or raw core-module `.wasm`.
        input: PathBuf,

        /// Output `.wasm` path.
        #[arg(short = 'o', long = "out")]
        output: PathBuf,

        /// Imports whose JS implementations should be wrapped in
        /// `WebAssembly.Suspending` (JSPI) — same grammar as
        /// `--async-imports` on the other verbs.
        #[arg(long = "async-imports", value_delimiter = ',')]
        async_imports: Vec<String>,

        /// Stack size (bytes) reserved for Asyncify's descriptor
        /// region. Accepted and forwarded for parity with the design
        /// spec; the current pipeline uses Binaryen's `-O2` default,
        /// and this knob is a placeholder for a future
        /// `--pass-arg=asyncify-stack=<N>` wiring.
        #[arg(long = "asyncify-stack-size")]
        asyncify_stack_size: Option<usize>,

        /// Skip instrumentation of indirect calls. Accepted and
        /// forwarded for parity with the design spec; a future
        /// `--pass-arg=asyncify-ignore-indirect` wiring will consume
        /// it.
        #[arg(long = "asyncify-ignore-indirect")]
        asyncify_ignore_indirect: bool,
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
            async_abi,
        }) => run_transpile(
            &component,
            &out,
            &async_imports,
            &async_fallback,
            &async_abi,
        ),
        Some(Command::PrepareAsyncify {
            input,
            output,
            async_imports,
            asyncify_stack_size,
            asyncify_ignore_indirect,
        }) => run_prepare_asyncify(
            &input,
            &output,
            &async_imports,
            asyncify_stack_size,
            asyncify_ignore_indirect,
        ),
        None => run_generate(cli.legacy),
    }
}

fn run_prepare_asyncify(
    input: &std::path::Path,
    output: &std::path::Path,
    async_imports: &[String],
    _asyncify_stack_size: Option<usize>,
    _asyncify_ignore_indirect: bool,
) -> Result<()> {
    let bytes = fs::read(input)
        .with_context(|| format!("failed to read input wasm: {}", input.display()))?;
    // Parse the specs eagerly so a bad grammar surfaces at the CLI
    // boundary rather than deep inside the helper. `AsyncImports`
    // itself is not consumed here (the helper re-parses), but the
    // eager parse gives the CLI the same error shape the other verbs
    // do for an invalid entry.
    let _matcher = AsyncImports::from_specs(async_imports.iter())
        .context("failed to parse --async-imports")?;
    // Options are held-in-reserve for future
    // `--asyncify-stack-size` / `--asyncify-ignore-indirect` wiring;
    // the current pipeline uses Binaryen's -O2 defaults.
    let mut opts = EmitOptions::default();
    opts.async_imports = AsyncImports::default();
    opts.async_fallback = AsyncFallback::Asyncify;
    opts.auto_alias_wasi = false;
    let out_bytes = prepare_component_asyncify(&bytes, async_imports, &opts)
        .with_context(|| format!("prepare-asyncify failed for: {}", input.display()))?;
    fs::write(output, &out_bytes).with_context(|| {
        format!(
            "failed to write prepare-asyncify output: {}",
            output.display()
        )
    })?;
    eprintln!("wrote {}", output.display());
    Ok(())
}

fn run_transpile(
    component: &std::path::Path,
    out: &std::path::Path,
    async_imports: &[String],
    async_fallback: &str,
    async_abi: &str,
) -> Result<()> {
    let bytes = fs::read(component)
        .with_context(|| format!("failed to read component: {}", component.display()))?;
    let async_imports = AsyncImports::from_specs(async_imports.iter())
        .context("failed to parse --async-imports")?;
    let async_fallback =
        AsyncFallback::parse(async_fallback).context("failed to parse --async-fallback")?;
    let async_abi = AsyncAbi::parse(async_abi).context("failed to parse --async-abi")?;
    // PR 4 — the transpile verb is Dual's home turf; it owns the
    // core-wasm bytes and can inline both blobs. The fallback-
    // unimplemented warning fires only for Asyncify without the
    // cargo feature; Dual is fully wired here and produces no
    // stderr chatter of its own.
    warn_if_fallback_unimplemented("transpile", None, async_fallback, async_imports.is_empty());
    let mut options = EmitOptions::default();
    options.async_imports = async_imports;
    options.async_fallback = async_fallback;
    options.async_abi = async_abi;
    options.auto_alias_wasi = false;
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
    let mut async_fallback =
        AsyncFallback::parse(&args.async_fallback).context("failed to parse --async-fallback")?;
    let async_abi = AsyncAbi::parse(&args.async_abi).context("failed to parse --async-abi")?;

    // PR 4 — role-gate `--async-fallback=dual`. Dual's two-blob emit
    // is a transpile-role capability (transpile owns the core-wasm
    // bytes). Consumer / implementer emitters never see the bytes,
    // so we degrade to Asyncify semantics with a stderr warning per
    // role. Runtime-guest hard-errors: its byte-frame codec has no
    // JSPI / Asyncify split to switch on.
    if async_fallback == AsyncFallback::Dual {
        if roles.iter().any(|r| matches!(r, Role::RuntimeGuest)) {
            anyhow::bail!(
                "--async-fallback=dual is incompatible with --role runtime-guest \
                 (the runtime-guest byte-frame codec has no JSPI/Asyncify split \
                 to switch on)"
            );
        }
        for role in &roles {
            warn_if_fallback_unimplemented(
                "generate",
                Some(*role),
                AsyncFallback::Dual,
                async_imports.is_empty(),
            );
        }
        // Downgrade for the actual emit — consumer/implementer roles
        // only observe Asyncify semantics (single blob, Asyncify
        // driver inlined). The warning above tells the user why.
        async_fallback = AsyncFallback::Asyncify;
    } else {
        // Non-Dual: pass through to the shared warner (Asyncify
        // without the cargo feature still warns; None is a no-op).
        warn_if_fallback_unimplemented("generate", None, async_fallback, async_imports.is_empty());
    }

    let mut options = EmitOptions::default();
    options.async_imports = async_imports;
    options.async_fallback = async_fallback;
    options.async_abi = async_abi;
    options.auto_alias_wasi = args.auto_alias_wasi;

    let (resolve, worlds) = load_wit(&wit_path)?;
    let world = select_world(&resolve, &worlds, args.world.as_deref())?;

    fs::create_dir_all(&out)
        .with_context(|| format!("failed to create out dir: {}", out.display()))?;

    for role in roles {
        let generated = generate_with_options(&resolve, world, role, options.clone())?;
        let stem = format!("{}{}", generated.world_name, role.file_stem_suffix());
        match role {
            Role::CPythonExt => {
                // The emitter reuses Generated.js / Generated.ts
                // slots: C source goes in `.js`, pyforge TOML in `.ts`.
                // Output file names follow the Sapera cpython-ext
                // convention: `_<name>_capmodule.c` + `pyforge-pkg.toml`.
                let module_name = {
                    // world_name → `_<snake>_cap` matches the emitter's
                    // internal `cap_module_name`. Mirror the trimming
                    // here so the path matches Sapera's convention.
                    let s = generated
                        .world_name
                        .trim_end_matches("-import")
                        .replace('-', "_")
                        .to_lowercase();
                    if s.starts_with('_') { s } else { format!("_{s}") }
                };
                let c_path = out.join(format!("{module_name}module.c"));
                let toml_path = out.join("pyforge-pkg.toml");
                fs::write(&c_path, &generated.js)?;
                fs::write(&toml_path, &generated.ts)?;
                eprintln!("wrote {}", c_path.display());
                eprintln!("wrote {}", toml_path.display());
                let _ = stem;
            }
            _ => {
                let js_path = out.join(format!("{stem}.mjs"));
                let ts_path = out.join(format!("{stem}.d.ts"));
                fs::write(&js_path, &generated.js)?;
                fs::write(&ts_path, &generated.ts)?;
                eprintln!("wrote {}", js_path.display());
                eprintln!("wrote {}", ts_path.display());
            }
        }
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

/// PR 4 — verb+role-aware fallback warner. Dispatches per verb:
///
/// - **`transpile`** — Dual is fully wired here (two-blob emit). No
///   warning fires for Dual; the historic Asyncify-without-feature
///   warning is preserved.
/// - **`generate`** — Dual is meaningful only on the transpile verb
///   (consumer / implementer roles never see the wasm bytes; the
///   two-blob emit is not applicable). Warn per role and degrade to
///   Asyncify. The runtime-guest role hard-errors upstream — this
///   warner is never reached for that combination.
///
/// `role` is `Some` only for the per-role loop inside `run_generate`;
/// the shared "no --async-imports" heads-up leaves it `None`.
fn warn_if_fallback_unimplemented(
    verb: &str,
    role: Option<Role>,
    fallback: AsyncFallback,
    async_imports_empty: bool,
) {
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
            // Transpile verb: Dual is fully wired (PR 4). No warning.
            if verb == "transpile" {
                return;
            }
            // Generate verb: Dual is transpile-only; degrade to
            // Asyncify with a per-role heads-up. `role` is `Some`
            // when called from the per-role loop.
            let role_str = role.map(role_slug).unwrap_or("<multi>");
            eprintln!(
                "warning: --async-fallback=dual is only meaningful with the transpile verb; \
                 treating as `asyncify` for role={role_str}"
            );
        }
    }
}

fn role_slug(r: Role) -> &'static str {
    match r {
        Role::Consumer => "consumer",
        Role::Implementer => "implementer",
        Role::RuntimeGuest => "runtime-guest",
        Role::CPythonExt => "cpython-ext",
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
