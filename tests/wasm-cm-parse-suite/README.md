# `wasmos-wasm-cm-parse-suite`

A parse+validate conformance harness for our `wasmtime` dep, driven
by the component-model `.wast` corpus that wasm-tools ships.

## Why this exists

Our runtime depends on `wasmtime = 47.0.2` (see the top-level
`Cargo.toml`). Every wasmtime bump is a potential regression in how
we parse or validate component binaries — a form that our current
version accepts might get rejected by the next one, or vice versa.
This suite makes those regressions loud: run the harness after any
wasmtime dep bump; a red result is either a real regression or a
deliberate spec change we need to react to.

The engine is constructed with **every `wasm_*` proposal method
wasmtime 47.0.2 exposes turned on** (async, GC, threads, memory64,
exceptions, stack switching where compilable, and every
`wasm_component_model_*` toggle). That way a failure isn't just
"our harness didn't opt into feature X" — it's a real spec-vs-impl
gap. See the comment block above the `Config` builder in
`tests/parse_suite.rs` for the exact list, including the handful of
proposal names the target-shape list called for that don't exist as
first-class methods in 47.0.2.

The corpus is vendored from `wasm-tools 1.254.0`'s
`tests/cli/component-model/` (see `wast/SOURCE.md`). Those tests are
maintained by the same team that maintains wasmtime, so they track
the component-model spec's ground truth as closely as any external
corpus can.

## What it covers, and what it doesn't

**Covered** (79 `.wast` files, ~thousand-plus directives):

- `(module ...)` and `(component ...)` — full binary encoding
  through `wast`'s encoder, then parse+validate through
  `wasmtime::component::Component::new` (or `wasmtime::Module::new`
  for outer-alias-shape tests that use bare module syntax).
- `(assert_malformed ...)` — the module must fail to decode
  (either at wast's encode step or at wasmtime's validate step).
- `(assert_invalid ...)` — the module must encode successfully
  and then fail wasmtime validation, with a diagnostic mentioning
  the expected substring.

**Not covered** (counted as `skipped`, printed in the summary):

- `assert_return`, `invoke`, `register`, `assert_trap`,
  `assert_unlinkable`, `assert_exception`, `assert_exhaustion`,
  `thread`, `wait`. These need a runtime with imports/memories/WASI
  wired up; they're a whole separate integration surface.

## Running

```sh
just test-wasm-cm-parse
# or, without just:
cd tests/wasm-cm-parse-suite
cargo test wast_cm_parse_suite -- --nocapture
```

`--nocapture` matters — the harness prints its summary via
`eprintln!`, and cargo swallows that by default unless the test fails.

## Interpreting the output

Every run emits one machine-readable one-liner first, then the full
breakdown:

```
passed=880 regressed=0 expected_fail=73 unexpected_pass=0 skipped=1 mismatched_warnings=31

=== wasm-cm parse+validate conformance summary ===
files walked                : 79
directives passed           : <N>
directives regressed        : <N>
directives expected-fail    : <N>
directives unexpected-pass  : <N>
directives skipped          : <N>
mismatched-message warns    : <N>
```

See `KNOWN_UPSTREAM_ISSUES.md` for the wasmtime-side bugs the suite
currently trips on (they're baselined as `expected_fail`; the file
groups them by cause and gives a repro for each).

The pass/fail policy is a baseline-drift check, not a raw count:

- **`regressed = 0` and `unexpected_pass = 0`** — green. Either
  every directive matches its known state (pass, or expected-fail),
  or the harness itself is out of scope for those directives (skip).

- **`regressed > 0`** — red. A directive failed that wasn't in
  `EXPECTED_FAILURES` (in `tests/parse_suite.rs`). The harness
  prints the first 20 with `file:line:col + reason`. Triage each
  into one of three buckets:

  1. **The harness needs a new proposal knob** — a new wasmtime
     `Config::wasm_*` method appeared and covers a form we were
     previously silently missing. Enable it in the `Config`
     builder.

  2. **The harness misinterprets a directive** — e.g. it treats a
     `WastDirective::Wat` variant as a module when it's actually a
     component, or vice versa. Fix the harness.

  3. **A real bug** — our wasmtime rejected a module wasm-tools
     considers valid (or accepted one it considers invalid). Add
     an entry to `EXPECTED_FAILURES` with the right category and
     append a section to `KNOWN_UPSTREAM_ISSUES.md`.

- **`unexpected_pass > 0`** — red. A directive PASSED that IS in
  `EXPECTED_FAILURES`. Usually means upstream fixed the underlying
  bug. Remove the entry from `EXPECTED_FAILURES` (and prune the
  corresponding section of `KNOWN_UPSTREAM_ISSUES.md` if it was
  the last member of its group).

- **`mismatched-message > 0`** — informational only. The module was
  rejected as expected but wasmtime's diagnostic wording drifted
  from the literal string in the `.wast` file. Skim the
  `[mismatched-message]` lines to confirm they're wording drift,
  not a substantive change.

Set `WASMCM_DUMP_ALL_FAILURES=1` in the env to see the full lists
instead of the first 20.

## Refreshing the corpus

See `wast/SOURCE.md`.
