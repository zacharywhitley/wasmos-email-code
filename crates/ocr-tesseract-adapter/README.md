# ocr-tesseract-adapter

Semantic-component-shaped adapter that exports `tegmentum:ai/ocr` and
delegates the real OCR work to `tesseract:ocr/run` from the sibling
`~/git/tesseract-wasm/` repo.

## What it does

Three things, and only these three:

1. **Language resolution + byte-loading.** Reads
   `recognize-options.language` (defaults to `"eng"`) and calls
   `tegmentum:ocr-model-provider/ocr-model-provider.load(name)` for
   the traineddata bytes. The provider on the other side of the
   composition boundary decides where those bytes come from — an
   embedded blob (the reference `crates/ocr-model-provider-static/`),
   a wasi-filesystem lookup, an HTTP fetch, a WasmOS
   artifact-service handle, ...

2. **Options translation.** Builds a `tesseract:ocr/run.run-options`
   from the caller's `recognize-options` (defaults documented in
   `wit/ocr.wit`), converts `psm` / `oem` / `region-level` enums
   between the two ordinal-identical vocabularies, then calls
   `tesseract:ocr/run.run(traineddata, image.data, lang, oem, psm,
   opts)`.

3. **Result marshaling.** Fans the returned `run-result` into
   `recognized-text` (regions / hOCR / TSV pass through unchanged),
   and maps `tesseract:ocr/run.error` variants onto
   `tegmentum:ai/ocr.ocr-error` variants:
   `invalid-traineddata → model-unavailable`,
   `init-failed → recognize-failed`,
   `no-image → invalid-input`,
   `decode-failed → invalid-input` (or `unsupported-format` when the
   composed artifact does not carry the codec the format needs),
   `recognize-failed → recognize-failed`,
   `invalid-argument → unsupported`,
   `internal → recognize-failed`.

Not-goals: image decoding (Leptonica does that inside the tesseract
component via the plugged codecs), preprocessing (Tesseract handles
its own binarisation), model-file caching (the provider decides,
not the adapter), any custom `set-variable` engine knobs (those live
on the resource-based `tesseract:ocr/session` interface and do not
cross this seam).

## What it does not do

- Bundle traineddata. Byte-loading is a provider-seam concern
  (`tegmentum:ocr-model-provider`). The reference static provider
  bundles `eng.traineddata`; production deploys plug in a real
  provider.

- Decode images. Composition-time, `tesseract.wasm` gets plugged with
  libpng-wasm / libjpeg-turbo-wasm / libtiff-wasm, and Leptonica's
  `pixReadMem` inside the tesseract component picks the right codec.

- Run recognition. That is Tesseract's job, in the tesseract
  component built from the sibling repo.

## Composition

See `scripts/compose-ocr.sh`. The recipe:

```
wac plug ocr_tesseract_adapter.wasm \
    --plug ~/git/tesseract-wasm/dist/tesseract.wasm \
    --plug ~/git/libpng-wasm/build/bin/libpng.wasm \
    --plug ~/git/libjpeg-turbo-wasm/build/bin/libjpeg.wasm \
    --plug ~/git/libtiff-wasm/build/bin/libtiff.wasm \
    --plug ocr_model_provider_static.wasm \
    -o dist/ocr.tesseract.wasm
```

Produces `dist/ocr.tesseract.wasm` with only `wasi:*` imports left
and `tegmentum:ai/ocr@0.1.0` exported.
