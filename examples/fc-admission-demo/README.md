# fc-admission-demo

End-to-end demonstration that FortuneCookie's `fc-admission.wasm`
running as a wasmos admission controller works: takes a signed FC
workload token in, produces a `wasmos:admission/decision` out.

## What it proves

Every layer of the FC ↔ wasmos integration, wired against real
crypto and the real wasm component:

- FortuneCookie signs a workload token with FC-0025 static grants.
- wasmos's `AdmissionController` loads `fc-admission.wasm`.
- The wasm component runs `fc_verify::Verifier` internally to check
  the signature chain against a configured trust anchor.
- Static grants project into `wasmos:admission/capability` records.
- The final decision comes back to the wasmos runtime.

A successful run ends with an `Allow` naming the interface admission
authorized. A failure surfaces the exact deny reason the wasm
component returned.

## Why it lives outside the wasmos workspace

This crate declares path dependencies on the sibling FortuneCookie
repo (`../../../fortunecookie/runtime/crates/*`). Including it in
`wasmos/Cargo.toml [workspace] members` would break
`cargo build --workspace` for anyone without FortuneCookie checked
out next to wasmos. It's `exclude`d for that reason; run it directly
via `cargo run` from this directory.

## Prerequisites

1. `fortunecookie` cloned as a sibling of `wasmos` on the filesystem
   (i.e. `../../fortunecookie/` resolves from `wasmos/examples/`).
2. `fc-admission.wasm` pre-built. From the wasmos root:

   ```bash
   cd ../fortunecookie/runtime/crates/fc-admission-component
   cargo component build --release
   cd -
   ```

   This produces
   `../fortunecookie/runtime/crates/fc-admission-component/target/wasm32-unknown-unknown/release/fc_admission_component.wasm`
   which the demo loads by default. Set `FC_ADMISSION_WASM=<path>`
   to point at a different location.

3. `cargo-component` installed (only needed for step 2).

## Running

From this directory:

```bash
cargo run
```

Expected output (deterministic — same seed, same cookie bytes, same
digest every run):

```
╔════════════════════════════════════════════════════════════╗
║  fc-admission demo — FortuneCookie ↔ wasmos integration    ║
╚════════════════════════════════════════════════════════════╝

[1/8] fc-admission.wasm located: .../fc_admission_component.wasm (1019 KB)

[2/8] Generating deterministic Ed25519 anchor key...
      principal:  did:web:demo.wasmos.example
      pubkey:     <64 hex chars>

[3/8] Issuing signed workload token with FC-0025 static_grants...
      envelope:   <N> bytes
      interface:  wasmos:storage/types@0.1.0
      operations: ["read", "stat"]
      expires:    2000000000 (POSIX)

[4/8] Cookie digest (pin this in policy_digests):
      sha256:<hex>

[5/8] Building trust config (anchor + policy pin)...

[6/8] Loading fc-admission.wasm via wasmos AdmissionController...
      loaded, ready to admit

[7/8] Calling admit() — this runs fc_verify::Verifier inside the wasm guest
      digest:         sha256:<hex>
      admission-time: 1800000000
      requested:      [wasmos:storage/types@0.1.0]

[8/8] Decision:
      ✓ Allow  (1 cap)
        - wasmos:storage/types@0.1.0

═══ SUCCESS ═══
wasmos accepted an FC-signed workload token via fc-admission.wasm
running as a WebAssembly guest. Full trust chain verified:
  workload-token.fc → fc-issuer sig → wasmos anchor sig → root anchor
Static grants (FC-0025) projected into wasmos:admission/capability.
```

## Design references

- `wasmos/docs/adr/ADR-0002-fc-admission-integration.md` — the integration
  design this demo makes concrete.
- `fortunecookie/spec/FC-0025-static-grant-declarations.md` — the FC
  spec addition that lets admission run without executing authorize
  components.
- `wasmos/src/admission.rs` — the `AdmissionController` API the demo
  drives.
- `fortunecookie/runtime/crates/fc-admission-component/` — the wasm
  guest crate this demo loads.
- `fortunecookie/runtime/crates/fc-admission-component-tests/` — an
  FC-side test harness that runs a similar loop with mocked host
  imports; this demo does the wasmos-hosted equivalent.
