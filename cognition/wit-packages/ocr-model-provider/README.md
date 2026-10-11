# tegmentum:ocr-model-provider — neutral WIT package

The interface definition for `tegmentum:ocr-model-provider@0.1.0` —
the byte-source seam for OCR model bundles (Tesseract `.traineddata`
files, principally). Layer-2 provider seam sibling to
`tegmentum:ai/inference`, `hf:tokenizers/tokenizer-interface`, and
`tegmentum:inflect/phonemizer` — same discipline in every case: the
semantic component asks by name; the provider owns resolution and
byte-loading; portable primitives cross the seam.

## Ownership split (per `docs/wasmos-integration-plan.md` §5, Q1)

This directory ships **the WIT and nothing else**. Two consumers
exist in cognition today:

- **`crates/ocr-tesseract-adapter/`** — the wasm-side importer that
  hands the returned bytes straight to `tesseract:ocr/run` as the
  `traineddata` argument. Depends on the interface through a
  crate-local `wit/deps/tegmentum-ocr-model-provider/` symlink.

- **`crates/ocr-model-provider-static/`** — the first (and today
  only) reference provider that satisfies this seam. Serves a
  build-time-embedded `eng.traineddata` blob and errors for every
  other name. Deliberately minimal — production deploys plug in a
  wasi-filesystem-backed or CDN-backed provider that speaks the
  same interface.

## Layout

```
wit-packages/
  ocr-model-provider/
    wit/
      ocr-model-provider.wit   — the package definition (source of truth)
    README.md                  — this file
```

## Positioning inside ADR-0004

`tegmentum:ocr-model-provider` is a Layer-2 provider seam. Layer-2 is
the "shared vocabulary between semantic components and their
providers" tier — no assumption about the underlying execution model
(unlike `host:onnx-runtime`, which mirrors ORT's C API and is
Layer-1). Passing raw `list<u8>` back rather than a resource handle
is a deliberate portability choice while wasmos:runtime does not
carry resource handles across its portable JS/adapter surface — same
constraint that drove `tesseract:ocr/run` to exist as a primitive-
typed sibling of the resource-based `tesseract:ocr/session`. Growing
this to a resource-based handle is future work when the runtime
supports it.

## Naming note

The plan text used `tegmentum:ai/ocr-model-provider`. This directory
instead ships `tegmentum:ocr-model-provider` (distinct package)
because the layered-vendoring pattern under `wit-packages/` requires
one package per directory (the same discipline `host:onnx-runtime`
and `hf:tokenizers` follow). The `tegmentum:ai/ocr` semantic seam
stays where the other application-facing interfaces live —
`wit/ocr.wit` — under `package tegmentum:ai;`.
