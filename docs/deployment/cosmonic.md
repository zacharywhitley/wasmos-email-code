# Deploying WasmMachine on Cosmonic

> **MOTHBALLED 2026-10-06.** See the compatibility report header
> for the full rationale. This doc remains in-tree as a runbook
> an operator can resume from if the campaign is revived.

**Status:** campaign C0-C3 authored; C4-C12 are gated on real
Cosmonic runs. If a section below is still a template with `TODO`
markers, nobody has executed that slice yet.

**For the compatibility findings themselves** —
`docs/research/cosmonic-compatibility-report.md` is the single
authoritative record. This doc tells an operator **how to run** a
slice; the report tells them **what to write down** afterward.

## Order of operations

1. **C0 — reference environment.** Install Cosmonic Desktop,
   deploy a stock sample, record versions. See
   `cosmonic-compatibility-report.md §2`.
2. **C1 — minimal WasmOS component.** Build + deploy the smoke
   from `components/wasmos-cosmonic-smoke`. See `§3`.
3. **C2 — package as workload.** Apply the manifests under
   `deploy/cosmonic/`. See `§4`.
4. **C3 — capability mapping.** Record which WASI mechanisms the
   current Cosmonic version actually exposes. See `§5`.
5. **C4 — network boundary.** `deploy/cosmonic/tests/net-denied.yaml`
   + `net-allowed.yaml`. See `§6`.
6. **C5 — persistent filesystem.** Two strategies: Cosmonic-native
   volume vs ZeroFS. See `§7`.
7. **C6 — WasmOS service suite.** TegmentumIAM / DuckLink / SQLink
   / ZeroFS / FortuneCookie, individually then composed. `§8`.
8. **C7 — identity + policy.** Machine identity, agent identity,
   FortuneCookie policy. `§9`.
9. **C8 — Mobabi.** `§10`.
10. **C9 — Claude Code inside Cosmonic.** Decisive demo. **HARD
    STOP after this** per campaign brief §25.
11. (After the strategic decision + external conversation.)
    **C10, C11, C12 — cargo escape, Control, GKE.** `§12-§14`.

Each slice MUST end with PASS / PASS-WITH-FRICTION / BLOCKED,
written into the compatibility report. A BLOCKED result can
successfully conclude the campaign if it reveals a fundamental
incompatibility.

## C0 — reference environment

```sh
# Operator-side: install Cosmonic Desktop per
# https://cosmonic.com/desktop

# Deploy ONE of Cosmonic's supplied sample components.
# wash app deploy <sample manifest>
# wash app view <sample name>
# wash app logs <sample name>
```

Record in `cosmonic-compatibility-report.md §1.1` + `§2`:

- Cosmonic Desktop version
- wasmCloud version (visible in Desktop UI or `wash --version`)
- WASI interface set the deployed sample imports
- Capability denial behavior (deploy a sample asking for
  something not granted and confirm the host rejects)

## C1 — the smoke

```sh
cd components/wasmos-cosmonic-smoke
cargo component build --release --target wasm32-wasip2

# Push to a registry Desktop can pull from. GitHub Container
# Registry is cheap + sufficient:
export REGISTRY=ghcr.io/yourorg
export VERSION=$(git rev-parse --short HEAD)
oras push $REGISTRY/wasmos-cosmonic-smoke:$VERSION \
    target/wasm32-wasip2/release/wasmos_cosmonic_smoke.wasm:application/vnd.wasm.component.v1+wasm

# Edit deploy/cosmonic/desktop/workload.yaml and replace the
# image placeholder with the digest-pinned URL. Do NOT commit
# `:latest` tags.

wash app deploy deploy/cosmonic/desktop/workload.yaml
wash app logs wasmos-cosmonic-smoke --follow
```

Expected output: one JSON object matching the schema in
`components/wasmos-cosmonic-smoke/README.md`, then clean exit.

Fill `cosmonic-compatibility-report.md §3`.

## C2 — package as workload

The manifests already live under `deploy/cosmonic/`. The slice
passes IFF a fresh machine can run the §C1 sequence verbatim
from documentation. Fill report `§4`.

