# Ops disk-image configs for `wasmos-nanos-node`

Ops (https://ops.city/, config reference at
https://docs.ops.city/ops/configuration) is Nanos's disk-image builder.
This directory holds the JSON that Ops consumes to build the
`wasmos-nanos-node` unikernel image.

## `wasmos-node.json`

ADR-0019 Phase N1 (see `docs/adr/0019-wasmos-on-nanos.md`).

### Notes on shape

- **`Program`** is a placeholder path (`target/release/wasmos-nanos-node`).
  `deploy/nanos/scripts/qemu-launch.sh` overrides it at invocation time
  with the workspace's release build output, so the ELF lands in the
  image without a copy step.
- **`Env`** entries marked `<fill-in>` MUST be replaced by the operator
  before running under `ops`. Ops does not error on unset manifest / CAS
  URLs; the ELF surfaces a config-error diagnostic on the serial console
  and exits 1.
- **No `Dirs` / `MapDirs`.** Ops's `Dirs` is a list of *host* directories
  to copy verbatim into the image (not guest directories to create), and
  requires those host paths to exist at build time. The `wasmos-nanos-node`
  ELF creates `/wasmos/cas` and `/wasmos/snapshots` itself on first use
  via `std::fs::create_dir_all` inside the delivery-layer's `FsCache` /
  snapshot store, so an empty guest tree is enough. If persistent state
  across reboots is required, layer a `MapDirs` / `Mounts` + `Volumes`
  triple with a pre-created host directory or a labelled persistent
  volume — omitted here to keep the shape parseable on Ops v0.1.46 and
  avoid coupling the boot verification recipe to per-host state layout.
- **`RunConfig.Ports`** defaults to `8080` — a placeholder for the
  workload-specific listener the resolved control-plane component will
  expose. Adjust once the Phase N5 end-to-end recipe pins its
  ingress port(s).
- **No TPM.** Phase N3 layers `-device tpm-crb` on via
  `deploy/nanos/scripts/qemu-launch-with-tpm.sh` instead of an Ops-level
  toggle; Ops does not yet know about the CRB device.
