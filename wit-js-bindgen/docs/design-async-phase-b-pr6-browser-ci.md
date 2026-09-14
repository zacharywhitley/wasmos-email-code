# Phase B PR 6 — Cross-browser CI matrix

## Summary

PR 6 stands up a per-browser CI job matrix that re-runs the Phase B
`--async-fallback` round-trip harnesses (`tests/asyncify/run.mjs`,
`tests/asyncify/run-consumer.mjs`) inside real browser engines instead
of Node. The Rust surface is a new `tests/asyncify-browser.rs`, gated
on `WIT_JS_BINDGEN_BROWSER=chromium|firefox|webkit|workerd` and behind
the `asyncify` Cargo feature; the CI surface is a new
`.github/workflows/browser-ci.yml` (designed here, landed as follow-up)
that fans out over the four engines and uploads the transpiled `.mjs`
plus a Playwright trace on failure.

## Motivation

Phase B's JSPI/Asyncify round-trip tests today run under Node 22+ via
`tests/asyncify/run.mjs` and `tests/asyncify/run-consumer.mjs`. Both
simulate a non-JSPI host by `delete WebAssembly.Suspending` before
importing the emit — an acceptable CI signal that exercises the JS
layer, but blind to engine-specific differences. Real callers ship the
emit into three browsers (Chrome, Firefox, Safari) and at least one
edge runtime (Cloudflare Workers / Workerd), and the behavioural
surface diverges: JSPI availability (Chrome-only as of 2026-08),
`WebAssembly.Suspending` semantics under microtask reordering,
`memory.grow` policies, and `ArrayBuffer` transferability. `docs/design-
async-phase-b.md` §Cross-browser matrix flags this gap as the reason
PR 6 exists; this PR closes it.

## Scope

### In scope

- New CI job matrix over `{chromium, firefox, webkit, workerd}` plus
  the pre-existing default (Node) job.
- New `tests/asyncify-browser.rs` gated on `WIT_JS_BINDGEN_BROWSER` and
  `--features asyncify`; four test functions, one per engine, each a
  no-op skip when the env var is absent.
- Reuse of `tests/asyncify/run.mjs` and `tests/asyncify/run-consumer.mjs`
  via a small wrapper HTML page that imports the emitted `.mjs`, feeds
  it the same imports, and posts the sentinel (`OK <value>` /
  `ASYNCIFY_OK <value>` / `JSPI_OK <value>`) back to the Playwright
  driver via `console.log` capture.
- Snapshot invariants: any browser-specific emit differences (none
  expected today) would land in a sibling snapshot dir
  (`tests/expected/browser/<engine>/`); the common snapshot stays
  byte-identical across all four engines.

### Out of scope

- New browser-only emit paths. Any engine divergence the harness
  catches gets flagged as a follow-up design task — this PR is CI-only.
- Mobile browser matrix (iOS Safari, Chrome Android). Deferred.
- Node.js version matrix. Already covered by the default CI.

## Browser matrix

|                   | JSPI native | Asyncify | Dual (JSPI leg) | Dual (Asyncify leg) |
|-------------------|-------------|----------|-----------------|---------------------|
| Chrome / Chromium | yes         | yes      | yes             | yes                 |
| Firefox           | no          | yes      | no              | yes                 |
| Safari / WebKit   | no          | yes      | no              | yes                 |
| Workerd           | probe first | yes      | conditional     | yes                 |

- **Chromium** exercises every cell: JSPI-native with the
  `--enable-experimental-webassembly-features` startup flag (or the
  Origin Trial token), Asyncify via the `delete WebAssembly.Suspending`
  trick the Node harness already uses.
- **Firefox** and **Safari / WebKit** have no shipping JSPI; both run
  Asyncify-only and assert the emit picks Asyncify under Dual. See
  §Risks for the WebKit-vs-Safari caveat.
- **Workerd** needs a JSPI probe at test start; today Workerd's V8 does
  not expose `WebAssembly.Suspending`, so the practical matrix is
  Asyncify-only, but the probe keeps the test forward-compatible.
  Workerd is not a browser; see §Risks for the scope call.

## Runner tool decision

- **(a) `wasm-bindgen-test`.** Rust-native, but drags `wasm-bindgen` and
  `wasm-bindgen-cli` into our toolchain — we ship pure `wit-parser`
  today with no `wasm-bindgen` surface.
- **(b) `Playwright` from Node.** Mature, cross-platform, single command
  installs the three desktop browsers, direct harness reuse: the
  wrapper HTML page `import()`s the emitted `.mjs` unchanged, and the
  Rust test spawns `npx playwright test`. Trade-off: ~500 MB browser
  blob download per engine on first CI run.
- **(c) `playwright-rust`.** Rust bindings on top of the Playwright
  protocol; less battle-tested in CI, pulls in the same browser blobs.

