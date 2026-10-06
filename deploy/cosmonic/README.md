# Cosmonic deployment artifacts

> **MOTHBALLED 2026-10-06.** Campaign paused. Manifests + the smoke
> component remain in-tree as a runbook for any future wasmCloud-
> shaped target. See `docs/research/cosmonic-compatibility-report.md`
> header for the pause rationale.

**Status:** Cosmonic campaign C2. One canonical application manifest
+ Desktop and Control overlays. The design explicitly promises
Desktop manifests deploy unchanged to Control; this directory is
structured to exploit that rather than fork.

**Nothing here is a Rust crate.** Manifests only.

## Layout

```
deploy/cosmonic/
├── README.md               (this file)
├── workload.yaml           canonical manifest (shared Desktop + Control)
├── desktop/
│   └── workload.yaml       Desktop overlay — image + capability bindings
├── control/
│   └── workload.yaml       Control overlay — same shape, k8s-aware
├── tests/
│   ├── net-denied.yaml     C4: zero allowed hosts
│   └── net-allowed.yaml    C4: one explicit host
```

## Prerequisites

- Cosmonic Desktop installed and signed in. (Campaign C0 verifies
  this independently.)
- An OCI registry pullable from the operator's Desktop. GitHub
  Container Registry, Docker Hub, or a private registry all work;
  Cosmonic's own registry is fine too.
- `wash` CLI (`cargo install wash` or operator's existing wasmCloud
  tooling).

## Fresh-machine deploy sequence

```sh
# 1. Build the C1 smoke component.
cd components/wasmos-cosmonic-smoke
cargo component build --release --target wasm32-wasip2

# 2. Push to the chosen OCI registry.
export REGISTRY=ghcr.io/yourorg
export VERSION=$(git rev-parse --short HEAD)
oras push $REGISTRY/wasmos-cosmonic-smoke:$VERSION \
    target/wasm32-wasip2/release/wasmos_cosmonic_smoke.wasm:application/vnd.wasm.component.v1+wasm

# Record the resulting digest so step 3 can pin by digest.
DIGEST=$(oras manifest fetch $REGISTRY/wasmos-cosmonic-smoke:$VERSION --descriptor | jq -r .digest)

# 3. Point the Desktop workload at the pushed image. Edit
#    deploy/cosmonic/desktop/workload.yaml → spec.components[0].source.image
#    to <registry>@<digest>.

# 4. Apply.
cd deploy/cosmonic
wash app deploy desktop/workload.yaml
wash app view wasmos-cosmonic-smoke
wash app logs wasmos-cosmonic-smoke --follow
```

Compatibility-report §4 records what happens here.

## Pinning convention

Production deploys MUST pin by digest, not tag:

```yaml
source:
  image: ghcr.io/yourorg/wasmos-cosmonic-smoke@sha256:abcd...
```

Tags are tolerated for local Desktop iteration. Any manifest
pointing at `:latest` is a review-blocker.

## Why Desktop + Control share workload.yaml

Cosmonic's own documentation (campaign brief §7) promises that
Desktop manifests deploy unchanged to Control. We exploit that:
the canonical manifest at `workload.yaml` is the source of truth;
`desktop/` and `control/` carry overlays only for things that must
differ (registry URL, resource limits, k8s-specific affinity).

If an operator finds themselves adding substantive logic to one
overlay but not the other, that's a portability bug — file it as
a compatibility-report §18 "known incompatibility" and keep the
canonical manifest minimal.

## Deliberate omissions

- **No Kubernetes-only manifest.** The `control/workload.yaml`
  overlay is the Kubernetes-aware shape; a native k8s manifest
  (`Deployment` + `Service`) would duplicate wasmCloud's job.
- **No per-cloud deployment manifests.** Cloud providers show up
  as Cosmonic Control host groups, not deployment targets at the
  WasmMachine level. That's the point of Level-3 "same artifact
  everywhere."
- **No commercial integration tooling.** The campaign §24
  non-goal: don't let this become another infrastructure project.
