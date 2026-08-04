# Multi-backend preopens

The `zerofs` CLI can register N wasi preopens, each backed by a different
`Backend` variant, so a single wasm guest instance can see (for example) a
read/write LSM-backed root plus a read-only mirror of a public S3 bucket at
another mount path.

This is "Option A" from the multi-backend design discussion: each backend is
a native Rust type -- either directly `impl ObjectStore` (for the read-only
S3 variant) or a config pointing at ZeroFS's LSM guest -- and the CLI's
`--preopen` flag chooses which backends are wired in and where they mount.

## The `Backend` enum

`zerofs_host::backends::Backend` (re-exported at the crate root) is the
central abstraction:

```rust
pub enum Backend {
    /// The existing zerofs LSM-over-object-store backend.
    Zerofs {
        object_store: Arc<dyn ObjectStore>,
    },
    /// Read-only mirror of an object_store prefix. Writes trap.
    ReadOnlyObjectStore {
        object_store: Arc<WriteTrappingObjectStore>,
        prefix: Option<object_store::path::Path>,
    },
}

impl Backend {
    pub fn register(&self, builder: &mut WasiCtxBuilder, mount_path: &str) -> Result<()>;
    pub fn object_store(&self) -> Arc<dyn ObjectStore>;
    pub fn kind_str(&self) -> &'static str;
}
```

`register(builder, mount_path)` is where each variant materializes as a
wasi preopen. What "materialization" means differs per variant:

| Variant | How the preopen surfaces to the guest |
| --- | --- |
| `Zerofs` | The zerofs guest cdylib EXPORTS `wasi:filesystem/preopens` itself (see `guest/wit/world.wit`). `register` is therefore a no-op on `WasiCtxBuilder` -- the wiring is: put the `object_store` in `HostState`, run the guest, and it serves the preopen. |
| `ReadOnlyObjectStore` | **Currently deferred (TODO).** The `WriteTrappingObjectStore` wrapper is done and unit-tested; it rejects every write op with `object_store::Error::NotSupported` and forwards reads. The remaining piece is exposing a *wasi:filesystem* preopen backed by that store -- see the "How to add a new variant" section below. |

Under this shape, "add a new backend" is purely additive: a new enum variant
plus a `register` arm. The rest of the host (linker, HostState, engine
build) is untouched.

## CLI: `--preopen`

```
zerofs [--preopen <SPEC>]... [--preopen-name <MOUNT>] <subcommand> ...
```

`SPEC` is `<kind>:<mount>:<uri>`:

- `<kind>` -- one of `zerofs`, `s3ro` (also accepts `s3-ro`, `readonly`).
- `<mount>` -- the guest-visible mount path (e.g. `/mnt/z`). Used by
  `--preopen-name` to disambiguate which mount the subcommand drives.
- `<uri>` -- an `object_store::parse_url`-compatible URL. Colons in the URL
  are preserved (parsing uses `splitn(3, ':')`), so
  `s3://bucket/some/prefix` works.

Examples:

```
# Two backends, one RW, one RO:
zerofs \
  --preopen zerofs:/mnt/z:memory:/// \
  --preopen s3ro:/mnt/ro:s3://public-bucket/data \
  demo target/wasm32-wasip2/debug/guest.wasm

# Pick which mount demo/bench drives when several are registered:
zerofs \
  --preopen zerofs:/mnt/a:memory:/// \
  --preopen zerofs:/mnt/b:memory:/// \
  --preopen-name /mnt/b \
  bench target/wasm32-wasip2/debug/guest.wasm
```

If `--preopen` is omitted, the CLI falls back to a single `Zerofs` preopen
at `/`, backed by `ObjectStoreConfig::from_env()` -- the same historical
`ZEROFS_S3_*` / `AWS_*` / `ZEROFS_SIM_LATENCY_MS` surface. Existing
invocations that predate this landing keep working unchanged.

## `WriteTrappingObjectStore`

The read-only enforcement layer. It's a newtype over `Arc<dyn ObjectStore>`
that:

- Forwards `get_opts`, `list`, `list_with_delimiter` verbatim to the inner
  store.
- Returns `object_store::Error::NotSupported` on `put_opts`,
  `put_multipart_opts`, `copy_opts`, `rename_opts`, and `delete_stream`
  (which is what `ObjectStoreExt::delete` bottoms out on).

Because enforcement lives at the `ObjectStore` trait boundary, any caller
that only holds an `Arc<dyn ObjectStore>` inherits the read-only guarantee
for free -- there's no "checked at the top, unchecked below" gap.

## How to add a new variant

1. Add a new `Backend::<Kind>` variant with whatever fields your backend
   needs.
2. In `Backend::register`, add a match arm that installs the preopen into
   `WasiCtxBuilder` (or records what's needed for a downstream wiring step,
   as `Zerofs` does).
3. Add a `PreopenKind::<Kind>` variant and hook it into the
   `FromStr for PreopenKind` match plus `PreopenSpec::build`.
4. Extend this doc's variant table.

For a new variant that hangs off `object_store::parse_url` (like `s3ro`),
`PreopenSpec::build` gets the store handle "for free" -- just wrap it in
whatever adapter the new variant needs. For a variant with a fundamentally
different URI shape (say, `opfs:/handle`), extend `PreopenSpec::build`'s
match.

## Wiring a `ReadOnlyObjectStore` as a real preopen

Materializing an arbitrary `ObjectStore` as a working `wasi:filesystem`
preopen without a wasm-guest is genuinely non-trivial -- it means either:

**(a)** A native `impl wasi:filesystem` in Rust that dispatches to the
wrapped `ObjectStore`. The full wasi:filesystem surface (descriptors,
directory streams, seek, symlinks, metadata, `open-at` flag matrix,
`path-flags`) is substantial. Doable, but a landing on its own scale.

**(b)** A variant of the existing zerofs guest with a "read-only" marker
that returns `EROFS` on every write op. Requires modifying the guest cdylib
-- explicitly out of scope for the multi-backend host-side landing.

Either path can slot in without changing the `Backend` enum's shape; the
enum + CLI wiring is the abstraction commitment. The current
`Backend::ReadOnlyObjectStore::register` returns a diagnostic error naming
the two options above; that's the seam to fill in next.