**Choice: (b) Playwright from Node.** The harness we want to reuse
(`tests/asyncify/run*.mjs`) is already Node-side JS; Playwright keeps
it in that shape with a one-file wrapper page and avoids touching the
Rust build system. The Rust test is a thin `Command::new("npx")
.arg("playwright").arg("test")` shell that asserts the exit code plus a
sentinel line from captured stdout — the same shape as the existing
`tests/asyncify.rs` round-trip that shells out to Node.

## Test shape

```rust
// tests/asyncify-browser.rs
#[cfg(feature = "asyncify")]
#[test]
fn browser_asyncify_round_trip_chromium() {
    let Some(browser) = std::env::var("WIT_JS_BINDGEN_BROWSER").ok() else {
        eprintln!("skip: WIT_JS_BINDGEN_BROWSER not set; implement in PR 6");
        return;
    };
    if browser != "chromium" { return; }
    // 1. transpile Consumer emit with --async-fallback=asyncify against
    //    tests/fixtures/wasm/99-jspi-async-import.wasm.
    // 2. write emit + a wrapper index.html to a tempdir; the HTML
    //    imports the emit as a module, calls the same `async-double`
    //    import that tests/asyncify/run-consumer.mjs uses, and posts
    //    the sentinel back via console.log.
    // 3. shell out to `npx playwright test --project=chromium` with
    //    that tempdir as the fixture root.
    // 4. capture stdout, assert `BACKEND asyncify` and `OK 42` appear.
}
```

Four test fns, one per matrix cell (`chromium`, `firefox`, `webkit`,
`workerd`), each gated on the env var value so `cargo test --features
asyncify --test asyncify-browser` under a single browser only runs the
matching fn. The three others print skip lines and return.

## CI job structure

Sketch (`.github/workflows/browser-ci.yml`, landed as follow-up):

```yaml
name: browser-ci
on: [pull_request, push]
jobs:
  browsers:
    runs-on: ubuntu-latest
    strategy:
      matrix:
        browser: [chromium, firefox, webkit, workerd]
    steps:
      - uses: actions/checkout@v4
      - uses: actions/setup-node@v4
        with: { node-version: '22' }
      - uses: dtolnay/rust-toolchain@stable
      - run: npm ci
      - run: npx playwright install --with-deps ${{ matrix.browser }}
        if: matrix.browser != 'workerd'
      - run: npm i -g workerd
        if: matrix.browser == 'workerd'
      - env:
          WIT_JS_BINDGEN_BROWSER: ${{ matrix.browser }}
        run: cargo test --features asyncify --test asyncify-browser -- --nocapture
      - if: failure()
        uses: actions/upload-artifact@v4
        with:
          name: browser-ci-${{ matrix.browser }}-failure
          path: |
            target/tmp/asyncify-browser/**/*.mjs
            playwright-report/
            test-results/
```

Each engine runs in its own matrix cell so failures fan out cleanly;
`workerd` opts out of `playwright install` and gets its own launch path.

## Risks

- **Playwright download size.** Each browser blob is ~500 MB;
  full-matrix cold run downloads ~1.5 GB before the first test.
  Mitigate with `actions/cache` on `~/.cache/ms-playwright` keyed by
  Playwright package version.
- **WebKit ≠ Safari.** Playwright's `webkit` channel is upstream WebKit
  packaged by Microsoft, not the Safari Apple ships. Bugs specific to
  either will not cross-cover. Document the caveat; a real-Safari
  smoke test would need Sauce Labs or BrowserStack and is out of scope.
- **Workerd is not a browser.** V8 in a Workers shape; Playwright
  cannot drive it. If wiring Workerd into the same test file adds more
  than ~50 LOC, split it into a follow-up "PR 6b — Workerd runtime
  tests" and land PR 6 with the three browsers only.
- **Chromium JSPI flag churn.** JSPI on stable Chrome may need
  `--enable-experimental-webassembly-features` at process start, an
  Origin Trial token, or (post-shipping) nothing. The Chromium leg
  documents the flag in the Playwright config and re-checks each
  Chrome major bump.
- **Microtask ordering.** The Node harness's `await new Promise((r) =>
  setTimeout(r, 1))` may resolve at different queue depths across
  engines. If assertions flake, replace with an explicit
  `queueMicrotask` chain and pin the wait count.

## Sequencing

PR 6 is the last PR in the Phase B track per `docs/design-async-phase-
b.md` §Sequencing (item 6, deferred). Landing it closes Phase B.
Phase C's WASI P3 work can extend the same `WIT_JS_BINDGEN_BROWSER`
contract and the same workflow file — no new infrastructure required.

Commit split for this PR:

1. `docs(async): design for Phase B PR 6 cross-browser CI matrix` —
   this doc.
2. `test(async): PR 6 stub — asyncify-browser test skeleton behind
   WIT_JS_BINDGEN_BROWSER env var` — the four skip-stub fns so the
   file compiles under `--features asyncify` and produces `skip: ...`
   output today, ready for the follow-up PR to fill in.
