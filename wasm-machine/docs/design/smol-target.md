# Smol Machines as a WasmMachine deployment target

**Status**: Slices 0–5 landed; follow-up plan at
`smol-target-followup.md`.

## Follow-up progress (2026-10-10)

- [x] **S** — vendor/v86 submodule state resolved; `pic::diag_*` + the
      firmware_window + PIC-snapshot additions were pushed to
      `tegmentum/v86` as PR #1, merged on 2026-10-10 (merge commit
      `12c1e419`). Parent pointer at `3db4b7f6` is now reachable from
      `origin/master`, so fresh clones resolve cleanly.
- [x] **A** — Baseline recovery: `pic::{PIC_SERIALIZATION_VERSION,
      save_snapshot, load_snapshot}` + `memory::FirmwareWindow` +
      `install/clear/in_firmware_window` landed in vendor/v86 at
      `3db4b7f6`; `v86-host-shim` mmap handlers now serve ROM bytes
      from `firmware_window`. 1899 v86-component tests green.
- [x] **V.1 + V.3** — machine_model Slice-1 edits verified. V.3 ships
      both as inline SDK-mapping assertions and as a full wiremock
      end-to-end test (`crates/smol-realizer/tests/mock_smolfleet.rs`)
      that spins a mock smolfleet on `127.0.0.1:0`, points
      `SmolDeploySpec.api_base` at it, and asserts the recorded
      `POST /v1/machines` body carries `source` / `resources` / `env`
      as configured.
- [x] **V.2** — **live-executed against the hosted smolfleet** on
      2026-10-10 with `SMOL_CLOUD_TOKEN` sourced from
      `~/.smol_cloud_token`. `library/alpine:latest`, 1 CPU / 128 MiB
      — real machine `mach-359e6adffcda4cc5b9c399d064e3bb67` created
      with `state=Started`, then auto-torn-down via a new
      `Machine::connect_with(id).delete()` call added at the end of
      the tag test. Resolves **Q1** affirmatively: `.image(reference)`
      accepts a smol-shaped registry reference and smolfleet creates
      a machine from it. A `delete_specific_machines` manual-use
      test (gated on `SMOL_DELETE_IDS` + `SMOL_CLOUD_TOKEN`) is also
      shipped for cleaning up orphans from earlier runs that
      pre-dated the teardown. The digest-reference subtest remains
      opt-in via `SMOL_SMOKE_DIGEST_REF` (Q2 still open).
- [x] **C** — `POST /v1/machines/smol` dispatch endpoint on
      webmachine-controld (feature-gated `smol`); 3 integration tests.
      **Expanded-C.3 host-side CLI**: new
      `wasm-machine/crates/webmachine-smol-deploy/` reads flags or a
      stdin-piped `SmolDeploySpec` and POSTs to the controld endpoint.
      3 wiremock tests spawn the built binary and assert the exact
      body shape, dry-run output, and non-2xx error surface.
- [x] **P** — `stage_from_spec` + `BlobReader` + `LocalBlobReader` in
      smol-pack. **Live-verified against smolvm 1.26.1 on 2026-10-10**
      with a real `alpine:latest` pull: 18.6 MB `.smolmachine`
      produced + sha256 computed in-process. `create()` shells out to
      `smolvm pack create --image <ref> --output <stub>`, forwarding
      `PackMeta.arch` as `--oci-platform linux/<arch>`. Honest
      resolution of design-doc **Q1**: `smolvm pack create` has no
      bare-stage-dir entry point; it wraps an OCI image. `create()`
      returns `PackError::OciImageRequired` when `PackMeta.base_image`
      is unset. P.3 live roundtrip test
      (`crates/smol-pack/tests/pack_roundtrip.rs::pack_roundtrip_with_base_image`)
      runs under `cargo test -- --ignored` with smolvm on PATH and
      network access; CI's default-ignored variant plus the
      offline-safe `create_without_base_image_returns_oci_image_required`
      cover the no-infra case.
- [x] **K** — `smol_checkpoint` + `smol_branch` + `SmolSnapshotIdentity`
      types + helpers (sdk-feature only). `SmolSnapshotIdentity::
      identity_digest()` computes
      `blake3(serde_json(shape) || smol_checkpoint_id)` prefixed with
      `blake3:` for projection into
      `wasm-machine/docs/machine-storage-model.md`'s digest convention.
