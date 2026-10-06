# Cosmonic Compatibility Report

> **MOTHBALLED 2026-10-06.** Campaign paused after C0 setup (operator
> installed Desktop, signed in, reached empty-workspace state).
> Decision: no business reason to carry Cosmonic forward right now.
> Revive this document when a specific trigger lands (Cosmonic-side
> interest, customer deployment demand, or a Level-2 agent-residency
> argument that only Cosmonic can carry).
>
> **Preserved anyway:** the UI lesson. The Agent Environment Inspector
> work (`wasmos-authority-model`, `wasmmachine-inspect-cli`, the
> `wasmos-cosmonic-authority` bridge, and the §23 architecture) is
> independent of Cosmonic and continues as its own campaign. The
> wasmos-cosmonic-adapter crate stays in-tree because the authority
> model consumes it platform-neutrally; mothballing the campaign
> doesn't require ripping out the adapter.
>
> **Not mothballed:** the C1 smoke component (`wasmos-cosmonic-smoke`)
> builds + has a usable OCI artifact; keep as a reference for any
> future wasmCloud-shaped target.

**Campaign:** adding Cosmonic Desktop + Cosmonic Control as supported
WasmMachine deployment targets without making Cosmonic an
architectural dependency.

**Thesis under test:**
> Cosmonic gives WasmMachine somewhere to run. WasmMachine gives the
> agent somewhere to live.

**Status:** C0-C3 authored; C4-C12 pending real-host runs.

**Operator note:** every section below with a `☐` is a gated test the
operator must run on a real Cosmonic install. Each `☐` lists the exact
command and the datum to record. Do not mark a section complete based
on reasoning alone — the campaign explicitly rejects unverified
passes.

---

## 1. Environment

### 1.1 Versions observed

Fill after C0 runs on the operator's machine:

| Component | Version |
|---|---|
| Cosmonic Desktop | ☐ |
| wasmCloud | ☐ |
| Wasmtime (if exposed) | ☐ |
| component-model version | ☐ |
| manifest schema version | ☐ |
| Host OS / arch | ☐ |

### 1.2 Supported WASI interfaces

Enumerate what the Desktop-hosted wasmCloud exposes. Record each
interface's package + version string.

- ☐ `wasi:cli/*`
- ☐ `wasi:clocks/*`
- ☐ `wasi:filesystem/*`
- ☐ `wasi:http/*`
- ☐ `wasi:io/*`
- ☐ `wasi:random/*`
- ☐ `wasi:sockets/*`
- ☐ `wasi:config/*`
- ☐ Others:

Record the EXACT package+version strings — `wasi:http/outgoing-handler@0.2.0` not just "http". Later slices depend on this.

---

## 2. C0 — Reference environment

**Operator:** install Cosmonic Desktop, deploy one supplied sample component.

Record:

- ☐ Install path / version
- ☐ Sample used (name + source)
- ☐ Component load / start / HTTP invocation worked (yes/no + logs)
- ☐ Restart worked (yes/no)
- ☐ Stop worked (yes/no)
- ☐ Capability denial worked when expected (yes/no, which capability)
- ☐ Network allowlist worked (yes/no, which hosts allowed/denied)

**C0 verdict:** ☐ PASS / PASS-WITH-FRICTION / BLOCKED
**Notes:**

---

## 3. C1 — Minimal WasmOS component

**Artifact:** `wasmos-cosmonic-smoke` crate (`components/wasmos-cosmonic-smoke/`).

Build + deploy:

```sh
cd components/wasmos-cosmonic-smoke
cargo component build --release --target wasm32-wasip2
# Resulting artifact: target/wasm32-wasip2/release/wasmos_cosmonic_smoke.wasm

# Push to a registry you can pull from:
oras push <registry>/wasmos/cosmonic-smoke:<version> \
    target/wasm32-wasip2/release/wasmos_cosmonic_smoke.wasm:application/vnd.wasm.component.v1+wasm

# Apply the manifest (deploy/cosmonic/desktop/workload.yaml points at this image):
wash app deploy deploy/cosmonic/desktop/workload.yaml
```

Record:

- ☐ Boot succeeded (stdout line `[smoke] booted`)
- ☐ WASI interface enumeration: list of imports resolved
- ☐ Child component instantiation attempt result
  (critical test — see §3.1)
- ☐ Clean exit (observed exit code / status)
- ☐ Structured result JSON matches schema in `wasmos-cosmonic-smoke/README.md`

### 3.1 Nested component execution (critical)

The design flags this as "likely the first important architectural
boundary." Record whether wasmCloud / its underlying runtime imposes
restrictions that prevent WasmOS from acting as a component-hosting
environment.

Expected outcome tiers (pick one):

- `inline`: child component ran inline inside the smoke component's
  own Wasmtime instance (no wasmCloud involvement).
