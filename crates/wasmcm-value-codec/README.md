# wasmcm-value-codec

Self-describing wire codec for `ComponentValue` argument / result
frames. Same wire format both sides of the wasmos:runtime
`v-canonical` channel speak — extracted from `wasmcm-runtime-guest`
in 2026-09 so native embedders can encode values without pulling
in the whole guest cdylib.

## Consumers

**Guest side** — the WasmCM runtime, still through the old path:

```rust
use wasmcm_runtime_guest::codec;   // re-export of wasmcm_value_codec::codec
```

**Native side** — anything embedding wasmos-runtime that needs to
lift/lower structured values through the `v-canonical` bytes arm:

- `wasmos/crates/adapter-wasmtime` — encodes result variants
  (arena walker → `Value::VCanonical(bytes)`).
- `wasmos/crates/compose-dynlink-adapter` — decodes returns
  (`decode_canonical_return` walks the frame + extracts the
  `Result::Ok(Bytes)` / `Result::Err(Record { code, message })`
  shape for `compose:dynlink/endpoint`).

## Why extract it

The codec is intrinsically host↔guest — one side encodes, the other
decodes. Keeping it in the guest cdylib meant native embedders had
to either duplicate the wire format (drift risk) or pull the whole
`wasm32-unknown-unknown` crate into a native build (won't compile).
This crate is `no_std`-friendly, has no wasm-specific deps, and
builds on any target.

## Wire format

Self-describing tagged encoding. A frame is:

```
[u32 total_bytes_including_header] [u32 count] [encoded_value * count]
```

Each `encoded_value` carries its `ComponentValue` variant tag plus
a payload; container arms (list, record, variant, tuple, option,
result, flags) inline their children recursively. Bulk-scalar
fast-path tags (e.g. `Bytes`, `F32`, `U32` arrays) avoid the
per-element tag+wrap overhead when a homogeneous list is
frequent enough on the wire to matter (see `codec.rs` for the
history behind each — WebGL vertex buffers, image router
tensors, etc.).

`wasmcm-canonical::ComponentValue` is the tree representation
both sides materialize to; the codec is the wire between them.

## Design notes

- **`unsafe_code = "allow"`.** Overrides the workspace-level deny —
  the codec does raw pointer / length arithmetic in the frame
  layout.
- **No `alloc` dep on the wire side.** `alloc::string::String` /
  `Vec` are only touched during decode; encoding writes into a
  caller-supplied `Vec<u8>`.
