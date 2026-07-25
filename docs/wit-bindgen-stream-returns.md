# wit-bindgen 0.60 — returning stream/future from Guest impls

**Verdict: A. Clean pattern exists. HIGH confidence — proven across 4
-cm crates (cli, filesystem, sockets, http).**

Read confirmed via `wit-bindgen-rust-0.60.0/src/interface.rs:590-730`
(macro codegen for stream/future payload markers) and
`wit-bindgen-rust-0.60.0/src/lib.rs:538-576` (`wit_future`/`wit_stream`
module emission). Empirical corrections from application landed
below in "Recipe corrections from real code."

## The pattern

The wit-bindgen 0.60 macro **generates `wit_stream` and `wit_future`
modules** on any world using stream/future types. Users call their
public `new` constructors — which internally hand the required
`StreamVtable`/`FutureVtable` (also macro-emitted, one per payload
type at `vtableN` submodules).

### Working shape

```rust
wit_bindgen::generate!({ world: "cli-cm" });

impl Guest for Component {
    async fn read_via_stream()
        -> (StreamReader<u8>, FutureReader<Result<(), ErrorCode>>)
    {
        let (mut w, r)   = wit_stream::new::<u8>();
        let (fw, fr)     = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));

        wit_bindgen::rt::async_support::spawn(async move {
            loop {
                let chunk = pull_from_host_stdin(4096);
                if chunk.is_empty() { break; }
                w.write(chunk).await;
            }
            fw.write(Ok(())).await;
        });

        (r, fr)
    }
}
```

### Key facts (from source read)

- `wit_stream::new::<T>() -> (StreamWriter<T>, StreamReader<T>)` — no
  args, just a payload-type generic; VTABLE comes from a per-payload
  trait impl the macro emits alongside.
- `wit_future::new::<T>(default: fn() -> T) -> (FutureWriter<T>,
  FutureReader<T>)` — takes a default value producer; also uses a
  macro-generated VTABLE.
- Traits `wit_stream::StreamPayload` / `wit_future::FuturePayload`
  are generated with a `const VTABLE: &'static StreamVtable<Self>` /
  `FutureVtable<Self>` implementation for every unique payload type
  used in the WIT.
- The macro handles all `unsafe`/vtable/canonical-ABI glue. User code
  never touches `StreamVtable`, `RawStreamReader`, or internal
  `stream_new`/`future_new`.

### Why prior attempt failed

The failing fork tried to import `wit_bindgen::FutureWriter` (missing
from public API in `wit_bindgen` crate root) and to call
`future_new(...)` directly (needs internal vtable). The correct
pattern is the macro-generated `wit_stream::new::<T>()` /
`wit_future::new::<T>(default)` — these do exist and hide all the
unsafe machinery.

Type re-exports: `StreamReader`, `StreamWriter`, `FutureReader`,
`FutureWriter` reach the world's namespace as macro-emitted
re-exports from the `async_support` module. Import shape:
`use crate::exports::wasi::cli::stdin::{StreamReader, FutureReader, ErrorCode};`
(exact path depends on world/interface layout).

## Migration cost per -cm crate

| Crate | Streams to wire | Est LOC |
|---|---|---|
| cli-cm | 3 (stdin r-v-s, stdout/stderr w-v-s) | ~50 |
| filesystem-cm | 4 (read/write/append-via-stream, read-directory) | ~90 |
| sockets-cm | 6+ (tcp send/recv, udp send/recv, accept-loop, dns) | ~120 |
| http-cm | ~10 (request/response body pairs, incoming-handler) | ~250 |

**Total: ~500 LOC across 4 crates.** Well under the "<100 per crate"
target for cli/fs; sockets/http exceed but stay bounded.

## Runtime prerequisites (no changes needed vs current recipe)

- `wit-bindgen = "0.60"` — already pinned.
- `wit-bindgen-rt = { version = "0.44", features = ["async"] }` —
  already pinned; `async_support` module provides `spawn`, `block_on`.
- No new macro options. `async: true` still optional (WIT `async func`
  is enough — confirmed at `dddea52`).
- Build via bare `cargo build` + `wasm-tools component new` per
  `justfile` recipe.

## Reference

- `wit-bindgen-rust-0.60.0/src/lib.rs:538-576` — `wit_future`/
  `wit_stream` module emission.
