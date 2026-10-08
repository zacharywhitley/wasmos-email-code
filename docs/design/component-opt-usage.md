# Component-Opt — usage reference

Audience: developers and agents acting on a wasmos workspace. This
is the "how to turn it on, how to see what it did, how to react to
what it did not do" reference for the new component-opt chain.

For background on how the chain is built, see:
- `docs/design/component-opt-roadmap.md`
- `docs/design/component-opt-swap.md`

## Quick-reference

| I want to … | Do this |
|---|---|
| Turn on optimization in a running composer | `WASMOS_COMPOSE_OPTIMIZE=O2 <binary>` |
| See what the composer did | add `WASMOS_COMPOSE_TRACE=1` |
| Persist the report as JSON | add `WASMOS_COMPOSE_REPORT=/path/report.json` |
| Inspect one component without composing | `wasmos-componentc inspect-optimize <file.wasm> --opt-level=O3` |
| Get a JSON view for scripts | add `--json` to the CLI |
| Turn off optimization explicitly | `WASMOS_COMPOSE_OPTIMIZE=off` (or `0`, `false`) |

Default behaviour with no env var set: the composer runs exactly
as it did before the hook landed — bytes identical, no report,
no cost.

## What the chain does

`wasmos-compose::compose` always produces a composed component.
When `WASMOS_COMPOSE_OPTIMIZE` is set, the bytes flow through the
new chain after composition:

```
compose_native_v2 → component-frontend::decode_component
                  → component-opt::Pipeline::run        (-O2 by default)
                  → component-middle::lower_program
                  → component-backend::emit_from_ceir
                  → optimized bytes
```

The pipeline is a sequence of passes keyed by `-O` level. At
`-O2` it canonicalises aliases + bindings, drops dead ports/
components, elides trivial adapters. At `-O3` it adds the full
canonical-ABI optimiser (`lift-lower-round-trip-elim`,
`scalar-forwarding`, `adapter-fusion`) and the zero-copy passes
(`aggregate-scalar-replacement`, `host-resource-propagation`,
`transitive-representation-flow`). The complete pass list is
printed by:

```sh
wasmos-componentc passes --opt-level=O3
```

## Guarantees

The hook is designed to never make things worse:

- **Monotone size.** The emitted bytes satisfy
  `output.len() <= input.len()`. The composer's pass-through
  safety-net kicks in whenever the chain can't improve the input;
  callers can rely on this without a size check of their own.
- **No corruption.** Any failure in decode / verify / lower / emit
  routes to the input bytes unchanged. The composer never ships
  invalid bytes because the optimiser tripped.
- **Idempotent.** Every pass is required to run twice on the
  same input and produce byte-identical IR the second time. Means
  that re-composing a workload with the same plan + blobs + env
  var produces byte-identical output.
- **Deterministic.** Insertion-order iteration everywhere; no
  HashMap-order in the printer or JSON path. Two runs of the same
  input produce byte-identical output and byte-identical reports.

## Env-var surface

### `WASMOS_COMPOSE_OPTIMIZE`

Chooses the pipeline level. Accepted values (case-insensitive):

| Value                       | Meaning                              |
|-----------------------------|--------------------------------------|
| unset, `0`, `off`, `false`, `no` | hook does nothing (default)     |
| `1`, `on`, `true`, `yes`, `O2`, `default` | run `-O2` (balanced)   |
| `O0`                        | run `-O0` (no passes; verify only)   |
| `O1`                        | run `-O1`                            |
| `O3`                        | run `-O3` (full canonical + zc)      |
| `Oz`, `Os`                  | run `-Oz` (optimise for size)        |

Any other string is treated as "unset". The composer re-reads this
on every call, so a long-lived host can flip the knob without a
restart.

### `WASMOS_COMPOSE_TRACE`

When set (any value), renders the composer's optimisation report
on stderr for every compose call. The report format is the same
as `wasmos-componentc inspect-optimize` (text form).

### `WASMOS_COMPOSE_REPORT`

