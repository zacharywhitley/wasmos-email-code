# wasm-cookie

An end-to-end demo of the FortuneCookie stack that runs **real WebAssembly
Components** through the `fc-runtime-wasmtime-v48` executor. The sibling
`hello-cookie`, `delegated-cookie`, and `audit-cookie` examples exercise
Phase 6 through `fc-runtime`'s native (closure) executor; this example
closes the gap by driving three actual `.wasm` components — Allow, Deny,
and Trap — through the FC-0004 `verifier` world.

```
WAT ── wit-component ──► component bytes ──► ManifestBuilder ──► fc-issuer ──► .fc bytes
                                                                                    │
                                                                                    ▼
                                                            fc-verify ── fc-runtime-wasmtime-v48
```

Normative context:

- [`spec/FC-0004-standard-wit-interfaces.md`](../../spec/FC-0004-standard-wit-interfaces.md)
  — the WIT world the guests target (`verifier`, `ctx`, `verify`).
- [`spec/FC-0005-runtime-lifecycle.md`](../../spec/FC-0005-runtime-lifecycle.md)
  — the pipeline every step follows (Phase 6 is where wasmtime enters).

## Run it

```sh
cd examples/wasm-cookie
cargo run
```

The example lives outside the `runtime/` workspace on purpose (so the
`crates/*` glob does not pick it up) and depends on the reference crates
by `path`. No network access, no test vectors — every byte in the demo,
including the component bytes, is built in-memory from deterministic
fixtures at run time.

## What each step does

The binary prints one heading per step; numbers below match the console
output.

Every step follows the same pipeline:

1. Author a core WebAssembly module in WAT.
2. Wrap it into a Component-Model component via
   `wit_component::embed_component_metadata` + `ComponentEncoder`. The
   `verifier` world declared in this file's `EMBED_WIT` matches the
   local FC-0004 WIT copy under
   [`runtime/crates/fc-runtime-wasmtime-v48/wit/`](../../runtime/crates/fc-runtime-wasmtime-v48/wit/),
   so the encoder's world-selection matches the runtime's linker
   world-selection exactly.
3. Build a manifest with `fc_testing::ManifestBuilder`. One `Verify`
   component; `issued = 0`, `expires` in the year 2100.
4. Sign with `fc_signer_software::Ed25519Signer::from_seed` — a genuine
   RFC 8032 Ed25519 signer built from a fixed 32-byte seed.
5. Verify with `fc_verify::Verifier::builder().trusted_signer_key(...)`
   — the keyed-trust path runs the RFC 9052 §4.4 `Sig_structure`
   reconstruction and calls into `fc-signature` for the actual crypto.
6. Execute Phase 6 through `fc_runtime_wasmtime_v48::WasmtimeExecutor`.

### 1. Allow guest

The core module writes discriminant `0` at offset 64 in linear memory
and returns that pointer from `verify`. The canonical ABI reads the byte
as the `Decision::Allow` variant. `RuntimeResult::decision` aggregates
to `Decision::Allow`. The demo asserts that.

### 2. Deny guest

The core module writes discriminant `1` and returns the pointer. The
`deny-reason` payload — two strings, each lowered as an (i32 ptr, i32
len) pair — sits at offsets 4..24. The WAT deliberately leaves those
sixteen bytes at their default `0`, which the executor lifts as
`DenyReason { code: "", message: "" }`. The demo asserts the empty-string
shape and notes it in the transcript.

A production guest would allocate a `code` string via `cabi_realloc`,
write the bytes into linear memory, and stash the resulting pointer /
length into offsets 4/8, and similarly for `message` at 12/16. That
extra machinery is orthogonal to the FC-0004 shape this demo is
exercising, so the WAT keeps the payload area zeroed. The empty-string
lift path *is* exercised — `wit_context::HostCtx` in
`fc-runtime-wasmtime-v48` walks two-string records for every deny, and the
demo confirms the code path lifts them cleanly.

### 3. Trap guest

The core module's `verify` function executes `unreachable`, which
wasmtime raises as a core trap. The executor catches it, downcasts the
`wasmtime::Error` to `wasmtime::Trap`, and surfaces
[`fc_runtime_wasmtime_v48::WasmtimeExecutorError::Trap`]. The demo prints the
error's variant name and its `Display` rendering, then asserts the
variant name is `"Trap"`.

## Determinism

Given a fixed `wit-component` version (`0.251`), a fixed `wat` version
(`1.x`), and the fixed inputs in `src/main.rs`, the transcript is
byte-stable across runs:

- `wat::parse_str` is deterministic — the same WAT source produces the
  same core module bytes.
- `wit_component::embed_component_metadata` + `ComponentEncoder` are
  deterministic — the same module bytes and the same WIT world produce
  the same component bytes.
- `fc-artifact::component_id` is `SHA-256` of those component bytes;
  same input, same id.
- `fc-testing::ManifestBuilder` fills fields deterministically, and
  `Manifest::write` canonicalises to CBOR — same manifest fields, same
  cookie id.
- `fc-signer-software::Ed25519Signer::from_seed` derives its private
  key from the seed by SHA-512 + RFC 8032 clamping, and RFC 8032
  signatures are deterministic (no per-signature randomness). Same
  seed + same `Sig_structure` bytes → same 64-byte signature → same
  envelope bytes.

A `wit-component` release that changes the encoder output layout —
for example, reordering custom sections or bumping the producers record
— will shift both the component-id and the cookie-id (they are hashes
of the encoded bytes). Pinning the version in `Cargo.toml` keeps the
transcript stable within a series.

## Caveats

- **`fc-runtime-wasmtime-v48` only implements the `Verify` role.** A
  manifest with `Produce` / `Authorize` / `Explain` components would
  fail fast with `WasmtimeExecutorError::UnsupportedRole`. This demo
  only ships `Verify` components.
- **The FC-0004 verifier world used is a subset.** The `EMBED_WIT` in
  this file mirrors the runtime's local `wit/` copy — no
  `wasi:random`, no `wasi:clocks`, no `wasi:filesystem`, no evidence
  or authz interfaces. That is on purpose: the guests are simple, and
  the demo is a smoke test of the FC-0004 ABI end-to-end, not a full
  authorization workload.
- **`ctx.log` is a sink.** Any severity/message the guests emit is
  discarded by the scaffold. A follow-on pass will route these through
  `fc-audit`.
- **No CPU / memory limits.** The scaffold does not install a
  `wasmtime::ResourceLimiter` or gas metering. The `unreachable`
  in the trap guest returns immediately; a long-running guest would
  loop indefinitely today.
- **`now` is a fixture, not a wall clock.** Every timing check uses
  `NOW = 1_800_000_000` (Jan 2027) so the transcript is stable.

## Not exercised

- No delegation chains — see `delegated-cookie` for that.
- No audit log — see `audit-cookie` for that.
- No broker capability materialisation (FC-0010) — the guests do not
  request typed host resources; they only read the FC-0004 `ctx`
  attributes and the discriminant they lower into the return area.
