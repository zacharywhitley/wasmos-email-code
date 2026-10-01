# rust-builder image publishing

Per-cloud scripts that take the output of `../build-rootfs.sh`
and publish it to a format the matching provider accepts.

**Not a Rust crate.** Operator tooling only. Each script is
intentionally short — it calls the cloud's own CLI (`aws`,
`gcloud`, `az`, `doctl`, `flyctl`) and relies on the operator's
existing auth.

| Script           | Target                     | Consumed by                       |
|------------------|----------------------------|-----------------------------------|
| `publish-ecr.sh` | AWS Elastic Container Reg. | D3 wasmos-exec-provider-aws       |
| `publish-gar.sh` | GCP Artifact Registry       | D2 wasmos-exec-provider-gcp       |
| `publish-acr.sh` | Azure Container Registry   | D5 wasmos-exec-provider-azure     |
| `publish-docr.sh`| DO Container Registry      | D4 wasmos-exec-provider-digitalocean |
| `publish-fly.sh` | Fly Machine Image (private)| D1 wasmos-exec-provider-flyio     |

## Prerequisites

- `../rust-builder.ext4` or `../rust-builder.oci.tar` produced by
  `../build-rootfs.sh --format <ext4|oci>`.
  (Current `build-rootfs.sh` ships only ext4; an operator who
  wants the OCI/Docker variants for Fargate/ACI/ACR/DOCR runs
  an extra step — a sibling `oci-wrap.sh` is a future addition.)
- The cloud's CLI logged in with push rights.
- `WASMOS_IMAGE_VERSION` env var (defaults to the git short sha).

## Not covered here

- Image signing (cosign, Notary v2). An operator who signs
  wraps each publish script with their signing step.
- Multi-arch build (x86_64 + aarch64). Each script is single-arch
  per invocation.
- Image size optimization (debloat, UPX). The build-agent at
  ~22 MB stripped is small enough; the rest of the image is
  rustup toolchain.

## Why not one unified script

Each cloud expects different auth, different URL formats, and
different image formats (ext4 vs OCI). A unified script would
either be a leaky abstraction over `docker buildx` + per-cloud
auth or would duplicate most of each cloud's CLI anyway.
Separate scripts keep the per-cloud concerns visible.
