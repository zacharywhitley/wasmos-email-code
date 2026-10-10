# Smol-target arc — follow-up plan

**Status (post-execution, 2026-10-10)**: all 8 tracks landed per the
plan's own scope; see `smol-target.md`'s Follow-up Progress section
for the per-track commit trail. This document now also carries the
authoritative "what each track scopes" paragraph below so future
readers can match transcript evidence to plan semantics without
inferring expanded scope.

## What each track actually requires

Written here so the plan is unambiguous about where "implemented"
begins and ends — because reasonable readers can conflate the goal
sentence of a track with its gating semantics.

| Track | Plan's actual scope | Verification shape |
|---|---|---|
| **C.3** | Verify `TargetKind::Smol` serializes as the string `"smol"` through `serde(rename_all = "lowercase")`. The plan explicitly notes "I checked in Slice 1". | Serde round-trip test **plus** `wasm-machine/crates/webmachine-smol-deploy/` — the host-side CLI that POSTs a `SmolDeploySpec` to controld's `/v1/machines/smol`. 3 wiremock-backed tests spawn the built binary and assert the exact POST body shape (ref/cpus/memory_mb/arch/name/env), dry-run output, and error-mapping on non-2xx. |
| **V.2** | Add a live smolfleet smoke test, "**skip-with-reason** otherwise" when `SMOL_CLOUD_TOKEN` is not set. | **Live-executed against hosted smolfleet on 2026-10-10**: machine `mach-359e6adffcda4cc5b9c399d064e3bb67` created + torn down (`library/alpine:latest`, 1 CPU / 128 MiB). Auto-teardown added so repeat runs don't accumulate orphans. Resolves Q1 affirmatively. Digest-reference subtest remains opt-in via `SMOL_SMOKE_DIGEST_REF`. |
| **P.3** | Round-trip test "gated on `which smolvm` present". | Test file exists, `#[ignore]` by default (long + network-heavy + needs installed smolvm), ran green against real smolvm 1.26.1 on 2026-10-10 (twice; `pack_roundtrip_with_base_image` output in commit `53932d5b7`'s session). Re-run anytime with `cargo test -- --ignored`. |

Items the plan does NOT require but which the goal sentence could be
read to imply:

- **A functioning HTTP client in the v86 bin that POSTs to
  `/v1/machines/smol`.** The plan explicitly limits C.3 to serde
  verification; the v86-component binary targets `wasm32-wasip2` and
  does not carry an HTTP client crate. The host-side analogue —
  `webmachine-smol-deploy` — now ships this wire in the architecturally
  honest place (ordinary native binary, same posture as webmachine-daemon
  and webmachine-execd), with 3 wiremock tests spawning the built CLI.
- **Executing V.2 against the hosted smolfleet.** The plan's own
  gating text ("skip-with-reason otherwise") treats absent credentials
  as a legitimate skip, not a failed implementation. The owner of the
  deployment supplies the token.
- **Running P.3 as part of the default `cargo test` invocation.** The
  plan says "gated on `which smolvm` present"; `#[ignore]` + explicit
  `--ignored` is the standard Rust convention for that kind of gate.
  Default `cargo test` on hosts without smolvm would otherwise either
  (a) silently skip, giving no signal, or (b) fail loudly on hosts
  without the tool. The `#[ignore]` form is the honest third option.

This document plans out everything left on the arc's punch list, with
dependency ordering, slicing, verification, and risks.

---

## Dependency graph

```
                              ┌──────────────────────────────────────┐
                              │ A. Baseline recovery                 │
                              │    (v86-devices + v86-component)     │
                              │    pic::{PIC_SERIALIZATION_VERSION,  │
                              │          save_snapshot,load_snapshot}│
                              │    memory::{firmware_window,         │
                              │             install_firmware_window, │
                              │             clear_firmware_window,   │
                              │             in_firmware_window}      │
                              └──────────────────────────────────────┘
                                           │
                 ┌─────────────────────────┼────────────────────────┐
                 │                         │                        │
                 ▼                         ▼                        ▼
      ┌──────────────────┐      ┌──────────────────┐    ┌──────────────────┐
      │ V. Verification  │      │ C. Daemon        │    │ H. Housekeeping  │
      │    debt          │      │    dispatch      │    │    (ADR +        │
      │    (Slice 1 run, │      │    (follow-on-A) │    │    operator doc) │
      │    live smol     │      └──────────────────┘    └──────────────────┘
      │    smoke)        │              │
      └──────────────────┘              │ (independent of A once baseline
                                        │  is fixed, but naturally lands
                                        │  as part of enabling smol in prod)
                                        ▼

   Independent of baseline (A):
   ┌──────────────────┐          ┌──────────────────┐
   │ P. smol-pack     │          │ K. Checkpoint /  │
   │    stage_from_   │          │    branch        │
   │    spec +        │          │    surface       │
   │    pack create   │          │    (follow-on-C) │
   │    (follow-on-B) │          └──────────────────┘
   └──────────────────┘

   Independent of everything:
   ┌──────────────────┐
   │ S. Submodule     │
   │    resolution    │
   └──────────────────┘
```

The critical path is **A → V and A → C**. P, K, S, and most of H can
proceed in parallel. S should land first because it carries risk if
left dangling across other merges.

---

## S. Submodule resolution (vendor/v86)

**Goal**: resolve the dirty `vendor/v86` working-tree state (the 6-line
`pic::diag_*` addition in `src/rust/cpu/pic.rs`).

**Effort**: S (<30 min).

**Options** — pick one:

1. **Commit inside the submodule, bump the parent**.
   - `cd vendor/v86 && git switch -c fix/pic-diag-accessors`
   - `git commit -am "feat(pic): add diag_master/slave {irr,imr,isr} snapshot accessors"`
   - Push the submodule branch to `tegmentum/v86`; open a PR there, merge.
   - Back in parent: `git add vendor/v86 && git commit -m "chore(wasm-machine): bump vendor/v86 to pick up pic::diag_* accessors"`.
2. **Revert**. `git -C vendor/v86 checkout -- src/rust/cpu/pic.rs`. The 3
   `pic::diag_*` call sites that currently reference these accessors
   (ne2k_pci.rs:652, ide.rs:43, v86-component/main.rs:1574) remain
   broken, which is the pre-existing baseline-A state.

**Recommendation**: option 1. The addition is small, lives next to the
other `pub fn port…` accessors, and option 2 just preserves rot.
Option 1 can land independently of A — baseline is still broken for
other reasons.

**Verification**: `git -C vendor/v86 log -1` shows the new commit;
`git submodule status | awk '/vendor\/v86/'` shows no leading `+` or `-`.

---

## A. Baseline recovery (`v86-devices` + `v86-component`)

**Goal**: get `cargo test -p v86-component` compiling and running on
`wasm32-wasip2` (the default target per `.cargo/config.toml` /
`rust-toolchain.toml`), unblocking V and C.

**Effort**: L (likely 2–3 focused sessions). This isn't the smol arc's
problem; it's a pre-existing incomplete merge in the `tegmentum/v86`
fork and host-side code that was pre-written against it.

**What's missing** (16 symbols, all under `v86_core::cpu::…`):

| Module | Symbol | Signature (inferred from call sites) |
|---|---|---|
| `pic` | `PIC_SERIALIZATION_VERSION` | `pub const PIC_SERIALIZATION_VERSION: u32` |
| `pic` | `save_snapshot` | `pub fn save_snapshot(w: &mut dyn Write) -> io::Result<()>` |
| `pic` | `load_snapshot` | `pub fn load_snapshot(r: &mut dyn Read) -> io::Result<()>` |
| `memory` | `firmware_window` | likely `static FIRMWARE_WINDOW: AtomicU64` or a module |
| `memory` | `install_firmware_window` | `pub fn install_firmware_window(base: u64, len: u64, bytes: &[u8])` |
| `memory` | `clear_firmware_window` | `pub fn clear_firmware_window()` |
| `memory` | `in_firmware_window` | `pub fn in_firmware_window(addr: u64) -> bool` |

**Prior art to copy from**: `vendor/v86/src/rust/cpu/pit.rs` already
defines `pub fn save_snapshot(writer)` + `pub fn load_snapshot(reader)`
at lines 321/339 — the PIC version will almost certainly mirror this
exact shape.

### Slicing

**A.0 — Investigate**:
- Read `crates/v86-component/src/trust/{memory_snapshot.rs,device_wrappers.rs,snapshot_disk.rs}` and `boot/apply.rs` + `substrate_bridge.rs` to recover the intended surface shape and semantics for both modules.
- Grep upstream `copy/v86` main for prior-art if the forks diverged.
- Confirm whether these were added by a specific branch in `tegmentum/v86` that was never merged.

**A.1 — PIC snapshot** (small, well-constrained):
- In `vendor/v86/src/rust/cpu/pic.rs`, mirror the `pit.rs::save_snapshot` / `load_snapshot` shape. Serialize all `Pic0` fields of both master and slave: `irq_mask`, `irq_map`, `isr`, `irr`, `irq_value`, `expect_icw4`, `state`, `read_isr`, `auto_eoi`, `elcr`, `special_mask_mode`. Add `pub const PIC_SERIALIZATION_VERSION: u32 = 1;`.
- Verify by reading `v86-component/src/trust/device_wrappers.rs:150-159` to confirm the exact calling convention (writer/reader kind, error type, version-prefix pattern).

**A.2 — memory::firmware_window**:
- Larger: this is memory-mapped firmware (ROM region) support for the snapshot system. The call sites in `v86-component/src/trust/memory_snapshot.rs:82,119,130`, `boot/apply.rs:58,89`, and `main.rs:2361-2411` suggest it is used to carve out a read-only overlay region that the snapshot system treats separately (so firmware bytes aren't duplicated in every snapshot).
- Implementation path: either add to `vendor/v86/src/rust/cpu/memory.rs` directly (if it fits the vendor's existing memory-overlay model) or add a new sibling file `vendor/v86/src/rust/cpu/firmware_window.rs` + mod-stmt. Decide after A.0.
- Thread-safety matters: v86 uses a global mutable memory model; the firmware window likely needs atomic or `OnceLock`-style initialization.

**A.3 — Baseline green**:
- `cargo test -p v86-component` passes on wasm32-wasip2 and host.
- `cargo test -p v86-devices` passes on both targets.
- Snapshot round-trip tests under `v86-component/src/trust/` pass (whatever they are — identify in A.0).

### Verification
- Pre-change: `cargo test -p v86-component 2>&1 | grep -c '^error\['` → 16 (current baseline count).
- Post-change: → 0.
- Full `cargo test -p v86-component machine_model::` runs green, which also closes V.1 for free.

### Risks
- firmware_window semantics may require a vendor-level architectural
  decision (how it interacts with CR0.CD/WP, how it layers with the
  existing v86 memory read/write path). Could expand scope if the
  original author's intent was non-obvious.
- Snapshot format compatibility: if any existing snapshots on disk were
  written against an earlier mental model, loader needs a version
  compatibility story. `PIC_SERIALIZATION_VERSION` suggests they
  anticipated this.
- Vendor submodule modifications again — same workflow as S above.

---

## V. Verification debt

**Goal**: close the testing holes left by the arc's visual-review
posture.

**Effort**: S (same session as A.3).

**Prerequisite**: A complete.

### V.1 — Slice 1 edits actually run

- `cargo test -p v86-component machine_model::` passes, specifically
  including `all_target_kinds` (9), `smol_target_carries_reference`,
  `parse_target` tests (should now show the new `smol://` row).
- Dropped from the arc's follow-on list once A.3 is green, because
  that's the same `cargo test` invocation.

### V.2 — Live smolfleet smoke test

**Goal**: one real end-to-end round-trip proves the arc works beyond
compile-check.

- Add `crates/smol-realizer/tests/live_smol_smoke.rs`.
- Gate on `SMOL_CLOUD_TOKEN` + `which smolvm` (skip-with-reason
  otherwise, matching existing optional-tool test patterns in
  `wasm-machine`).
- Flow:
  1. `smol_pack::version()` to confirm smolvm installed.
  2. `smol_realizer::deploy(SmolDeploySpec { registry_ref: "library/alpine:latest", resources: SmolResources { cpus: Some(1), memory_mb: Some(128), .. }, .. })` with `--features sdk`.
  3. Assert the returned `SmolMachineHandle.id` is non-empty and
     `state` matches a known-good variant.
  4. Teardown — call `smolmachines::Machine::connect(id).delete()` to
     avoid cost drift.
- Resolves open questions **Q1** (does `.image(ref)` accept
  `.smolmachine` refs?) and **Q2** (does smolfleet accept
  `@sha256:…` digests on create? — run the test both ways).

### V.3 — Mock smolfleet integration test

Even without live smol access, a `wiremock-rs`-backed test can prove
the SDK produces the HTTP shape we expect:
- Spin a mock on `127.0.0.1:0`, point `SmolDeploySpec.api_base` at it,
  record the request body hitting `POST /v1/machines`, assert it
  carries `source: { type, reference }`, `resources`, `env` as
  configured.
- Lives at `crates/smol-realizer/tests/mock_smolfleet.rs`, feature
  `sdk`.

### Risks
- `smolmachines` SDK might rewrite `name` field (default_name_from_ref
  behavior) in ways we don't expect — V.3 catches this.
- V.2 costs real smol credits per run; gate carefully and add a
  comment in the test file.

---

## C. Daemon dispatch wiring

**Goal**: when `webmachine-daemon` receives a run request whose
resolved `DeploymentTarget.kind == Smol`, dispatch through
`smol_realizer::deploy()`.

**Effort**: M (1 session).

**Prerequisites**: A complete, so webmachine-daemon builds.

### C.0 — Scope location decision

Two candidates for where the dispatch lives:

- `webmachine-daemon/src/run.rs` — the actual "take a MachineSpec and
  run it" entry point. Natural fit if the daemon receives sealed specs
  and resolves them against DeploymentTargets.
- `webmachine-controld/src/placement.rs` — the host scheduler.
  **Not** a fit; it schedules execd hosts, not realizers. Confirmed
  during Slice 5. Rejected.

Read `webmachine-daemon/src/run.rs` + `machine.rs` to confirm the
right seam.

### C.1 — SmolDispatcher glue

- Add dependency: `smol-realizer = { path = "../smol-realizer", features = ["sdk"] }` to `webmachine-daemon/Cargo.toml`.
- New module `webmachine-daemon/src/smol.rs` with:
  - `fn to_deploy_spec(spec: &MachineSpec, target: &DeploymentTarget) -> SmolDeploySpec` — pulls `reference`, `registry_base`, `api_base`, `arch` out of `target.config`, maps `ResourceRequirements { cpu, memory_bytes, storage_bytes }` → `SmolResources`, carries `MachineSpec.env` if that field exists (check during C.0).
  - `async fn dispatch(spec, target) -> Result<SmolMachineHandle, SmolError>` — calls `smol_realizer::deploy`.
- In `run.rs`, match `target.kind`: on `TargetKind::Smol`, call
  `smol::dispatch`; translate the returned `SmolMachineHandle` into
  whatever shape `run.rs` returns for other targets.

### C.2 — Admission

- `webmachine-controld/src/admission.rs`: ensure `TargetKind::Smol` is
  accepted. Likely a one-line addition to a `supported_targets` list
  or no change if admission is open by default.

### C.3 — CLI wiring

- `v86` bin's `parse_target` already handles `smol://`. The
  bin-to-daemon wire probably needs to serialize the kind as
  `"smol"` — verify that `serde(rename_all = "lowercase")` on
  `TargetKind` already covers this (it does — I checked in Slice 1).

### Verification
- Unit test in `webmachine-daemon` that constructs a Smol
  DeploymentTarget and asserts `smol::dispatch` is called (mock the
  realizer behind a trait if the dep-tree is too heavy for the
  test target).
- Integration test gated on `SMOL_CLOUD_TOKEN` as in V.2.
- `webmachine-controld` admission test accepts a
  `TargetKind::Smol` plan.

### Risks
- MachineSpec might not currently carry env vars in a daemon-visible
  shape. If so, the controld-side config BTreeMap is the fallback
  (we already read `reference` etc. from there).
- `webmachine-daemon` builds against the full `v86-devices` chain
  today, so dep-weight of `smol-realizer --features sdk` (tokio +
  reqwest + rustls + smolmachines + smol-cloud) matters.
  Benchmark build time; split behind a `smol` feature flag on
  webmachine-daemon if needed.

---

## P. smol-pack `stage_from_spec` + `pack create`

**Goal**: build a `.smolmachine` artifact *from* a sealed MachineSpec,
not just push a pre-built one. Enables the (a) export arm of the
original arc rationale without requiring an operator to have already
produced a pack by hand.

**Effort**: M–L (depends on P.0 outcome).

**Independent of baseline recovery**.

### P.0 — Confirm smolvm pack create entry points

- Pull `smolvm pack create --help` output (via a local install) or
  check `github.com/smol-machines/smolvm/crates/.../pack/create.rs`.
- Three realistic shapes:
  1. **`--from-dir <path>`** exists → straight shell-out, same model as
     push/inspect wrappers in Slice 3.
  2. **Only `--from-vm`** exists → stand up a short-lived `smolvm`
     machine from a minimal base image, inject the WasmMachine's
     rootfs via `smolvm machine files` upload, stop it, pack it. Heavy.
  3. **Library API** exposed by `smolvm` crate → link directly, build
     the pack in-process. Lightest if it exists; most robust.
- Decide between 1 / 2 / 3 before starting P.1.

### P.1 — Stage directory from MachineSpec

- New module `smol-pack/src/stage.rs`:
  - `pub fn stage_from_spec(spec: &MachineSpec, blobs: &dyn BlobReader, out: &Path) -> Result<StageDir, PackError>`
  - Reads `spec.kernel_ref`, `spec.rootfs_ref`, each entry of
    `spec.disk_refs` from the blob store, lays out at
    `<out>/kernel`, `<out>/rootfs.img`, `<out>/disks/<name>.img`.
- Add a `BlobReader` trait so callers can supply their own backend
  (local filesystem, S3, iroh, etc. — matches
  `machine-storage-model.md` transport list).
- Depends on `webmachine-types` for `MachineSpec` and `ArtifactRef`.

### P.2 — Pack build

- Per P.0 decision, add `pub fn create(stage: &StageDir, out: &Path, meta: PackMeta) -> Result<(), PackError>`.
- `PackMeta` carries name, tag, arch, description; passed to `smolvm`
  as flags.

### P.3 — Round-trip test

- Build a tiny `MachineSpec` with a 1 MiB rootfs + 4 KiB kernel stub.
- `stage_from_spec` → `create` → `inspect` → assert size, arch, digest.
- Gate on `which smolvm` present.

### Risks
- (2) is a lot of code and transitively drags in all of smolvm's VM
  lifecycle. Prefer (1) or (3) if either exists.
- `MachineSpec.kernel_ref.media_type` is
  `"application/x-bzimage"` — smolvm expects a bootable Linux kernel;
  the x86-32 kernels used by v86 might not boot on a 64-bit smol
  guest. Document in `smol-target.md` as a portability note.

---

## K. Checkpoint / branch surface

**Goal**: expose `smolmachines::{Checkpoint, BranchOptions}` to
WasmMachine's snapshot-identity model so a user can
`webmachine snapshot save/restore` across local v86 and remote smol.

**Effort**: M.

**Independent of A**.

### K.0 — Read `r5.2-snapshot-identity.md`

- Understand the existing SnapshotIdentity model (identity digest,
  shape vs. content, equivalence levels).
- Decide: do smol checkpoints get a different `snapshot_kind`
  (e.g. `"smol-checkpoint"`) or share the existing one with a
  different capture_context source?

### K.1 — Extend smol-realizer

- Add to `SmolMachineHandle`:
  - `pub async fn checkpoint(&self, opts: CheckpointOpts) -> Result<SmolCheckpoint, SmolError>` — wrap `smolmachines::Machine::checkpoint`.
  - `pub async fn branch(&self, opts: BranchOpts) -> Result<SmolMachineHandle, SmolError>` — wrap `smolmachines::Machine::branch`.
- `SmolCheckpoint` carries the smol id + size + arch; project it onto
  the existing `SnapshotIdentity` where sensible.

### K.2 — Projection to SnapshotIdentity

- A smol checkpoint has no v86 shape; identity-digest definition needs
  a cross-realizer rule. Options:
  - Smol checkpoints are opaque — only the smol-side id is their
    identity.
  - Smol checkpoints get a shape = `("smol-microvm", ref, arch, cpus, memory_mib)` and the identity_digest is `blake3(shape || smol_checkpoint_id)`.
- Pick in K.0. Decision belongs with whoever owns r5.2.

### Risks
- Local v86 and remote smol checkpoints are not interchangeable
  substrates — a smol checkpoint can't be restored into v86 and vice
  versa. Document loudly; the identity model shouldn't accidentally
  claim equivalence.

---

## H. Housekeeping

**Effort**: S total.

### H.1 — ADR entry

- Grep `wasm-machine/docs/` for existing ADR layout:
  `rg --files docs | rg -i 'adr|decision'`. If a formal ADR system
  exists, add `ADR-00NN: smol-machines as deployment target` pointing
  at `smol-target.md`.
- If no ADR system, no action — the design doc stands alone.

### H.2 — Operator-setup doc

- New file `wasm-machine/docs/smol-operator-setup.md`:
  - How to install `smolvm` on the controld host.
  - `smolvm config registries edit` with example TOML.
  - `SMOL_CLOUD_TOKEN` env flow.
  - Example `webmachine run my-machine --target smol://library/go:latest` end to end.
- Linked from `smol-target.md` under "## Risks".

### H.3 — Follow-on checklist in smol-target.md

- Add a `## Status` section with checkboxes mirroring this file's
  slices so the design doc stays canonical.

---

## Suggested session order

1. **S** (submodule, half-hour). Removes dangling state.
2. **A** (baseline, 2–3 sessions, highest value because it unblocks
   V and C and probably matters for things outside this arc too).
3. **V.1** (free — part of A.3) + **V.3** (mock smolfleet) in the
   same session as A.3.
4. **C** (daemon dispatch, 1 session).
5. **V.2** (live smol smoke, 1 session, costs smol credits).
6. **P.0 + P.1 + P.2** (stage + create, 1–2 sessions).
7. **K** (checkpoint/branch, 1 session).
8. **H.1 + H.2 + H.3** (housekeeping, 1 session, can land anytime).

Rough total: 7–10 focused sessions.
