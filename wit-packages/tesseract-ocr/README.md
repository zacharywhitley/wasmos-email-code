# tesseract:ocr — vendored WIT package

The WIT surface for `tesseract:ocr@0.1.0`, copied verbatim from
`~/git/tesseract-wasm/wit/tesseract.wit` (and its `deps/{png,jpeg,tiff}`
tree). Both exported interfaces are here — the resource-based
`session` and the primitive-typed `run` — but cognition only imports
`tesseract:ocr/run`; the `session` interface is out of reach through
the portable wasmos:runtime surface (own/borrow return handles are
not carried), which is why the base tesseract-wasm component exports
both shapes in the first place.

## Ownership split (per `docs/wasmos-integration-plan.md` §5, Q1)

This directory ships **the WIT and nothing else**. The runtime
implementation lives in `~/git/tesseract-wasm/` and produces the
`tesseract.wasm` base component that `scripts/compose-ocr.sh` plugs.

The wit file here is a **copy**, not a symlink — the sibling repo is
not guaranteed to be checked out at the same commit as cognition, and
cognition builds must not silently move under it. Refresh with:

```
cp ~/git/tesseract-wasm/wit/tesseract.wit \
   wit-packages/tesseract-ocr/wit/tesseract.wit
cp ~/git/tesseract-wasm/wit/deps/{png/png,jpeg/jpeg,tiff/tiff}.wit \
   wit-packages/tesseract-ocr/wit/deps/*/
```

## Layout

```
wit-packages/
  tesseract-ocr/
    wit/
      tesseract.wit          — the package definition (copied source)
      deps/
        png/png.wit          — png:codec@0.1.0
        jpeg/jpeg.wit        — jpeg:codec@0.1.0
        tiff/tiff.wit        — tiff:codec@0.1.0
    README.md                — this file
```

The `deps/` sub-tree exists so wit-parser walking this package can
resolve `tesseract-component`'s `import png:codec/codec@0.1.0;` (and
its jpeg/tiff siblings) — those imports come along transitively when
a downstream crate depends on `tesseract:ocr`.

## Positioning inside cognition

Consumed by `crates/ocr-tesseract-adapter/` via crate-local
`wit/deps/tesseract-ocr/` symlinks, alongside symlinks to the codec
`deps/` subtree so wit-parser resolves the full transitive graph.
The composed `dist/ocr.tesseract.wasm` (built by
`scripts/compose-ocr.sh`) `wac plug`s in `tesseract.wasm` from the
sibling repo to satisfy the `tesseract:ocr/run` import.
