# Smol target — operator setup

**Status**: Draft (2026-10-10)

Prerequisites for running a WasmMachine on the `smol://` target.
Mirrors decisions D4/D5 of
`docs/design/smol-target.md` and ADR-0039.

## 1. Install `smolvm`

`smolvm` is the open-source microVM engine (Apache-2.0). The
controld host does `pack push` through this CLI, so it must be on
`PATH` wherever controld runs.

- macOS / Linux: `curl -fsSL https://smolmachines.com/install.sh | sh`
- Windows (x86_64): release zip from
  https://github.com/smol-machines/smolvm/releases

Verify: `smolvm --version` should print a version string.
Alternative: set `SMOLVM=/path/to/smolvm` in controld's environment to
override the lookup.

## 2. Configure a `.smolmachine` registry

A `smol://namespace/name:tag` reference is pulled from an
OCI-conventions registry. Add credentials with:

```shell
smolvm config registries edit
```

Example `[machines]` entry:

```toml
[machines.registries."registry.example.com"]
username = "ci-pusher"
password_env = "REGISTRY_PASSWORD"
```

Export `REGISTRY_PASSWORD` before any `smol-pack::push` call.

The hosted `registry.smolmachines.com/library/*` namespace is open for
reads and needs no credentials.

## 3. Obtain a smol cloud API key

Create a key at https://smolmachines.com/console. Required scopes for
WasmMachine's dispatch path:

- `machine:create` — `POST /v1/machines`
- `machine:read` — list / inspect
- `machine:exec` — if you want `smol_checkpoint` / `smol_branch`
- `machine:delete` — teardown

Export the key as `SMOL_CLOUD_TOKEN` in controld's environment:

```shell
export SMOL_CLOUD_TOKEN=smk_your_key_here
```

Alternative: pass `SmolDeploySpec.api_base` with a self-hosted
smolfleet URL and the token for that cluster.

## 4. End-to-end example

Assuming controld is running at `https://controld.local` and a
`library/alpine:latest` artifact is already published:

```shell
curl -X POST https://controld.local/v1/machines/smol \
  -H "Content-Type: application/json" \
  -d '{
    "registry_ref": "library/alpine:latest",
    "resources": {"cpus": 1, "memory_mb": 128},
    "env": {"GREETING": "hello"}
  }'
```

Returns a `SmolMachineHandle` JSON:

```json
{
  "id": "m_abcdef",
  "state": "Starting",
  "registry_ref": "library/alpine:latest"
}
```

Follow-up calls (checkpoint, branch, delete) are not yet wired at the
HTTP layer; use `smol_realizer::{smol_checkpoint, smol_branch}` from
Rust directly for now. See `smol-target-followup.md`.

## 4.1 V.2 digest-reference subtest (resolves Q2)

Beyond the default tag-reference live smoke, the test file also
contains `live_smol_smoke_digest_reference` — gated on a digest
reference supplied via env. To resolve the design-doc **Q2** ("does
smolfleet accept `@sha256:…` digests on `machine_create`?"):

```shell
export SMOL_CLOUD_TOKEN=$(cat ~/.smol_cloud_token | tr -d '[:space:]')
# Replace with a reference from `smolvm pack push`'s output, or one
# listed in your registry (both forms are valid):
export SMOL_SMOKE_DIGEST_REF="library/alpine@sha256:THE-FULL-64-HEX-DIGEST"
cd ~/git/wasmos/wasm-machine
cargo test -p smol-realizer --features sdk \
  --test live_smol_smoke live_smol_smoke_digest_reference -- --nocapture
```

Expected outcomes:
- **Ok**: smolfleet accepts `@sha256:...` on create — Q2 resolves **yes**.
- **Err(SmolError::Sdk(_))** citing a bad-reference 400/404: smolfleet
  rejects digest refs on create — Q2 resolves **tag-only**; file an
  upstream request if digest refs are needed for operator reproducibility.

Record the outcome in `smol-target.md`'s Follow-up Progress section.

## 5. Troubleshooting

- `PackError::SmolvmMissing` — `smolvm` not on PATH; see step 1.
- `SmolError::Sdk("401 unauthorized")` — `SMOL_CLOUD_TOKEN` missing
  or lacks the needed scope; see step 3.
- `SmolError::PackPublish("...pack push...")` — registry credentials
  missing from `smolvm config registries edit`; see step 2.
- `SmolError::InvalidReference` — reference string isn't
  `namespace/name:tag` or `namespace/name@sha256:…`.

## 6. Known caveats

- `smol-pack::create` (building a `.smolmachine` from a sealed
  `MachineSpec`) is `NotYetImplemented`; use `smolvm` directly or
  export from a running smol machine. Follow-on-P in
  `smol-target-followup.md` tracks the open design.
- A smol checkpoint only restores on the architecture it was taken on.
- A smol checkpoint cannot be restored into v86 and vice versa; they
  are not interchangeable snapshots.