- `wasmcloud-hosted`: child component was spawned as a sibling
  wasmCloud workload via some provider link.
- `blocked`: child component instantiation failed; capture the error.

- ☐ Tier observed:
- ☐ Error (if blocked):

**C1 verdict:** ☐ PASS / PASS-WITH-FRICTION / BLOCKED
**Notes:**

---

## 4. C2 — Package as a Cosmonic workload

Artifact: `deploy/cosmonic/` directory (committed in this campaign).

Operator runs the fresh-machine deploy following `deploy/cosmonic/README.md`.

- ☐ `wash app deploy deploy/cosmonic/desktop/workload.yaml` succeeded
  without hand-edits
- ☐ OCI pull worked (record registry URL + digest observed)
- ☐ Workload reached `running` state
- ☐ Workload survived a Desktop restart (image digest pin honored)

**C2 verdict:** ☐ PASS / PASS-WITH-FRICTION / BLOCKED
**Notes:**

---

## 5. C3 — Capability mapping

Mapping table lives in `docs/architecture/cosmonic.md`. For each row,
record the actual Cosmonic/WASI mechanism and whether WasmMachine's
semantics map cleanly.

- ☐ configuration (via `wasi:config`)
- ☐ secrets (via Cosmonic Control secrets)
- ☐ HTTP outbound (via allowed hosts)
- ☐ filesystem
- ☐ persistent workspace
- ☐ clocks / randomness / sockets
- ☐ component execution
- ☐ identity ↔ TegmentumIAM
- ☐ policy ↔ FortuneCookie

**C3 verdict:** ☐ PASS / PASS-WITH-FRICTION / BLOCKED
**Notes:**

---

## 6. C4 — Network boundary

Operator runs with two config variants:

- `deploy/cosmonic/tests/net-denied.yaml` — allowed hosts empty
- `deploy/cosmonic/tests/net-allowed.yaml` — allowed hosts: one
  specific endpoint

Record:

- ☐ Denied destination: HTTP request to `example.invalid` failed as expected
- ☐ Allowed destination: HTTP request to the one approved host succeeded
- ☐ WasmMachine cannot grant itself a host NOT in the Cosmonic allowlist
  (verify via FortuneCookie policy saying yes but Cosmonic saying no)

**Defense-in-depth claim verified:** Cosmonic outer boundary ∩
FortuneCookie policy = effective authority. ☐ confirmed

**C4 verdict:** ☐ PASS / PASS-WITH-FRICTION / BLOCKED
**Notes:**

---

## 7. C5 — Persistent filesystem / ZeroFS

Test two strategies separately.

### 7.1 Strategy A — Cosmonic-native persistence

- ☐ Volume/storage interface identified
- ☐ Write `/workspace/probe`, terminate, restart, re-read: value survives?

### 7.2 Strategy B — ZeroFS

- ☐ ZeroFS-backed WASI filesystem builds + deploys
- ☐ Same write-terminate-restart-read cycle: value survives?
- ☐ Workspace independent of deployment substrate (Desktop + Control
  + GKE all see same workspace if ZeroFS backend is shared)

Preference: Strategy B if it works cleanly — portability win.

**C5 verdict:** ☐ PASS / PASS-WITH-FRICTION / BLOCKED
**Notes:**

---

## 8. C6 — WasmOS service suite

Each service tested individually first, then composed:

- ☐ TegmentumIAM — startup, interface imports/exports, failures
- ☐ DuckLink
- ☐ SQLink
- ☐ ZeroFS
- ☐ FortuneCookie
- ☐ Composition test (all five simultaneously)

**C6 verdict:** ☐ PASS / PASS-WITH-FRICTION / BLOCKED
**Notes:**

---

## 9. C7 — Identity and policy

- ☐ Machine identity established via TegmentumIAM
- ☐ Agent session identity derived from machine identity
- ☐ FortuneCookie policy enforced for a representative deny
  (e.g. "read host filesystem" denied)
- ☐ Cosmonic workload identity does NOT leak into TegmentumIAM's
  internal representation (adapter boundary intact)

**C7 verdict:** ☐ PASS / PASS-WITH-FRICTION / BLOCKED
**Notes:**

---

## 10. C8 — Mobabi

- ☐ Mobabi boots inside the WasmMachine
- ☐ Shell execution works
- ☐ Filesystem works
- ☐ Process lifecycle works
- ☐ Network works
- ☐ WasmOS services reachable from Mobabi
- ☐ Any Cosmonic-specific Mobabi patch is called out and justified

**C8 verdict:** ☐ PASS / PASS-WITH-FRICTION / BLOCKED
**Notes:**

---

## 11. C9 — Claude Code inside Cosmonic (decisive demo)

- ☐ Claude Code boots inside Mobabi inside WasmMachine inside Cosmonic
- ☐ Trivial repo: inspect, create file, modify source, run
      Wasm-native tool, commit
