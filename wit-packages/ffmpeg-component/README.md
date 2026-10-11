# ffmpeg:component — vendored WIT package

The interface definition for `ffmpeg:component@0.1.0` — the WIT surface
that `~/git/ffmpeg-wasm/`'s `ffmpeg-component.wasm` exports. Five
interfaces:

- **`types`** — shared building blocks (`rational`, `metadata-entry`,
  `stream-disposition`, `stream-type`, `log-level`) used across the
  other interfaces.
- **`ffmpeg`** — primary job-runner verbs (`run`, `run-job`, `probe`)
  plus the transcode-job / job-result / error variants that live
  with them.
- **`media`** — media input/output descriptors, codec-spec,
  stream-mapping.
- **`codec`** — codec discovery + info.
- **`filter`** — filtergraph parse + filter discovery.
- **`progress`** — progress info + cancellation resource.

The top-level world is `ffmpeg-component` (renamed from the historical
`ffmpeg` to avoid the short-name collision with `interface ffmpeg`).

## Ownership split

**Source of truth**: `~/git/ffmpeg-wasm/wit/ffmpeg.wit`. Cognition
vendors a copy here so its `wit/world.wit` can declare the
`ffmpeg-encoder-adapter` world (which `import`s
`ffmpeg:component/ffmpeg`) without needing the ffmpeg-wasm checkout
present. Same pattern `wit-packages/host-onnx-runtime/`,
`wit-packages/host-tvm-runtime/`, and `wit-packages/tesseract-ocr/`
follow — the WIT is neutral, the runtime lives elsewhere.

Do not edit the vendored copy in place — refresh it from upstream when
`ffmpeg-wasm` bumps the interface:

```sh
cp ~/git/ffmpeg-wasm/wit/ffmpeg.wit \
   wit-packages/ffmpeg-component/wit/ffmpeg.wit
cp ~/git/ffmpeg-wasm/wit/ffmpeg.wit \
   wit/deps/ffmpeg-component/ffmpeg.wit
```

Any interface change is a breaking-semver event; bump both sides
together and update the version pin in `wit/world.wit`.

## Consumer

Cognition's `ffmpeg-encoder-adapter` component (planned; see
`docs/cognition-audio-wasm-migration.md` Phase 2 Steps 2–6) imports
this WIT and exports `tegmentum:ai/encode-audio`. The composition
(`scripts/compose-encode-audio.sh`, planned) plugs
`ffmpeg_component.wasm` + `ffmpeg_encoder_adapter.wasm` into one
artifact whose only remaining imports are transitive `wasi:*`.

## Layout

```
wit-packages/
  ffmpeg-component/
    README.md
    wit/
      ffmpeg.wit   — the package definition (mirror of upstream)
```