When set to a filesystem path, the composer writes the JSON report
to that path on every compose call. Overwrites per call — use a
rotating path or script around it if you need history.

Write failures are logged on stderr but do not fail the compose.

## Reading the report

A report has three remark lists and a size pair:

```
wasmos-compose: optimize -O3 — before=1223B after=1223B Δ=0B iters=2 applied-passes=1
  applied (1):
    [dead-port-elim] dropped 5 dead port(s)
  rejected (2) — these boundaries still pay their cost:
    [adapter-fusion] fusion component#4 + component#7 rejected
        — reason: authority-widening guard
    [binding-canonicalize] binding on port auth@0.2 not rewritten
        — reason: candidate type does not refine producer type
  info (1):
    [cross-component-dedup] 3 duplicate type sections found
```

- **applied** — transformations that fired. Each entry names the
  pass, what it did, and a short rationale.
- **rejected** — transformations the pass considered and declined.
  **This is the signal to act on**: each entry names a specific
  guard that stopped the composer. See "Acting on a rejection"
  below.
- **info** — census remarks (counts, discoveries) that are not
  per-se transformations.

The header carries the size pair (`before`/`after`/`Δ`) and the
pipeline accounting (`iters`, `applied-passes`). On a trivial
input the applied/rejected/info sections are empty — the header
line alone is already an answer ("nothing to do").

## Acting on a rejection

A rejection is the chain telling you "I know this boundary is
expensive, and here is why I can't elide it." Common guards and
what to do about them:

| Guard                                      | Meaning                                                             | Remediation                                                                 |
|--------------------------------------------|---------------------------------------------------------------------|-----------------------------------------------------------------------------|
| `authority-widening guard`                 | Fusing would broaden a child's authority surface beyond its parent. | Narrow the inner component's imports, or accept the boundary.               |
| `candidate type does not refine producer`  | Binding target type isn't a subtype of the producer's type.         | Match types across the WIT interfaces or add an explicit coercion.          |
| `resource identity differs`                | Two sides name the same resource through different packages.        | Use `use path.T` so both sides share a single resource identity.            |
| `canonical-abi options differ`             | Lift/lower pair with mismatched memory/realloc/post-return.         | Make both sides declare the same canonical options.                         |
| `start-function present`                   | A dead-component candidate has a `start` with observable effects.   | Convert to an `_initialize`-only component if the start wasn't load-bearing.|

The rejection message itself names the pass, which gives you the
pass source file to read for the exact guard logic. Grep in
`crates/component-opt/src/passes/` or `crates/component-opt/src/canonical.rs`.

## Rust-level API

### Reading the report from a composer caller

```rust
use wasmos_compose::{compose, CompositionResult};

let result: CompositionResult = compose(&plan, &blobs)?;
if let Some(report) = &result.report {
    for r in &report.rejected {
        eprintln!(
            "still-paying boundary: [{}] {} — {}",
            r.pass, r.subject, r.detail,
        );
    }
}
```

The field is `report: Option<OptimizeReport>` on `CompositionResult`.
`None` means the hook didn't run (env var unset or safety-net
tripped); `Some(_)` means the chain ran and produced the report.

### Running the pipeline outside the composer

```rust
use wasmos_compose::optimize::{apply_with_report, OptLevelSpec, OptimizeOutcome};

let outcome: OptimizeOutcome = apply_with_report(bytes, OptLevelSpec::O3);
assert!(outcome.bytes.len() <= original_len);
let report = outcome.report; // Some iff optimisation actually ran
```

This is the entry the composer hook uses; call it directly from
any Rust code that wants the same shape without a plan + blob
roundtrip.

### Report as JSON

```rust
let json = report.to_json_pretty();      // human-readable
let value: serde_json::Value = serde_json::from_str(&json)?;
let rejected = &value["rejected"];       // Vec<RemarkEntry>
```

The JSON shape matches the Rust type (`#[derive(Serialize, Deserialize)]`
on everything), so you can round-trip in and out of monitoring
pipelines without re-definition.

## CLI reference

### `wasmos-componentc inspect-optimize`

