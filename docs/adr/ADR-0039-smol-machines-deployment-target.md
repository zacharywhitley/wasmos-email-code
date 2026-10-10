# ADR 0039 — smol-machines as a WasmMachine deployment target

- **Status:** Accepted (2026-10-10)
- **Date:** 2026-10-10
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `wasm-machine/docs/design/smol-target.md` — the arc's full design
  (decisions D1–D5),
  `wasm-machine/docs/design/smol-target-followup.md` — the follow-up
  plan tracked by this ADR,
  `wasm-machine/docs/machine-storage-model.md` — the 9-kind
  `DeploymentTarget` enum,
  `wasm-machine/docs/smol-operator-setup.md` — operator-side setup
  for `smolvm` + registry credentials + `SMOL_CLOUD_TOKEN`.

## Context

WasmMachine's `DeploymentTarget.kind` already enumerated 8 realizers
(`local`, `ssh`, `docker`, `kubernetes`, `fly`, `cloudflare`, `ec2`,
`nomad`). Users asked for smol-machines
(https://smolmachines.com/) as a parallel path for both (a) exporting a
sealed `MachineSpec` as a `.smolmachine` artifact and (d) running a
microVM dev environment on real HW through the smolfleet control plane.

The core constraint the arc had to resolve: smol machines are
**hardware-backed Linux microVMs** built on libkrun, not wasm. Adding
smol into the WasmMachine deployment-target set must not drag the
hardware-VM substrate into wasmos itself, per
`[[feedback_wasmos_not_fiji_specific]]`.

## Decision

Add `TargetKind::Smol` as a 9th `DeploymentTarget.kind`. Realize it
through two new local crates in `wasm-machine/crates/`:

- `smol-realizer` — hands a `SmolDeploySpec` to the smolmachines SDK
  via `tokio::spawn_blocking`. Default build is types + validation
  only; `--features sdk` pulls in the published `smolmachines`
  v1.25.x crate.
- `smol-pack` — wraps the `smolvm` CLI for `pack {inspect, push}`,
  plus a `stage_from_spec` helper that lays out
  `(kernel, rootfs, disks)` from a sealed `MachineSpec` through a
  `BlobReader` trait.

Dispatch surface: a new `POST /v1/machines/smol` endpoint on
`webmachine-controld` (feature-gated behind a default `smol` feature)
takes a `SmolDeploySpec` and calls `smol_realizer::deploy()`.

Checkpoint/branch surface: `smol_checkpoint` + `smol_branch` wrappers
over the SDK's `Machine::checkpoint_with` + `branch_with`;
`SmolSnapshotIdentity` is a smol-only identity type that explicitly
does **not** project into the v86-shaped
`r5.2-snapshot-identity.md` identity model (a smol checkpoint cannot
be restored into v86 and vice versa).

## Consequences

**Positive:**

- Operators get a 9th realizer with the same `DeploymentTarget` shape
  as fly/ec2/nomad, including placement/resources/trust_policy.
- The smolmachines SDK is a trial dep per the "try smolmachines first,
  hand-roll if problems" directive; falling back to a hand-rolled
  reqwest client is a one-feature-flag swap.
- The arc stays local to `wasm-machine/`; wasmos core is untouched.

**Negative:**

- `smolvm pack create` has no confirmed `--from-dir` entry point today;
  the exporter arm (`smol-pack::create`) returns a `NotYetImplemented`
  with the stage dir for the operator to finish manually.
- The dispatch endpoint lives on controld, not inside the v86 bin,
  because the v86 bin is a `wasm32-wasip2` binary and cannot link
  tokio/reqwest/rustls. CLI → controld wiring is a separate arc.
- Dep weight: the `smol` feature pulls in reqwest, tokio-tungstenite,
  smolmachines, smol-cloud, webpki-roots, flate2, tar, sha2. Opt-out
  by building controld with `--no-default-features`.

**Deferred (tracked in `smol-target-followup.md`):**

- `stage_from_spec` → `.smolmachine` artifact creation.
- CLI → controld wiring.
- Live-smol smoke test (needs `SMOL_CLOUD_TOKEN` in CI).

## Alternatives considered

1. **Hand-roll a smolfleet REST client from day one.** Rejected per the
   user's "try smolmachines first" directive; the SDK's local/cloud
   abstraction is a worthwhile trade.
2. **Add smol as a wasmos-level primitive.** Rejected per
   `[[feedback_wasmos_not_fiji_specific]]` — smol is a hardware-VM
   substrate; it belongs to WasmMachine's realizer set, not wasmos.
3. **Extend `StartRequest` with a `DeploymentTarget` field in
   `webmachine-types`.** Deferred — would require moving
   `DeploymentTarget`/`TargetKind` out of `v86-component` (currently
   bin-only) into `webmachine-types`. Belongs to a broader
   targets-in-webmachine-types refactor.
