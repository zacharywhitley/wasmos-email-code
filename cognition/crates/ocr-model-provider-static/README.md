# ocr-model-provider-static

Reference implementation of `tegmentum:ocr-model-provider/ocr-model-provider`.
Serves a build-time-embedded `eng.traineddata` blob for `name = "eng"`
and returns `not-found` for every other name.

## Why this exists

To let `dist/ocr.tesseract.wasm` (built by `scripts/compose-ocr.sh`)
compose to a self-contained artifact for smoke testing. Production
deploys plug in a real provider (wasi-filesystem-backed reading
`.traineddata` files off a mount, CDN-backed fetching them lazily,
WasmOS-artifact-service-backed reading from a content-addressed
store, ...) that speaks the same interface — the adapter and the
semantic seam do not change.

## Where the bytes come from

`build.rs` looks for `eng.traineddata` in the sibling tesseract-wasm
repo's fixture directory:

```
~/git/tesseract-wasm/test/fixtures/tessdata/eng.traineddata
```

- **File present** — embedded via `include_bytes!` into the produced
  wasm; `load("eng")` returns the bytes.
- **File absent** — the crate still builds; `ENG` is an empty slice;
  `load("eng")` returns `read-failed("eng.traineddata not staged...")`
  so the compose-side plumbing can be exercised before the fixture is
  fetched.

The sibling `tesseract-wasm` repo's fixture fetch script downloads
`eng.traineddata` from the pinned `tessdata_fast` release; see
`~/git/tesseract-wasm/scripts/fetch-fixtures.sh` and
`~/git/tesseract-wasm/test/fixtures/tessdata/SOURCES.txt` for the
pinning discipline (trust-on-first-use SHA256, GitHub-hosted).

The build.rs looks up the file via `$HOME` at build time. Overriding
the path with `OCR_MODEL_PROVIDER_STATIC_ENG_PATH=/abs/path/to/eng.traineddata`
skips the sibling-repo lookup — useful when the file is being staged
somewhere non-standard for CI.