Runs the pipeline on a single component — no composer, no plan,
no blobs. Point this at any component binary to answer "what
would the composer do with this?"

```sh
wasmos-componentc inspect-optimize <input.wasm> [--opt-level=O2] [--json] [-o <out>]
```

Options:
- `--opt-level=O0..O3|Oz` — chooses the pipeline (default `O2`).
- `--json` — emit the report as JSON instead of the text form.
- `-o <path>` — write to a file instead of stdout.

### `wasmos-componentc passes`

Prints the pass list for the given level — the exact passes that
would run on `inspect-optimize` or on the composer hook at that
level.

```sh
wasmos-componentc passes --opt-level=O3
```

### `wasmos-componentc optimize`

Produces optimised bytes (same pipeline, no report). Use this
when you want to feed the result into another tool rather than
inspect it.

```sh
wasmos-componentc optimize <input.wasm> -o <out.wasm> --opt-level=O2
# add --emit-csir to dump the IR text form instead of bytes
```

## Workflow recipes

### "Does my hot path still cost anything?"

Pick the composed component that carries the hot interface.
Run:

```sh
wasmos-componentc inspect-optimize composed.wasm --opt-level=O3 --json \
  | jq '.rejected[] | select(.pass == "adapter-fusion" or .pass == "lift-lower-round-trip-elim")'
```

Non-empty output names the specific boundaries still paying ABI
cost on the hot path and the guard that stopped the chain. Act
per the "Acting on a rejection" table.

### "Monitor every production compose"

In the host that invokes `wasmos_compose::compose`:

```sh
WASMOS_COMPOSE_OPTIMIZE=O2 \
WASMOS_COMPOSE_REPORT=/var/log/wasmos/last-compose.json \
<host-binary>
```

Any monitoring sidecar reads `/var/log/wasmos/last-compose.json`
and alerts on new entries in `.rejected` by `(pass, subject)`.

### "A/B this change on a plan"

```sh
# Before:
WASMOS_COMPOSE_OPTIMIZE=O3 wasmos-componentc inspect-optimize before.wasm --json > before.json
# After some WIT redesign that resolves resource identity across the boundary:
WASMOS_COMPOSE_OPTIMIZE=O3 wasmos-componentc inspect-optimize after.wasm --json > after.json
diff <(jq .rejected before.json) <(jq .rejected after.json)
```

If your change paid off, the diff shows one fewer rejection on
the pass + boundary you redesigned.

## Opting out at build time

`wasmos-compose` ships with the `optimize` feature on by default.
Downstream crates that explicitly don't want the component-opt
chain in their build graph can disable it:

```toml
[dependencies]
wasmos-compose = { version = "...", default-features = false }
```

With the feature off, `optimize::apply` compiles to an identity
function, the env vars are no-ops, and the `CompositionResult.report`
field is always `None`. No runtime cost; the extra deps are not
pulled into the build graph.

## Guarantees recap

- Default behaviour (no env var) is a strict no-op compared to the
  pre-hook composer. Zero perf cost; identical output.
- Monotone size, monotone correctness. Any failure falls back
  silently to the input bytes.
- Env vars are read every call, so a running host can be flipped
  on, off, or re-levelled without a rebuild or restart.
- `OptimizeReport` is `#[derive(Serialize, Deserialize, PartialEq, Eq)]`
  and deterministic; two runs of the same input produce
  byte-identical reports and JSON.

## Where things live

- `crates/wasmos-compose/src/optimize.rs` — the hook + report types.
- `crates/wasmos-compose/src/compose.rs` — the composer entry; the
  env-var dispatch lives at the end of `compose()`.
- `crates/wasmos-componentc/src/main.rs` — the CLI subcommands
  (`inspect-optimize`, `optimize`, `passes`).
- `crates/component-opt/src/pass.rs` + `src/passes/` — the pass
  trait and the registered passes.
- `crates/component-opt/src/explain.rs` — the underlying
  `RemarkCategory::{Applied, Rejected, Info}` and `RemarkLog` that
  `OptimizeReport` wraps.