## C3 — capability mapping

Operator inspects what the running smoke sees + reports back
through `wasmos-cosmonic-adapter`. The current scaffold's
`EnvDetector` reads env-var hints; a follow-up slice wires
`wasi:config` once the operator records which keys Cosmonic
exposes. Fill report `§5`.

## C4 — network boundary

```sh
# Variant 1: zero allowed hosts.
wash app deploy deploy/cosmonic/tests/net-denied.yaml
# Verify any outbound HTTP from the component is blocked.

# Variant 2: one explicit allowed host.
wash app deploy deploy/cosmonic/tests/net-allowed.yaml
# Verify example.com reachable, everything else blocked.
```

Confirm the defense-in-depth claim: Cosmonic ∩ FortuneCookie =
effective authority. WasmMachine must NEVER be able to grant
itself a host that Cosmonic's outer boundary denies.

Fill report `§6`.

## C5 — persistence

Two independent probes:

- **Strategy A (Cosmonic-native):** mount a volume, write
  `/workspace/probe`, terminate, redeploy, read.
- **Strategy B (ZeroFS):** compose with the ZeroFS filesystem
  implementor, same probe cycle.

Preference: Strategy B if it works cleanly — makes the workspace
portable across Desktop + Control + Browser + native host.

Fill report `§7`.

## C6 — service suite

Enable TegmentumIAM, DuckLink, SQLink, ZeroFS, FortuneCookie one
at a time. Capture startup + imports + exports + failures for
each. Then test composition. Fill report `§8`.

## C7 — identity + policy

Create a machine identity via TegmentumIAM, derive a session
identity for a notional agent, verify FortuneCookie enforces a
representative deny. Confirm Cosmonic workload identity enters
only through the adapter — TegmentumIAM's internal shape stays
unaffected. Fill report `§9`.

## C8 — Mobabi

Deploy Mobabi inside the WasmMachine. Verify shell execution,
filesystem, process lifecycle, network, service reachability.
Fill report `§10`.

## C9 — Claude Code inside Cosmonic (STOP after this)

The decisive demonstration. See campaign brief §14 for the
60-second demo script.

**After C9 passes:**

1. Package the demo (screen recording + architecture doc).
2. Contact Liam Randall.
3. Do NOT proceed to C10-C12 until the strategic question is
   answered. Campaign brief §25 is unambiguous on this.

The hypothesis being tested at this point is NOT technical:

> Does Cosmonic see WasmMachine as the missing agent-residency
> layer in their architecture?

The demo is the argument. Fill report `§11`.

## C10 — cargo escape

Already partially covered by the ADR-0035 native-build
capability. The slice-C10 question is specifically: does the
capability abstraction survive deployment under Cosmonic? Fill
report `§12`.

## C11 — Cosmonic Control (k3d)

```sh
# Install k3d. Install Cosmonic Control via Helm:
# https://cosmonic.com/docs/install-cosmonic-control/

wash app deploy deploy/cosmonic/control/workload.yaml
```

The same OCI artifact. The same manifest (modulo overlay). Repeat
C9's Claude test. Any core-runtime change required to pass C11 is
a portability bug per report `§18`. Fill report `§13`.

## C12 — GKE

Same artifact + manifest as C11. Validate deployment, restart,
rescheduling, persistent workspace, outbound policy, secrets,
identity, logs, upgrades, multiple concurrent machines. Fill
report `§14`.

## When the campaign is "done"

Three success levels per campaign brief §23:

- **Level 1 — Compatible:** Cosmonic Desktop runs WasmMachine
  which runs child workloads. (C1-C7 pass.)
- **Level 2 — Agent machine:** Cosmonic Desktop runs WasmMachine
  which runs Mobabi which runs Claude Code. (C8-C9 pass.)
- **Level 3 — Portable production machine:** same artifact ships
  to Desktop + Control + GKE with full persistence, identity,
  policy, network confinement, and native capability brokerage.
  (C10-C12 pass.)

At Level 3, Cosmonic becomes a supported WasmMachine deployment
platform. Until then it's a research track with real artifacts.
