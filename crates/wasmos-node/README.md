# wasmos-node

The target-agnostic WasmOS runtime bin. Wraps
[`wasmos-delivery-boot`][boot]'s provision-mode pipeline, hosts the
embedded wasm engine (wasmtime), resolves a manifest end-to-end via
the delivery layer, and emits a JSON boot summary on the console.

Born as `wasmos-nanos-node` in Phase N1 of
[ADR-0019 — WasmOS as a Nanos unikernel application][adr]. The
Nanos-specific bits (TPM probe wiring, default `/wasmos/` paths) now
live behind the `nanos-tpm` feature so the same bin serves Nanos and
future F-arc container / VM targets.

[adr]: ../../docs/adr/ADR-0019-wasmos-on-nanos.md
[boot]: ../wasmos-delivery-boot/

## What it does at N1

For every boot:

1. Reads `WASMOS_*` environment variables. Nanos passes these through
   from its Ops disk-image config; a native `cargo run` reads them
   from the invoking shell.
2. Constructs the Composed source
   (`FsCache(/wasmos/cas)` + `HttpSource(WASMOS_CAS_ORIGIN)`).
3. Runs [`wasmos_delivery_boot::run_boot`][boot]:
   fetch manifest, verify signature against the trust root, walk
   digests, resolve every digest via the Composed source, populate the
   snapshot cache.
4. Prints a single-line JSON boot summary to stdout — the Nanos
   console shows it verbatim.

### What it does not do at N1

