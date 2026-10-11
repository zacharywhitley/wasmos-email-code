# xet-wasm integration — content-addressed model store

Cognition consumes xet-wasm's content-addressed store as its
model-delivery + caching substrate. Native side (wasi-nn-native-host)
gained the runtime plumbing; wasmos-browser side + smoke-crate
consumers land in follow-on batches.

## What xet-wasm provides

- **cognition-model / cognition-manifest** — `ModelRef` (`model://ns/name@rev`),
  `Constraints` (runtime/precision/target), `Digest` (sha256:hex),
  manifest schema with CBOR canonical form + JSON/YAML.
- **cognition-store** — filesystem-backed CAS. Layout:
  `{root}/objects/sha256/<aa>/<bb>/<hex>` + `{root}/manifests/<hash>.cbor`
  + `{root}/tmp/`.
- **cognition-resolver** — planner that composes LocalStore +
  Origins + optional Ed25519 certification gate, returns a local
  Artifact handle.
- **cognition-xet / cognition-xet-cas** — HTTP + HuggingFace origins,
  JWT exchange, xorb range fetches, LZ4/bg4-lz4 decompression.
- **cognition-certification** — Ed25519-signed compatibility records
  + trust-gate policy.
- **cognition-model-component** — wasm32-wasip2 component exporting
  `tegmentum:cognition-model-store/store@0.1.0` for guest consumption.
- **cognition-web** — OPFS-backed CAS + fetch origin for the browser
  (MV3 extension + adopt lanes).

## Native side (landed 2026-08-29)

`crates/wasi-nn-native-host/Cargo.toml` picks up path deps for
`cognition-{model,manifest,store,resolver}` (xet-wasm greenfield —
sibling repo at `~/git/xet-wasm/`).

`crates/wasi-nn-native-host/src/native.rs` gains `--cognition-cache
<PATH>`. When set:
- `mkdir -p` the cache root.
- Boot-probe `cognition_store::LocalStore::open(cache_root)` on a
  local tokio runtime — fails loud at boot rather than on first
  guest resolve.
- Preopen the cache as `/cognition-cache` (ReadWrite).
- Add `COGNITION_CACHE=/cognition-cache` to guest env — the model
  component reads this to locate its CAS root.

Downstream compose scripts that `wac plug` cognition-model-component
into a smoke consumer see the store WIT satisfied automatically.
Non-cache-aware smokes (all existing lanes) ignore the preopen; the
flag is opt-in.

Verified 2026-08-29: `target/release/wasi-nn-native-host --cognition-
cache /tmp/cognition-cache-test ...` created the CAS layout
(manifests/, objects/, tmp/) at boot and left existing lanes at
byte-identical output (26 ms inference on embed-ort-native, same
as before the flag).

## Smoke-side integration (next batch)

To make an existing smoke consumer use the store instead of raw
`std::fs::read(model_path)`:

1. Copy `~/git/xet-wasm/crates/cognition-model-component/wit/store.wit`
   into `crates/<smoke>/wit/deps/cognition-model-store/store.wit`.
2. Add import to the smoke's `world.wit`:
   `import tegmentum:cognition-model-store/store@0.1.0;`
3. Change the smoke's model-load path from
   `std::fs::read(model_path_clean)` to
   `store::resolve(model_ref, constraints)` → `artifact.read(0, size)`.
4. Add a compose-script variant that `wac plug`s
   `cognition-model-component.wasm` (built from xet-wasm) into the
   consumer alongside the wasi:nn satisfier.
5. Populate the cache with a manifest + object bytes (via
   `cognition-cert-cli` or a helper script).

The 4-piece cookbook (manifest gen, cache populate, compose, drive)
lands after we've picked a lane to convert first — probably
`wasi-nn-image-classify-smoke` because MobileNetV2 has stable public
Digest and multiple wac-plug variants (LiteRT/ORT/ExecuTorch) share
the same consumer.

## Browser side (landed 2026-08-29)

Vendored `cognition_web.js` + `cognition_web_bg.wasm` (1.1 MB) from
`~/git/xet-wasm/browser-extension/dist/` into
`web/public/runtime/`. Both SHAs registered in
`web/scripts/vendored-binaries.json` (same-build pair — bump both
together via `browser-extension/build.sh`).

Thin adopt-lane wrapper at `web/src/runtime/cognition-model-store.js`:

- `openCognitionStore(namespace, opts)` — one-shot init + open
  scoped to a namespace; caches the handle so repeat calls skip
  re-init. `opts.hfToken` / `opts.trustedKeys` opt into the HF
  fetch origin and the certification trust gate respectively.
- `registerManifest(handle, manifest)` — JS-JSON-shape manifest
  register (schema matches native `cognition-manifest`).
- `resolveModel({store, modelRef, constraints})` — returns
  `{digest, size, readAll()}` mirroring the WIT `artifact`
  resource. Keeps wasm-bindgen resource shapes out of downstream
  adopt code.
- `clearCache(handle)` — diagnostic.

The wrapper is context-agnostic (Window + WorkerGlobalScope) so
loading from the MV3 background service worker uses the same
module. Any adopt lane that wants the shared cache imports this
module and calls `openCognitionStore('lane-namespace')`.