- [x] **H** — ADR-0039, operator-setup doc, these checkboxes.
**Date**: 2026-10-09
**Scope**: Make [smol machines](https://smolmachines.com/) a first-class
`DeploymentTarget` kind for WasmMachine, so a sealed `MachineSpec` can be
realized either locally in the v86 wasm emulator or on a real-HW microVM
through smolfleet.

## Problem

WasmMachine is a wasm-sandboxed x86 PC emulator (v86). Its `MachineSpec`
is already target-neutral — `kernel_ref` (bzImage), `rootfs_ref`,
`disk_refs` are all standard Linux boot artifacts — and
`DeploymentTarget.kind` already enumerates 8 realizers (`local`, `ssh`,
`docker`, `kubernetes`, `fly`, `cloudflare`, `ec2`, `nomad`). We want a
9th: `smol`.

Two uses:
1. **Export** — produce a `.smolmachine` artifact from a sealed
   `MachineSpec` so a workload authored in the wasm dev loop can also
   run on real HW.
2. **Target** — spin dev microVM environments via smolfleet from the
   webmachine controld, same shape as `fly://` and `ec2://` work today.

## Non-goals

- Running smol machines inside the v86 wasm emulator (nonsensical;
  smol uses host hypervisor).
- Introducing a hardware-VM primitive into wasmos itself. The seam is
  local to `wasm-machine/`; wasmos stays wasm-first per
  `[[feedback_wasmos_not_fiji_specific]]`.
- Replacing the v86 local path. Smol is **in addition to** v86-local.

## Decisions

### D1. Client: try `smolmachines` v1.25.2 crate first; hand-roll if it hits friction

The published `smolmachines` crate is the execution-side SDK:
`Machine::builder()`, `MachineBuilder`, `ExecResult`, `Checkpoint`,
`BranchOptions`, `list_cloud_machines()`, `local_availability()`,
`configure_runtime_assets()`. It abstracts local-vs-cloud under one
`Machine` API — exactly the shape our `DeploymentTarget` wants.

Trade-offs:
- **+** Local and cloud get the same code path; branch/checkpoint
  semantics are free; auth and reqwest/tokio/rustls are already wired.
- **−** No typed REST client is exposed; if we need an endpoint the
  crate doesn't surface, we have to work around it. Fast-moving (1.25.x).
  Pulls in flate2, tar, sha2, tokio-tungstenite, webpki-roots.

**Fallback**: if the crate's `MachineBuilder` doesn't let us specify a
`.smolmachine` registry reference, or if it couples us to behaviour we
can't tolerate, we hand-roll a `smolfleet-client` crate against the
OpenAPI (58 endpoints, bearer `Authorization: Bearer smk_...`).

### D2. Pack build + publish: shell out to `smolvm` CLI

The `.smolmachine` binary format is **not publicly documented**. The
smolfleet REST API has **no artifact upload path** — `MachineSource`
takes only an opaque `reference: string` and smolfleet pulls from an
OCI-conventions registry on its own. The only publish mechanism is
`smolvm pack push`, backed by `smolvm config registries edit`
credentials.

So shell-out is unavoidable regardless of client choice. We mirror the
pattern this workspace already uses for other optional external tools
(skipped-when-absent integration tests).

```
smolvm pack create --from-vm <staged-dir>  -o out.smolmachine
smolvm pack inspect out.smolmachine        # roundtrip verify
smolvm pack push registry.../ns/name:tag -f out.smolmachine
```

### D3. Crate layout — 2 new crates, 1 existing extension

Original plan was 3 (`smolfleet-client` + `smol-pack` + `smol-realizer`).
D1 collapses the client into the realizer since `smolmachines` is it. If
D1's fallback triggers, we split `smolfleet-client` back out at that
point.

| Crate | Role |
|---|---|
| `wasm-machine/crates/smol-pack` | Stages `(kernel, rootfs, disks)` from a sealed `MachineSpec` into a working dir and drives `smolvm pack {create,inspect,push}`. |
| `wasm-machine/crates/smol-realizer` | Implements the `DeploymentTarget{kind:Smol}` realizer: compose smol-pack + `smolmachines::Machine` for local-or-cloud realization. |

Edits to existing crates:
- `v86-component/src/machine_model/deployment.rs` — `TargetKind::Smol`
  + `smol_target()` + extend exhaustive-match test.
- `v86-component/src/machine_model/run_ux.rs` — `smol://` URL scheme
  in `parse_target` + test row.
- `v86-component/src/machine_model/deploy_plan.rs` — `TargetKind::Smol`
  → `ExecutionStrategy::CloudApi` (same bucket as Fly/Ec2/Nomad).
- `webmachine-controld/placement.rs` + `admission.rs` — register the
  smol realizer and admit Smol targets.

### D4. Reference encoding in config

A Smol `DeploymentTarget.config` BTreeMap carries:
- `reference` → `namespace/name:tag` or `namespace/name@sha256:…`
  (passed verbatim as `MachineSource.reference`)
- `registry` → optional base registry URL (defaults to
  `registry.smolmachines.com`)
- `arch` → optional `amd64` | `arm64` (OCI index selector)
- `api_base` → optional override for `api.smolmachines.com`

`smol://ns/name:tag` is the operator-facing shorthand that parses into
this shape in `run_ux.rs::parse_target`.

### D5. Auth

- Smol API key via `SMOL_CLOUD_TOKEN` env var (what `smolmachines`
  itself reads) or `smol.api_key_env` in webmachine-controld config
  pointing at an alternate env var.
- Registry credentials via `smolvm config registries edit` on the
  controld host (not managed by this arc; operator setup).

## Shape-portability caveat

v86 emulates specific legacy devices (NE2K, PIT 8253 phase, CMOS RTC
quirks). A workload that relies on bit-identical peripheral behaviour
won't be bit-identical on real smol HW. This is the same caveat
`fly://`, `ec2://`, and `nomad://` already carry — nothing new. The
`MachineSpec.machine_id` stays the same across targets; only runtime
observable behaviour of legacy devices may differ.

Documented in `machine-storage-model.md` once Slice 5 lands.

## Slicing

| Slice | Scope |
|---|---|
| **0** (this doc) | Research + decisions. No code. |
| **1** | `TargetKind::Smol` + run_ux + deploy_plan exhaustive matches. v86-component tests green. Zero network. |
| **2** | `smol-realizer` skeleton depending on `smolmachines` crate; builder maps `DeploymentTarget{kind:Smol, config}` → `MachineBuilder`. Unit tests. **Fallback checkpoint**: if the crate's surface is thin, split out hand-rolled `smolfleet-client` here before continuing. |
| **3** | `smol-pack` crate: stage dir from MachineSpec, drive `smolvm pack create|inspect|push`. Golden test with tiny bzImage + 1 MiB rootfs; gated on `smolvm` in PATH. |
| **4** | `smol-realizer` wires in `smol-pack` publish step: create → push → `machine_create`. Integration test with mocked `smolmachines` cloud; real-smol path gated like Slice 3. |
| **5** | Register smol-realizer in `webmachine-controld`; update `docs/machine-storage-model.md` target table (8 → 9); refresh `MEMORY.md` with a `project_smol_target_arc.md` entry. |

## Open questions

- **Q1**: Does `smolmachines::MachineBuilder` accept a `.smolmachine`
  registry reference, or is it image-only? Resolved in Slice 2 by
  reading the crate source. If image-only, we invoke the REST endpoint
  directly via reqwest and keep `smolmachines` for exec/branch/checkpoint
  only — a smaller fallback than full hand-roll.
- **Q2**: Does smolfleet accept digest references like
  `ns/name@sha256:…` in `machine_create`, or only tags? The docs show
  digests for `smolvm pack pull` but not for cloud creation. Slice 4
  probes both and sticks with whichever works.
- **Q3**: Checkpoint/branch exposure to WasmMachine. The crate has
  `CheckpointOptions` and `BranchOptions` — natural fit for the
  existing snapshot identity model
  (`docs/r5.2-snapshot-identity.md`), but out of scope for this arc.
  Noted as follow-on.

## Testing posture

- Slices 1 + 2 run offline in `cargo test` with no external deps.
- Slices 3 + 4 integration tests gate on `which smolvm` and
  `$SMOL_CLOUD_TOKEN` respectively, matching how `wasm-machine`
  already handles other optional-tool paths. Skip-with-reason, not
  fail.
- Slice 5 adds no new runtime tests beyond admission unit tests.

## Deferred follow-ons

- **Controld/daemon dispatch wiring**. `webmachine-controld::placement`
  turned out to be an execd-host scheduler, not a target realizer, and
  `webmachine-daemon::run` can't be touched today because the
  `wasm-machine` baseline fails to build on host (16 unresolved symbols
  in `v86-devices` + `v86-component` around firmware_window and PIC
  snapshot machinery — pre-existing on main, acknowledged, out of scope
  for this arc). Once baseline is restored, the dispatch glue goes in
  webmachine-daemon's run path: match `DeploymentTarget { kind: Smol }`,
  build a `SmolDeploySpec` from `MachineSpec` + `DeploymentTarget.config`,
  call `smol_realizer::deploy()` with the `sdk` feature enabled.
- **`stage_from_spec` + `pack create`** in `smol-pack`. The `smolvm pack
  create` CLI only confirms a `--from-vm` entry point; building a
  `.smolmachine` from a bare (kernel, rootfs, disks) tuple needs either
  a `--from-dir` variant we haven't verified exists, or a short-lived
  smol VM used as an intermediate. See Q1.
- **Checkpoint/branch surface**. `smolmachines` exposes
  `CheckpointOptions` / `BranchOptions`; natural fit for
  `docs/r5.2-snapshot-identity.md` but out of scope here. See Q3.

## Risks

- `smolmachines` crate major-version churn (1.25.x cadence). Pin at
  minor and track upstream. If a breaking bump lands mid-arc, pin to
  the version Slice 2 landed with.
- `.smolmachine` format evolution. Shell-out insulates us from format
  changes but requires `smolvm` binary present on the controld host at
  pack time.
- Registry credentials are operator-managed. Document the
  `smolvm config registries edit` setup in Slice 5 docs.
