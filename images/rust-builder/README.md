# rust-builder image

ADR-0035 Phase-3 worker rootfs. Produces a minimal Alpine Linux
image with Rust stable + the C/C++ toolchain + the
`wasmos-build-agent` daemon as PID 1 — the microVM boots into
exactly this and waits for the host-side provider to open a
connection and send one `ExecuteRequest`.

**Nothing here is a Rust crate.** Scripts + rootfs skeleton only.
The workspace walk ignores this directory (there's no
`Cargo.toml`).

## What ships

```
images/rust-builder/
├── README.md                    this file
├── build-rootfs.sh              produces rust-builder.ext4
├── build-kernel.sh              produces vmlinux (external
│                                tool chain; see script)
└── rootfs/
    ├── etc/
    │   ├── init.d/              OpenRC services (none in Phase 3)
    │   ├── resolv.conf          "nameserver 8.8.8.8" placeholder
    │   └── apk/repositories     Alpine repos used at image build
    ├── sbin/init -> ../usr/sbin/wasmos-build-agent   PID 1
    └── usr/sbin/wasmos-build-agent     C1 binary (copied in by build-rootfs.sh)
```

Everything else — `/workspace`, `/target`, `/cache`, `/tmp` —
exists as empty bind points at image build time; the host provider
owns their content.

## Prerequisites

The build scripts expect to run on a Linux host (or a Linux VM /
container):

- `apk` static binary (fetched by `build-rootfs.sh` from
  <https://dl-cdn.alpinelinux.org>; no system-wide Alpine
  install required)
- `qemu-img` or `mkfs.ext4` + `truncate` for the image file
- `cross` or a Linux Rust toolchain for building the Phase-3
  `wasmos-build-agent` binary (default: `cargo build --release
  --target x86_64-unknown-linux-musl -p wasmos-build-agent`)

Running on macOS: use Docker, OrbStack, or a remote Linux host.
The scripts refuse to run on non-Linux.

## Build

```sh
# 1. Static-link the build-agent binary for the target arch.
./build-rootfs.sh \
  --arch x86_64 \
  --rust-toolchain stable \
  --out /var/lib/wasmos-fc/rust-builder.ext4

# 2. Fetch + build the kernel.
./build-kernel.sh \
  --arch x86_64 \
  --config firecracker-microvm/firecracker/resources/guest_configs/microvm-kernel-ci-x86_64-5.10.config \
  --out /var/lib/wasmos-fc/vmlinux
```

Both scripts are idempotent — re-running on an existing output
re-builds in place.

## How the agent authenticates

The host provider bakes a 32-byte capability token into the kernel
cmdline as `wasmos.cap=<hex>`. The agent reads it from
`/proc/cmdline` on boot (see `wasmos_build_agent::find_cmdline_token`)
and compares against each incoming `AuthHello.capability_hex`. A
mismatch closes the connection and the agent exits non-zero —
the Firecracker provider's teardown then destroys the VM.

Cloud providers (Group D of the honest-limits plan) can set
`WASMOS_LEASE_TOKEN` as a worker env var instead; the agent
checks that path first.

## How the agent reaches the host

- **Firecracker microVM**: the agent binds TCP on `0.0.0.0:1024`.
  Firecracker's vsock device bridges `AF_VSOCK` on the guest to a
  host-side UDS; the host side does `CONNECT 1024` which routes
  to this TCP port inside the VM. A proper AF_VSOCK listener is
  Group B1's follow-up slice.
- **Cloud workers**: the agent still binds TCP on `0.0.0.0:1024`;
  Group D's tunnel transport establishes an mTLS'd tunnel on
  that port.

## What this image is NOT

- **Not production-signed.** Produces a dev image. A deployment
  image should be reproducible, signed, and version-pinned.
- **Not multi-arch out of the box.** The script accepts `--arch
  aarch64` but the kernel config pointer only names an x86_64
  path.
- **Not CPU-feature-portable.** Snapshots created against an
  image built here may not restore on a different host-class;
  see `wasmos-exec-snapshot::SnapshotMetadata.host_class`.

## Phase-3 scoping

Phase 3 ships the trait slot + the scripting entry point so an
operator wiring a Firecracker deployment has one place to drop a
rootfs + kernel. The scripts themselves are deliberately short —
they call out to standard Alpine tooling and don't invent any
packaging convention.
