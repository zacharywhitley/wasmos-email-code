# deploy/nanos/patches/

Empty at Phase N1.

This directory holds **out-of-tree Nanos kernel patches** carried on
top of upstream Nanos. The strategy — carry patches out-of-tree and
rebuild Nanos from source per image build — was pinned in commit
`db19646` (see [`docs/design/nanos-tpm-crb-transport.md`][tpm], which
is the companion design doc to [ADR-0019][adr]).

[tpm]: ../../../docs/design/nanos-tpm-crb-transport.md
[adr]: ../../../docs/adr/0019-wasmos-on-nanos.md

## What lands here

**Phase N2 (Agent B):**

- **TPM CRB kernel driver.** A minimal driver that maps the CRB MMIO
  region, drives the command/status handshake, and gates concurrent
  access to the transport.
- **Application-facing syscall.** `nanos_tpm_command(cmd_bytes,
  cmd_len, resp_bytes, resp_len)` — the raw transport surface. No
  key hierarchy, no PCR allocation, no attestation-verifier trust
  store — that's all `wasmos-security` policy on top of the raw
  transport (per ADR-0019 core invariant #4).

**Not planned:** ACPI-table plumbing (a Phase-N2 open question in the
companion design). Choice of `/dev/tpm0`-style vs dedicated syscall
(same open question).

## Nothing to build here at N1

Phase N1's exit criterion — "image boots under QEMU, resolves +
instantiates a manifest-declared workload end-to-end via the delivery
layer, no TPM required" — is satisfied by a vanilla Nanos build via
`ops`. The QEMU launcher in `../scripts/qemu-launch.sh` deliberately
does not enable any TPM device.

## When Phase N2 lands

The image build recipe in the workspace `justfile` gains a Nanos-
rebuild step that:

1. Clones upstream Nanos at a pinned commit.
2. Applies every `.patch` file in this directory in filename order
   (numeric prefix convention: `0001-*.patch`, `0002-*.patch`, ...).
3. Builds the patched kernel.
4. Points `ops` at the freshly-built kernel via its `Kernel` config
   field.

Until then, this directory exists to hold the tracked shape for
reviewers, tooling, and cross-references from the ADR.
