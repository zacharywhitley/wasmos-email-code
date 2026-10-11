# browser:webgpu — vendored WIT from `tegmentum/browser-wit`

The interface definition for `browser:webgpu@0.8.0` — the cross-browser
WebGPU capability the tegmentum org shares across consumers (VTK's
`Rendering/WebGPU`; cognition's TVM inference stack from M15 onward).

Cognition **vendors** this WIT rather than authoring its own — see
[`docs/milestone-15-plan.md`](../../docs/milestone-15-plan.md) for the
migration that retired the compute-only `host:webgpu@0.1.0` interface
in favor of this shared surface. There should not be two WebGPU WITs
in the org.

## Source of truth

- Repo: [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit)
- Pinned commit: `4570a82e27dee6570b7718fe59b76c4c78b55490`
- Interface version: `browser:webgpu@0.8.0` (v0.8 polish batch —
  features/limits at device creation, `adapter.info()`,
  `queue.on-submitted-work-done`, present-mode, compressed formats).
- Vendored at: 2026-08-08 (Milestone 15.1).

The pin is documentation of the exact source. Bumps land as a fresh
byte-copy of the pinned file, a SHA update in this README, and a
milestone-plan or completion-doc note recording the reason. Never
track HEAD.

## Ownership split

This directory ships **the WIT and nothing else** (mirrors the
`host-onnx-runtime` and `host-tvm-runtime` neutral-package pattern).
The runtime implementation is provided host-side:

- **cognition** — provides the JS host implementation at
  [`web/src/adopt/webgpu-host-impl.js`](../../web/src/adopt/webgpu-host-impl.js),
  wired into the composed pipeline via `web/src/adopt/speech.js::makeWebGpuRuntimeRouter`.
- **browser-wit** — is the authoritative WIT source, versioned there,
  bumped there. Cognition consumes; it does not author.

## Layout

```
wit-packages/
  browser-webgpu/
    wit/
      webgpu.wit   — the vendored package definition (byte-copy of
                     browser-wit's webgpu.wit at the pinned SHA above)
    README.md      — this file
```

Cognition's `wit/deps/browser-webgpu/webgpu.wit` is a symlink to the
file above so cargo-component path-deps and the
`crates/tvm-runtime-component` build resolve the interface through the
existing `wit/deps/` walk (matches `host-onnx-runtime` / `host-tvm-runtime`).

## Positioning inside ADR-0004

`browser:webgpu` is a Layer-1 primitive — the WebGPU accelerator
inside `tvm-runtime-component` imports it, and the composed pipeline
satisfies it JS-side under wac-plug composition. Compute is the only
sub-surface cognition exercises; the `gpu` interface's render/canvas/
texture/sampler methods are imported (single-world discipline) but
never called on the cognition path. See M15 §1 non-goals and §4 15.1
for the "full import, stubbed render" rationale.
