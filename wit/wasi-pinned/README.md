# Pinned wasi:* WIT snapshots

Fixed-point WIT definitions the `@wasmos/wasi-browser-*` Rust
components (Phase 2) build against.  Pinning here means upstream
WASI drift does not break a built component's ABI.

## Layout

```
wasmos/wit/wasi-pinned/
└── 0.2.12/
    ├── deps/
    │   ├── wasi-cli/
    │   ├── wasi-clocks/
    │   ├── wasi-filesystem/
    │   ├── wasi-http/
    │   ├── wasi-io/
    │   ├── wasi-random/
    │   └── wasi-sockets/
    └── world.wit     — pinning anchor; imports every interface
                        we commit to covering
```

A Rust component building against @0.2.12 points its `wit`
directory config at this folder.  WIT files are byte-identical to
cognition's `wit/deps/wasi-*` as of 2026-10-01 (which itself tracks
WebAssembly/wasi upstream @0.2.12).

## Validation

```bash
wasm-tools component wit wasmos/wit/wasi-pinned/0.2.12/
```

Resolves and prints the pinned anchor world + every imported
interface.  Exit code zero on success.

## @0.2.3 (not yet pinned)

The composed `.adopt.wasm` artifacts cognition serves today
(classify, embed, embed-e5, gliner) import wasi:cli/terminal-*
at @0.2.3 but nothing else — their inner wasi:* is collapsed into
`wasip2:host/primitives` by the wasi-rs shim.  So @0.2.3 pinning
is only needed when:

- Phase 3 promotes those artifacts off the shim and they start
  importing wasi:*@0.2.3 directly, OR
- A workload surfaces that was built against an older toolchain
  pin.

When needed:

```bash
# Fetch upstream @0.2.3 WIT from the WebAssembly/wasi release tree,
# or extract from a known-good .adopt.wasm:
wasm-tools component wit \
    /path/to/some.adopt.wasm \
    --wit-version 0.2.3 \
    > /tmp/extracted-0.2.3.wit
```

Then split into per-package `deps/wasi-*/` dirs mirroring the
0.2.12 layout.

## Why pin at this exact version point

- cognition's native-shape artifacts (`detect.composed.wasm`,
  `segment.composed.wasm`, `ocr-pipeline-ort.wasm`) all import
  at `@0.2.12`.
- Pinned @0.2.12 is forward-compatible with later 0.2.x within
  the stability promise WASI makes.  Future @0.2.13, @0.2.14 bumps
  can land as sibling snapshots; one Rust component covers the
  range by `use`ing whichever snapshot its build points at.
- The `wasmos:wasi-pin-*` world name is a package namespace that
  will never collide with upstream wasi:* — it serves only to anchor
  the WIT resolver and never gets imported by anything.

## Non-goals

- These are **not** the authoritative source of wasi WIT.  Upstream
  is `WebAssembly/wasi` on GitHub.
- No WIT edits.  If upstream changes, re-sync; do not fork.
