# deploy/nanos

Operator-facing scaffolding for running the `wasmos-nanos-node` ELF as
a [Nanos](https://nanos.org/) unikernel application under QEMU.

This is Phase N1 of [ADR-0019 — WasmOS as a Nanos unikernel
application][adr]. Phase N1 does **not** require TPM support (that's
Phase N3 — the swtpm + CRB-driver kernel work is scoped separately in
[`docs/design/nanos-tpm-crb-transport.md`][tpm]). A vanilla Nanos
kernel built via [Ops][ops] is sufficient for the N1 exit criterion:
image boots under QEMU, resolves + instantiates a manifest-declared
workload end-to-end via the delivery layer.

[adr]: ../../docs/adr/0019-wasmos-on-nanos.md
[tpm]: ../../docs/design/nanos-tpm-crb-transport.md
[ops]: https://ops.city/

## Layout

```text
deploy/nanos/
├── README.md               — this file
├── ops/
│   └── wasmos-node.json    — Ops disk-image config for the node ELF
├── scripts/
│   └── qemu-launch.sh      — QEMU launcher (no TPM at N1)
└── patches/                — empty at N1; Phase N2 lands CRB kernel
    ├── .gitkeep               patches here (see below)
    └── README.md
```

## Prerequisites

- **Rust toolchain** with a stable rustc that can build the workspace
  (`cargo build --release -p wasmos-nanos-node`).
- **Ops** — the Nanos disk-image builder.
  Install via `curl https://ops.city/get.sh -sSfL | sh`. See
  <https://docs.ops.city/> for the config-reference this directory's
  `ops/wasmos-node.json` follows.
- **qemu-system-x86_64** — the KVM launcher below expects a QEMU that
  can accept `-accel kvm` or (on macOS) `-accel hvf`. Any 6.0+ works.

## Quick start (no TPM)

```sh
# 1. build the ELF
just build-nanos-node
# or:
cargo build --release -p wasmos-nanos-node --features wasmtime-engine

# 2. build + launch the image
just dev-nanos-node
# or, breaking it down:
bash deploy/nanos/scripts/qemu-launch.sh
```

The QEMU launcher builds the image via `ops build` if it isn't already
present, then starts the guest with:

- KVM (Linux) or HVF (macOS) acceleration when the host supports it.
- A user-mode network stack with the CAS origin reachable via
  host networking.
- A persistent-state disk mounted at `/wasmos/` so the CAS cache
  (`/wasmos/cas`) and snapshot cache (`/wasmos/snapshots`) survive
  reboots.
- No TPM. The `-chardev`/`-tpmdev`/`-device tpm-crb` flags are
  deliberately absent — Phase N3's launcher will layer them on.

## Configuration surface

The ELF reads `WASMOS_*` environment variables — see
[`crates/wasmos-nanos-node/README.md`](../../crates/wasmos-nanos-node/README.md)
for the full list. `ops/wasmos-node.json` sets these via its `Env` map
so the operator's edit surface is that single file.

Required:

- `WASMOS_MANIFEST_URL`
- `WASMOS_CAS_ORIGIN`

Recommended:

- `WASMOS_CACHE_DIR=/wasmos/cas`
- `WASMOS_SNAPSHOT_DIR=/wasmos/snapshots`
- `WASMOS_TRUST_KID=<kid>=<64-hex-chars>` (repeatable; comma /
  semicolon / whitespace separated)

For development against an unsigned manifest, set
`WASMOS_ALLOW_UNSIGNED=1` — the delivery layer will accept the
manifest with no signature and record `verified_kid=null` in the
console JSON summary.

## Console output

On boot the ELF emits a single JSON line to stdout — Nanos surfaces
that verbatim on the serial console:

```json
{
  "phase": "N1",
  "adr": "0019",
  "manifest_name": "...",
  "verified_kid": "...",
  "snapshot": "hit|miss|disabled",
  "digest_count": N,
  "total_bytes": N,
  "runtime": { "intended": "nanos-wasmtime", "version": "47.0.2" }
}
```

Exit codes match the `wasmos-boot` CLI:

- `0` on success (JSON on stdout)
- `1` on expected error (bad env config, network failure, signature
  failure, resolve failure)
- `2` reserved for unexpected errors

## Phase N2+ hooks

- **TPM**: `deploy/nanos/patches/` is scaffolded empty. Phase N2
  ([`docs/design/nanos-tpm-crb-transport.md`][tpm]) lands the CRB
  kernel-driver + syscall patches there under the out-of-tree
  strategy pinned in commit `db19646`.
- **swtpm launcher**: Agent B's Phase-N2 work provides a
  `scripts/swtpm-launch.sh` sibling to `qemu-launch.sh`; the N1
  launcher here is intentionally TPM-free.
- **Attestation graph**: Phase N4 adds
  `crates/wasmos-attestation-graph`. The console JSON gains an
  `attestation` field carrying the composed evidence envelope.