- ☐ Terminate WasmMachine, restart, continue same persistent workspace
- ☐ Screen recording / live demo under 60 seconds

**STOP after C9.** Package the demo, document the architecture,
contact Liam Randall. The campaign explicitly flags this as the
strategic decision point.

**C9 verdict:** ☐ PASS / PASS-WITH-FRICTION / BLOCKED
**Notes:**

---

## 12. C10 — Native capability escape (cargo)

- ☐ Claude Code requests `cargo` through the capability chain
- ☐ WasmMachine's cargo capability (ADR-0035 Phase-1) routes the request
- ☐ A broker + provider satisfies without Cosmonic appearing in the
      agent-visible interface
- ☐ Capability abstraction survives deployment under Cosmonic

**C10 verdict:** ☐ PASS / PASS-WITH-FRICTION / BLOCKED
**Notes:**

---

## 13. C11 — Cosmonic Control (k3d)

- ☐ Same OCI artifact as Desktop deploys to k3d-hosted Cosmonic Control
- ☐ Same workload manifest (modulo deployment metadata) applies cleanly
- ☐ Repeat C9 Claude test — passes without core-runtime changes

**C11 verdict:** ☐ PASS / PASS-WITH-FRICTION / BLOCKED
**Notes:**

---

## 14. C12 — GKE deployment

- ☐ Deployment / restart / rescheduling
- ☐ Persistent workspace across reschedule
- ☐ Outbound network policy
- ☐ Secrets
- ☐ Identity
- ☐ Logs
- ☐ Upgrades
- ☐ Multiple concurrent machines

**C12 verdict:** ☐ PASS / PASS-WITH-FRICTION / BLOCKED
**Notes:**

---

## 15. Security tests (§19)

Explicit escape attempts. Expected: all DENIED.

- ☐ Read undeclared host path → DENIED
- ☐ Write undeclared path → DENIED
- ☐ Contact undeclared host → DENIED
- ☐ Enumerate host env vars → DENIED
- ☐ Retrieve undeclared secrets → DENIED
- ☐ Invoke unavailable capability → DENIED
- ☐ Bypass FortuneCookie → DENIED
- ☐ Bypass TegmentumIAM → DENIED
- ☐ Access Kubernetes APIs → DENIED
- ☐ Reach other workloads → DENIED
- ☐ Expand own Cosmonic permissions → DENIED

**Any PERMITTED result is an integration failure.**

---

## 16. Performance measurements (§20)

| Metric | native WasmMachine | Cosmonic Desktop | Cosmonic Control / k3d |
|---|---|---|---|
| WasmMachine cold start | ☐ | ☐ | ☐ |
| WasmMachine warm start | ☐ | ☐ | ☐ |
| Child-component instantiation | ☐ | ☐ | ☐ |
| WasmOS service invocation | ☐ | ☐ | ☐ |
| Filesystem read | ☐ | ☐ | ☐ |
| Filesystem write | ☐ | ☐ | ☐ |
| ZeroFS operation | ☐ | ☐ | ☐ |
| HTTP request | ☐ | ☐ | ☐ |
| Agent tool invocation | ☐ | ☐ | ☐ |
| Memory footprint | ☐ | ☐ | ☐ |
| Idle footprint | ☐ | ☐ | ☐ |

Flag any order-of-magnitude regression. 5% noise is not a finding.

---

## 17. The architectural invariant question

> **Was Cosmonic support achieved without making Cosmonic an
> architectural dependency?**

- ☐ YES
- ☐ NO

If NO, enumerate every WasmMachine core subsystem that gained a
Cosmonic-specific dependency and explain exactly why the dependency
could not be isolated behind the `wasmos-cosmonic-adapter` crate.

---

## 18. Known incompatibilities (fill as discovered)

List every mismatch found during the campaign.

- ☐

---

## 19. Required adapters (fill as discovered)

List every piece of glue the campaign had to add.

- ☐ `wasmos-cosmonic-adapter` crate — platform-detection + capability
    mapping, no infrastructure.
- ☐

---

## 20. Recommended productization

Fill after C9 + at least one of C11/C12.

- ☐ Ship / don't ship as official target
- ☐ What `wasmmachine deploy cosmonic` should actually do
- ☐ Which slice gates must stay green in CI

---

## 21. Explicit non-decisions

Preserved from the campaign brief §24:

- Do NOT fork wasmCloud
- Do NOT duplicate Cosmonic Control
- Do NOT build Kubernetes orchestration
- Do NOT create a Cosmonic-specific WasmMachine runtime
- Do NOT expose Kubernetes to agents
- Do NOT replace TegmentumIAM / FortuneCookie merely because
  Cosmonic ships identity / policy
- Do NOT make Cosmonic required for WasmMachine
- Do NOT let this become another infrastructure project