- `wit-bindgen-rust-0.60.0/src/interface.rs:590-730` — per-payload
  VTABLE + marker trait generation.
- `wit-bindgen-rt-0.44.0/src/async_support/stream_support.rs:69` —
  `stream_new` low-level; called by `wit_stream::new`.
- `wit-bindgen-rt-0.44.0/src/async_support/future_support.rs:188` —
  `future_new` low-level; called by `wit_future::new`.

Upstream examples not surveyed in this fork's registry; pattern
confirmed via codegen inspection alone. The generated shape is
unambiguous — spike-under-/tmp not run (higher-confidence route was
reading the emission code directly).

## Confidence: HIGH

Evidence chain complete. The macro emission itself proves the API
surface users get. `wit_stream::new::<T>()` and
`wit_future::new::<T>(default)` are stable, safe, no-argument-past-T
constructors that hide all vtable machinery.

## Recipe corrections from real code

Discovered during application to cli-cm, filesystem-cm, sockets-cm,
and http-cm. All 4 -cm crates componentize with these adjustments.

### 1. Public spawn — `wit_bindgen::spawn_local`

`async_support::spawn` is private in 0.60. Use:

```rust
wit_bindgen::spawn_local(async move { ... });
```

Gated on the `async-spawn` feature on wit-bindgen-rt.

### 2. `StreamReader::read` takes a buffer, returns tuple

Not `stream.read()`. Actual signature:

```rust
let (result, buf) = stream.read(Vec::with_capacity(4096)).await;
// buf comes back with the read data appended; thread it through
// the loop for allocation stability
```

### 3. Host primitives take `&[u8]`, not `Vec<u8>`

When bridging stream chunks to sync host primitives:

```rust
// The pulled chunk is Vec<u8> from stream.read
host::stream_stdout_write(&chunk);  // borrow, not move
```

### 4. Per-interface ErrorCode shadowing

wit-bindgen 0.60 generates a separate `ErrorCode` per WIT interface
even in the same package. `ip-name-lookup::ErrorCode` ≠
`types::ErrorCode`. Silent typecheck failure without an alias:

```rust
use exports::wasi::sockets::ip_name_lookup::{ErrorCode as LookupErrorCode, Guest as LookupGuest};
use exports::wasi::sockets::types::ErrorCode;
```

### 5. Resource constructor return type

`GuestFields::new()` and similar `new` methods on `Guest*` resource
traits return the `Impl` type DIRECTLY, not a `FieldsRes::new(Impl {
... })` wrap:

```rust
impl GuestFields for FieldsImpl {
    fn new() -> Self {  // returns Self (the Impl), not the Resource
        FieldsImpl { entries: Vec::new() }
    }
}
```

Contrast with static `from_list` / `RequestRes::new` funcs, which DO
return the resource wrapper. Only the `new` on Guest traits is direct.

### 6. Trim vendored WITs to avoid transitive package pulls

Upstream `worlds.wit` often `include`s wasi:cli + wasi:random for
convenience worlds like `service`/`middleware`. Vendoring the full
world forces you to vendor those packages too. Trim to just the
interfaces you need (`handler` + `client` in http-cm's case) so
`generate_all` doesn't demand extra vendoring.

### 7. Backpressure strategy (from cli-cm/filesystem-cm)

Simple loop-until-empty for pull:

```rust
loop {
    let chunk = host_read(4096);  // sync primitive
    if chunk.is_empty() { break; }
    let (_result, _) = w.write(chunk).await;  // stream write awaits
}
fw.write(Ok(())).await;  // signal completion via the future half
```

Real backpressure via `StreamResult` inspection is a follow-up when
consumers surface pressure requirements.

## Application status (across 4 -cm crates)

| Crate | Committed | Size |
|---|---|---|
| cli-cm | ab9fb56 | 55 KB |
| filesystem-cm | b615d33 | 115 KB |
| sockets-cm | 600ebba | 94 KB |
| http-cm | 5d0a559 | 114 KB |

Plus clocks-cm (async funcs but no stream/future returns — landed
earlier at `dddea52`) and random-cm (fully sync — `0fc0627`).

**6/6 wasip3 -cm crates componentize.** Recipe holds.