- **No TPM at N1.** Phase N3 adds it — behind the `nanos-tpm` feature
  the boot summary carries a `tpm` field populated by the SecurityProbe
  in `wasmos-platform-nanos` (see the [TPM probe](#tpm-probe) section).
  The Nanos CRB kernel-driver work in Phase N2 has to land for a real
  probe to succeed; without it the field carries `{ "present": false,
  "health": "absent" }` so downstream tooling can still distinguish
  "probe ran + found nothing" from "probe never ran".
- **No wasmos-init instantiation.** The resolver stops at "every
  declared digest is on hand, verified". Wiring the resolved bytes
  through a live `wasmtime::Engine` and invoking `wasmos-init`'s
  bootstrap is the D1-instantiate follow-up. The [`RuntimeProvider`]
  seam is wired (`platform::nanos_runtime_provider()`) so that landing
  is a call-site edit, not an architectural change.
- **No attestation-graph binding.** Phase N4.

## TPM probe

Behind the `nanos-tpm` crate feature (on by default in
`just build-node`, off for the scaffold `cargo check` path) the
boot summary gains a `tpm` object:

```json
{
  "tpm": {
    "present": true,
    "provider_count": 5,
    "provider_id": "citadel-tpm2-nanos-crb",
    "interface": "crb",
    "manufacturer": "SWTPM",
    "health": "ready"
  }
}
```

Fields:

- `present` — `true` iff the SecurityProbe emitted at least one row.
  Requires a Nanos host, a kernel driver reporting state=Ready, and a
  matching ABI version (see
  [`docs/design/nanos-tpm-crb-transport.md`](../../docs/design/nanos-tpm-crb-transport.md)
  §5.3).
- `provider_count` — number of provider rows emitted. One per primary
  capability the Nanos-CRB backend claims (crypto.attestation / sign /
  random / seal / unseal — five today).
- `provider_id` — always `citadel-tpm2-nanos-crb` when present, else
  null. This is the row id the `wasmos-security` resolver matches
  against.
- `interface` — transport type: `crb` / `tis` / `unknown`.
- `manufacturer` — kernel status snapshot tag. `SWTPM` / `IBM SWTPM`
  identify swtpm-backed dev environments; a vendor tag (`STMicro`,
  `Infineon`, `Nuvoton`, …) identifies real hardware.
- `health` — `"ready"` when rows were emitted (probe conditions
  emission on state=Ready), else `"absent"`.

The whole `tpm` field is omitted when the crate is built without the
`nanos-tpm` feature. Downstream tooling uses field presence as a
signal that the boot was compiled with the Phase N3 wiring.

## Environment surface

Required:

- `WASMOS_MANIFEST_URL` — absolute URL of the deployment manifest.
- `WASMOS_CAS_ORIGIN` — CAS origin (e.g. `https://cas.example.com`).
  Digest fetches land at `${cas_origin}/<algo>/<hex>` per
  `docs/design/wasmos-delivery.md` §8.2.

Optional:

- `WASMOS_CACHE_DIR` — filesystem CAS cache root. Defaults to
  `/wasmos/cas`.
- `WASMOS_SNAPSHOT_DIR` — snapshot cache directory. Defaults to
  `/wasmos/snapshots`.
- `WASMOS_TRUST_KID` — one or more `kid=hex64` entries, separated by
  `,`, `;`, or whitespace. Each hex64 is 32 raw bytes of Ed25519
  public key.
- `WASMOS_ALLOW_UNSIGNED` — `1`/`true`/`yes` to accept an unsigned
  manifest. Fails closed otherwise.
- `WASMOS_SIGNATURE_URL` — override the default `<manifest>.sig` URL.

## Boot flow

```text
                                           Nanos ELF loader
                                                   |
                                                   v
                        ┌──────────────────────────────────────────────┐
                        │  wasmos-node        (this crate, this bin)  │
                        │  ─────────────────────────────────────────  │
                        │  1. config::NodeConfig::from_env()          │
                        │  2. platform::nanos_runtime_provider()      │
                        │  3. wasmos_delivery_boot::run_boot(...)     │
                        │  4. render_json + println! to Nanos console │
                        └──────────────────────────────────────────────┘
                                                   │
                                     resolved      │      JSON summary
                                     digests       │      to stdout
                                                   v
                                       ┌──────────────────────┐
                                       │  Nanos serial console │
                                       └──────────────────────┘
```

The three steps inside `run_boot` are ADR-0017 D1–D4 unchanged: the
"delivery layer runs on Nanos unchanged" core invariant of ADR-0019.

## Exit codes

Same three as the `wasmos-boot` CLI, for consistency:

- `0` — pipeline succeeded, JSON on stdout.
- `1` — expected error (bad env config, network failure, signature
  failure, resolve failure). Human diagnostic on stderr.
- `2` — reserved for unexpected errors (current pipeline surfaces
  every error as `1`).

## Build

Scaffold build (no wasmtime dep, fast):

```sh
cargo check -p wasmos-node
```

Feature-complete N1 build (pulls wasmtime for the real
`WasmtimeRuntimeProvider`, plus the Phase N3 TPM probe):

```sh
cargo build --release -p wasmos-node \
    --features "wasmtime-engine,nanos-tpm"
```

Features:

- `wasmtime-engine` — enables `wasmos-runtime-provider/wasmtime`,
  which pulls the wasmtime crate with the same feature set the
  Phase 11 provider needs (`cranelift`, `runtime`, `component-model`,
  `gc`, `gc-drc`, `threads`). Off by default so `cargo check` does
  not incur wasmtime's ~10-min from-scratch build.
- `nanos-tpm` — pulls `wasmos-platform-nanos` and populates the `tpm`
  field of the JSON summary via its SecurityProbe. Off by default for
  the same scaffold-check-friendly reason. See [TPM probe](#tpm-probe)
  above for the field shape.

## Nanos image

See [`deploy/nanos/`](../../deploy/nanos/) for the Ops disk-image
config, the QEMU launcher (without TPM at N1), and the empty
`patches/` directory Phase N2's Nanos-fork work will populate.

- `just build-node` builds the release ELF.
- `just dev-node-nanos` builds the ELF, builds the Nanos image via
  Ops, and boots it under QEMU. Requires `ops` and `qemu-system-x86_64`
  on the host; the recipe fails gracefully with pointers if they're
  missing.

## Tests

```sh
cargo test -p wasmos-node
```

Covers:

- Env-var parsing (missing required, defaults, trust-root
  multi-entry, malformed / bad-length rejection, bool parser,
  end-to-end into-`BootConfig` mapping).
- Platform defaults + `nanos_runtime_provider` shape.
- Config-parse + mock-source resolve integration: builds a signed
  manifest in memory, drives the pipeline via a `ManifestFetcher`
  double, asserts execution reaches the resolve step (which fails
  cleanly against the non-live CAS — the assertion pins that every
  earlier seam did NOT fail).

## Where this fits

See ADR-0019 §Phased implementation. This crate is the whole of
Phase N1. Phase N2 (Nanos CRB kernel driver) has no wasmos-side
deliverable; Phase N3 introduces `wasmos-security`'s
`citadel-tpm2-nanos-crb` provider row and a new
`crates/wasmos-platform-nanos/` for the CRB syscall wrapper; Phase N4
adds `crates/wasmos-attestation-graph/`; Phase N5 is end-to-end
acceptance.