**Adopt-lane smoke demo** at `web/public/runtime/cognition-store-demo.html`
exercises the whole loop from the browser: open → register manifest →
resolve → read bytes → clear. Uses a synthesized 51-byte blob so it
needs no remote assets. Serve `web/public/` and load
`/runtime/cognition-store-demo.html`. Click through the 4 steps; the
digest computed at register-time matches what resolve+readAll
returns.

**Downstream integration** (per-lane, follow-on): today no adopt
lane calls the store yet. To convert one:

1. Import `openCognitionStore` + `resolveModel`.
2. Register the lane's manifest at bootstrap (or lazily on first
   fetch).
3. Swap the existing `fetch(modelUrl).then(r=>r.arrayBuffer())` call
   for `resolveModel({store, modelRef}).then(a=>a.readAll())`.
4. Reference the resulting Uint8Array wherever the raw bytes went
   before.

Verification (2026-08-29): both files land at their pinned SHAs;
`web/scripts/vendored-binaries.json` still parses; `import`-side
smoke-test the wrapper deferred until a lane opts in.

## Design invariants (from xet-wasm design doc)

Four layers are kept strictly separate:

```
MODEL SEMANTICS        Cognition (ModelRef, Constraints, Digest)
ARTIFACT REPRESENTATION Xet (xorb chunks, reconstruction plans)
DISTRIBUTION/TRANSPORT WasmOS + iroh (Origin trait, HTTP/HF/CAS)
PHYSICAL STORAGE       local CAS / peer / erasure-coded / object store
```

Cognition sits at layer 1. Any code that constructs an artifact URL
or knows a chunk size is leaking into layer 2 — refactor it back
above the seam.

## Version pinning

xet-wasm is greenfield (Phases 1-3 shipped, not published). Path
deps rather than crates.io because the interface is still moving.
When xet-wasm publishes, flip to versioned deps + drop the path
segment; the API surface used from cognition
(`LocalStore::open`/`has`/`read_all`, `ModelRef`, `Digest`) is
Phase-1 stable and shouldn't churn.

## Known blockers

**Smoke-side wac-plug of `cognition-model-component` blocks on wasi
WIT version skew.** cognition's `wasi-nn-image-classify-smoke` (and
sibling consumers) import `wasi:filesystem@0.2.3`; xet-wasm's
`cognition-model-component` (via wit-bindgen 0.35's built-in wasi
WITs) imports `wasi:filesystem@0.2.9`. `wac plug` refuses the
compose because 0.2.9 imports aren't satisfied by 0.2.3 exports.

Three resolution options:

1. **Bump xet-wasm's wit-bindgen** down to a version that emits
   0.2.3-shaped imports (0.28ish era). Small blast radius,
   cross-repo change to xet-wasm.
2. **Bump cognition's smokes up** to wasi @0.2.9. Bigger blast —
   touches every smoke crate + the wasmos-host-primitives
   satisfiers they wire against.
3. **Bypass the wac-plug entirely** — use the native
   `--model model://...` resolve path added at commit `6043527`,
   which reads the CAS via cognition-store's Rust API on the host
   side. Smokes see a rewritten `--model /cognition-cache/objects/
   sha256/aa/bb/hex?encoding=<runtime>` path — no store WIT import
   needed on the smoke side. This is what cognition uses today for
   native lanes; browser lanes still hit the skew because they need
   the wasm component.

Path (3) is landed; (1) is the recommended next fix for the
browser path.

## Native flow reference

Once the cache is populated, use the CAS-backed model path directly:

```bash
# One-time cache populate (Rust binary — belt-and-suspenders on
# the CBOR schema versus the Python variant):
cargo build --release -p wasi-nn-native-host --bin cognition-populate
target/release/cognition-populate --cache-root /tmp/cognition-cache

# Any inference lane, replacing --dir + file path with --cognition-
# cache + model:// ref:
target/release/wasi-nn-native-host \
    --component target/wasm32-wasip1/release/wasi-nn-embed-ort-native-composed.wasm \
    --dir /tmp/e5-fixture-128:/fixtures \
    --cognition-cache /tmp/cognition-cache \
    --image /fixtures \
    --model "model://tegmentum/e5-small-v2@2026-08-29" \
    --model-runtime onnx \
    --runs 1
```

The same ref through `--model-runtime {onnx,tflite,pytorch}`
resolves to three distinct CAS objects and runs through three
different lanes, all producing byte-identical output.

## Certification signing

`scripts/cognition-cert-demo.sh` walks the whole
signing round-trip: keygen → cbor2json → author record → sign →
verify → json2cbor. Post-demo, the CBOR manifest in the store
carries a signed `CertificationRecord` that a resolver with a
`require_certification` trust gate would accept.

## Related docs / refs

- xet-wasm README: `~/git/xet-wasm/README.md`
- cognition-model-component: `~/git/xet-wasm/crates/cognition-model-component/README.md`
- cognition-web: `~/git/xet-wasm/crates/cognition-web/README.md`
- Store WIT: `~/git/xet-wasm/crates/cognition-model-component/wit/store.wit`
