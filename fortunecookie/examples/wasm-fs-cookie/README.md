# wasm-fs-cookie

End-to-end fusion demo: one WebAssembly Component that **both** exports
the FC-0004 verifier ABI **and** imports the
`fortunecookie:broker-fs/fs@0.1.0` capability interface. The guest is
authored inline at run time, signed with real Ed25519, cryptographically
verified, then executed through wasmtime with the filesystem broker
plumbed in from Rust.

The demo bridges the two crates the FortuneCookie stack currently ships
for the wasmtime layer:

| Crate                       | Purpose in this demo                                      |
|-----------------------------|-----------------------------------------------------------|
| `fc-runtime-wasmtime-v48`       | Reference for the FC-0004 verifier binding pattern.       |
| `fc-broker-fs-wasmtime`     | Wired directly — `add_to_linker` attaches the fs import.  |
| `fc-broker-fs`              | Materialises the `RestrictedDirectory` template.          |
| `fc-issuer` / `fc-verify`   | Sign + verify the envelope with real Ed25519 crypto.      |
| `fc-testing::ManifestBuilder` | Assembles the manifest from a component + role.         |

## What runs

1. A tempdir is populated with three fixtures:
   ```
   <tempdir>/allowed/greeting.txt   "FC-OK: hello from wasm-fs-cookie"
   <tempdir>/allowed/wrong.txt      "unrelated"
   <tempdir>/secret.txt             "must not be readable"
   ```
2. A **fusion component** is authored inline via WAT + `wit-component`.
   The core module:
   - imports `fortunecookie:broker-fs/fs@0.1.0` — `open-primary`,
     `restricted-directory.read-file`, and the directory's resource
     destructor;
   - imports `fortunecookie:core/context@0.1.0` — the `ctx` resource
     destructor (the FC-0004 verify export takes a `borrow<ctx>` the
     canonical ABI hands off for the guest to drop);
   - exports `fortunecookie:core/verify@0.1.0#verify`.

   Inside `verify`, the guest calls `open-primary`, then
   `read-file("greeting.txt")`, checks the returned bytes begin with the
   ASCII sentinel `FC-OK`, and returns `Decision::Allow` iff they do.
   Any read failure — or a mismatched prefix — falls through to
   `Decision::Deny` with an empty reason.
3. The manifest embeds the component under the `Verify` role, then the
   demo signs it with a fixed Ed25519 seed and verifies it with real
   crypto (FC-0005 Phases 1..5).
4. **Register the broker in a `BrokerRegistry`.** Per FC-0015
   § Migration path, a real embedder wires its filesystem broker up
   at start-up: materialise the primary `RestrictedDirectory`, wrap
   it in an `Arc`, register it under `WASI_FILESYSTEM_TYPES`, and
   thread the resulting `Arc<BrokerRegistry>` into downstream code.
   This demo does the same: it constructs the registry from the
   good grant, prints `known_interfaces()`, and drives
   `registry.get_or_error(&wasi_filesystem_types)` — the shape the
   runtime's hot path uses to discover the concrete broker for an
   `EffectiveGrant`'s interface. The demo also shows the negative
   case (`wasi:http/types@0.2.6`), which surfaces as a structured
   `RegistryError::UnknownInterface { requested, known }` naming
   the missing interface and the currently-registered set.
5. **Run 1 — good grant.** An `EffectiveGrant` for
   `wasi:filesystem/types@0.2.6` anchored at `<tempdir>/allowed`, with
   operations `{read, stat, list}`, is materialised into a
   `RestrictedDirectory` and inserted into a `FilesystemBrokerHost`. The
   demo drives wasmtime directly: build an `Engine`, compile the
   component, build a `Linker<FusionHost>`, attach **both** binding
   sets — the FC-0004 verifier bindings and the fs bindings — to the
   same linker, instantiate, and call `verify`. The guest reads
   `greeting.txt`, sees the `FC-OK` prefix, and returns
   `Decision::Allow`. The `RestrictedDirectory` value fed to the host
   is cloned off the `Arc<RestrictedDirectory>` that was registered
   in step 4, so the registry-registered broker and the one driving
   the run are pointer-identical.
6. **Run 2 — broken grant.** The same component bytes are re-run
   against the same tempdir, but the grant is now `{stat}` only. The
   guest's `read-file` call surfaces `fs-error::not-authorised("read")`,
   the sentinel check is skipped, and the guest returns
   `Decision::Deny` with empty `code` / `message`.

## Why not `WasmtimeExecutor::execute`?

`fc-runtime-wasmtime-v48`'s `WasmtimeExecutor` does not yet expose a
per-`Store` hook for FC-0010 capability-broker composition. Wiring the
`fortunecookie:broker-fs/fs` import requires calling
`fc_broker_fs_wasmtime::add_to_linker` on the same
`wasmtime::component::Linker` the verifier world is linked into, and
`WasmtimeExecutor` owns that linker internally. A future revision that
accepted a `Fn(&mut Linker<T>)` broker-composition callback would let
this example collapse down to a few lines against `execute()`. Until
then it drives wasmtime directly.

## The linker calls that make it work

The heart of the demo is a single wasmtime `Linker<FusionHost>` with
**two** binding sets attached before instantiation:

```rust
// FC-0004 verifier world — types + context + verify export.
bindings::Verifier::add_to_linker::<_, wasmtime::component::HasSelf<_>>(
    &mut linker,
    |s| s,
)?;

// FC-0010 filesystem broker — open-primary + restricted-directory.*.
fc_broker_fs_wasmtime::add_to_linker(&mut linker)?;
```

The linker keys registrations by interface / resource name so the two
crates coexist without a name collision. The bindgen-generated
`Verifier::instantiate` then resolves the fs imports declared on the
component even though `fs` is not part of the verifier world — wasmtime
matches imports by name, so the fs registration is consumed at
instantiation time.

## The hybrid WIT world

The task description permits shipping a hybrid scaffold — one WIT world
that verbatim-merges the FC-0004 verifier world and the fs-broker world
— rather than embedding two separate worlds. That is exactly what this
demo does. The wrapping pipeline pushes three WIT packages into a
single `wit_parser::Resolve`:

1. `fortunecookie:core@0.1.0`      — types + context + verify.
2. `fortunecookie:broker-fs@0.1.0` — the fs interface.
3. `fortunecookie:fusion@0.1.0`    — a `world fusion` that imports
   `fortunecookie:core/{types, context}` and `fortunecookie:broker-fs/fs`
   and exports `fortunecookie:core/verify`.

`select_world(&[fusion_pkg], Some("fusion"))` picks the fusion world
and `embed_component_metadata` writes the corresponding metadata into
the core module. The bindgen call on the Rust side, by contrast, targets
only the verifier world sourced from `wit/` — a subset of the fusion
world sufficient for bindgen to generate host bindings. The fs
imports the guest also uses come in through
`fc_broker_fs_wasmtime::add_to_linker`, not through the local bindgen.

## Determinism

The Ed25519 seed, the manifest timestamps, the fixture bytes, and the
component-name string are all fixed. The component bytes, cookie id,
and envelope bytes are byte-stable across runs given a fixed
`wit-component` + `wat` version pair; only the `tempdir =` line varies
between runs (the temp path is random and is not signed over).
