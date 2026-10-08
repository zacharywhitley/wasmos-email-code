# Campaign II — Product Spine

**Opened:** 2026-10-07.
**Predecessor:** Campaign I — Fresh User Walk
(`fresh-user-walk-report.md`), closed on the same day with two
intrinsic ARCHITECTURAL-LEAKs (§1 discover surface; §3 start
entrypoint) and journey verdicts of BLOCKED-BY-§1 end-to-end.
Campaign I's organising finding — *we have an excellent runtime
with a largely nonexistent product shell* — is the premise
Campaign II attacks.

## Campaign constraint

> **Build the thinnest WasmMachine product shell capable of
> giving Claude Code a governed workspace instead of the user's
> machine. Add no new runtime capability unless the existing
> substrate demonstrably cannot satisfy the golden path.**

## Operating rule

> **No new capability unless an existing subsystem cannot
> satisfy an observed requirement of the golden path. Prefer
> orchestration, naming, defaults, packaging, and hiding
> machinery over implementation.**

## Campaign invariant — Desired is authoritative; everything else is observation

Elevated to a campaign-level invariant 2026-10-07 after M1
`create` + `start` slice 1 established the three-state
capability model.

> **Desired is authoritative configuration. Provisioned and
> Running are observations.**

- The durable `machine.json` records *only* desired state. The
  authoritative fields are things like `capabilities.*.desired`
  and `startup`.
- `provisioned` and `running` are **never** persisted as spec
  fields. They are **computed by the reconciler** from reality
  at the time of observation.
- `start` MUST NOT make a machine or capability `running` by
  writing `running=true`, by changing desired state, or by
  manufacturing an observation.

Keeping observation out of the spec prevents `machine.json`
from gradually becoming a bag of lifecycle flags that disagree
with reality. It also makes every mutation path converge:

```
wasmmachine create dev --with claude  ─┐
                                       ├──> Desired ──> reconciler ──> observed state
wasmmachine capability add dev claude  ┘
```

Later the same architecture handles drift naturally. If
something inside the machine removes Claude, the spec still
says `Desired=present` while observation says
`Provisioned=false`. **A discrepancy to reconcile** rather
than corrupted configuration.

Every piece added to the product shell gets the one-line test:

> Is this product orchestration, or are we accidentally
> implementing another subsystem?

The former is in scope. The latter is a Campaign II finding
pointed at the substrate, not a Campaign II deliverable.

## Acceptance tests

Revised 2026-10-07 after the Milestone 1 pivot. The single-test
form conflated "is WasmMachine a product?" with "is it useful
for the Claude Code workflow?" and so permitted a shape where
the shell did the latter without the former. The two-test form
makes both load-bearing.

### Test A — WasmMachine is a product

> **Can I create a WasmMachine, connect to it, and use it like
> a machine without giving it my Mac?**

Passes when a developer who has never seen WasmMachine before
can create a named machine, connect to it, use it like a
machine (shell, files, software), disconnect without losing it,
reconnect later and find their state, and destroy it when done
— all without exposing their user's host filesystem,
credentials, or network reach.

### Test B — WasmMachine is useful for the motivating workload

> **Can I install and use Claude Code inside that machine to do
> real development work?**

Passes when installing Claude Code inside a WasmMachine is
*ordinary software installation* and the resulting agent
operates with the machine's authority, not the host's. Not a
bespoke `wasmmachine run claude` shim. Claude Code is the first
serious Milestone 2+ workload.

The campaign passes when both tests pass.

## Boundary (the shape the walk earned)

WasmOS and WasmMachine are separate concerns and need a clean
boundary.

- **WasmOS** is the substrate. WIT contracts, capability model,
  adapters, runtime machinery, FortuneCookie, TegmentumIAM,
  ZeroFS, the Firecracker/broker/microVM stack. Lives in
  `crates/*`, the existing workspace members, and the `wit/`
  tree. Its `README.md` describes a substrate honestly.
- **WasmMachine** is the product. *"The environment you give an
  agent instead of giving it your computer."* Lives in a new
  top-level package at `wasmos/wasmmachine/`, deliberately NOT
  under `crates/` — the physical placement is itself a signal
  that this is the product boundary, not just another crate.

**We are explicitly not renaming WasmOS as WasmMachine.** Option
2 from the earlier discussion (rewrite the WasmOS README to be
WasmMachine-first) was rejected because it would fix §1 by
renaming the substrate as the product rather than establishing
the boundary. Campaign II refuses that shortcut.

## What a WasmMachine is (capability definition)

Established 2026-10-07 after the Milestone 1 pivot corrected a
framing error from Milestone 0.

> **A WasmMachine is a durable, isolated environment with its
> own identity, bounded authority, persistent storage, and an
> interaction surface. Software runs inside it under the
> machine's authority. The implementation substrate — microVM,
> container, chroot, process group — is below the fold.**

### Durable WasmMachine vs. RunningInstance

Added 2026-10-07 after `wasmmachine create` surfaced M1-F4.

The durable object is the **WasmMachine**. It has identity,
configuration, declared authority, and persistent state. It
exists whether or not anything is currently running.

A **RunningInstance** is what *realizes* a WasmMachine while it
runs. It has effective authority, an execution substrate, and
connection endpoints. One WasmMachine has zero or one
RunningInstance at a time; across its lifetime it may be
realized by many different RunningInstances (even by different
substrates — Firecracker today, something else tomorrow).

```
WasmMachine
    ├── durable identity
    ├── configuration
    ├── declared authority
    ├── persistent filesystem/state
    └── lifecycle
            │
            └── RunningInstance
                    ├── effective authority
                    ├── execution substrate
                    └── connection endpoints
```

**Anti-equation (preserved from the walk and reinforced here).**

> `WasmMachine ≠ Firecracker microVM`

for exactly the same reason

> `WasmMachine ≠ Claude sandbox`

was rejected in Milestone 0. The microVM is one *realization
substrate* of a RunningInstance. Browser Wasm, remote compute,
chroot, future substrates — each is another realization. The
WasmMachine is the durable thing above all of them.

### Declared / effective / observed authority

Added 2026-10-07. These three are distinct and separately
useful; conflating them is what produced M0-F1 (EphemeralVm
leak) and M1-F5 (premature classification).

- **Declared authority** — what the WasmMachine is configured
  to receive. Written by `create`. Lives on the durable
  WasmMachine record.
- **Effective authority** — what the running substrate actually
  enforced for a given RunningInstance. Only exists while the
  machine runs. May differ from declared when the substrate
  cannot enforce something, or enforces a strict subset.
- **Observed authority** — what the Inspector / audit layer can
  demonstrate actually happened, from logs, probes, policy
  evaluation traces. A property of a RunningInstance's past,
  not its configuration.

A classification label (`RESTRICTED`, `ELEVATED`, …) attached
to a declaration is a *declared* classification. The same label
applied to a running machine is an *effective* classification.
`inspect` should ultimately show all three where available.

The important consequence: **authority belongs to the machine,
not to the software installed on it.** Claude Code running
inside a machine gets the authority the machine was created
with. There is no bespoke security envelope per agent process.
The question "what can this agent do?" reduces to "what can
this machine do, and what is the software asking for?"

A WasmMachine therefore has, at minimum:

- **Identity** — a stable name the operator uses to refer to
  it; a stable URN the substrate uses to track it.
- **Authority** — filesystem grants, network reach, compute
  shape, policy mode. Composed at `create` time, re-asserted on
  every `start`.
- **Persistent storage** — survives `stop` and `start`. The
  machine's filesystem is the machine's filesystem.
- **An interaction surface** — some way the operator can
  attach: `connect`, `console`, `web`, or whatever the
  discovery earns. Below the fold: SSH, vsock, pty, websockets.
- **Lifecycle** — `create`, `start`, `connect`, `disconnect`,
  `stop`, `resume`, `destroy`. Honest at each boundary.

**What it is not:** a per-invocation sandbox, a one-shot
container, or anything the operator has to re-provision to use
twice. If `wasmmachine create dev` doesn't produce something
addressable by `dev` from a later shell session, it isn't a
machine.

## Target shape (internal — not yet public)

The §1 pitch target, held internally until the thin shell can
execute enough of it to describe reality rather than aspiration:

> **WasmMachine is a machine you give an agent instead of
> giving it your computer. You create it, connect to it, and
> install the software you want. It has only the authority you
> grant it.**

Hero snippet target — the primitive, Test A:

```
$ wasmmachine create dev
Created dev.

$ wasmmachine connect dev
dev$ _
```

Hero snippet target — the motivating workload, Test B:

```
dev$ curl -fsSL https://claude.ai/install.sh | sh
dev$ claude
> Fix issue #7 and run the tests.
```

Sugar target — once the primitive is honest, the one-liner can
reappear as a convenience:

```
$ wasmmachine create dev --with claude --connect
```

decomposing to `create → start → install claude → connect`.

Below-the-fold architecture (NOT the pitch):

> WasmMachine uses WebAssembly, capability-based authority,
> isolated native execution, persistent workspaces, …

None of the pitch / hero / below-the-fold copy becomes public
until the CLI it describes exists. README reality, not README
aspiration.

## Dependency order (post-pivot)

The walk-informed order (§1 → §2 → §3 → …) still describes
*findings* to resolve, but after the Milestone 1 pivot the
product's own dependency order is simpler and more honest:

```
machine lifecycle → connection → in-machine software →
    agent-specific conveniences → persistence → inspection
```

Natural reading: **be a machine first; be useful for Claude
second.**

### Milestone 0 — invocation shell (archived)

**Shape:** `wasmmachine run <agent> <workspace>` composed an
`AuthoritySnapshot` for an (agent, workspace) pair and attempted
to exec the agent runner.

**What it earned.** The composition work using
`wasmos-authority-model` is sound. The CLI framing was wrong:
`run <agent>` presumed an invocation primitive when the product
primitive is a *machine* whose software happens to include
agents. See the **M1 pivot** notes under "Milestone 0 findings"
below.

**What it is now.** Reference material and a known-wrong shape.
The composition code is salvageable and will be re-used when a
machine binds its authority at `create` time. The CLI surface
(`run`, agent-profile flags, PATH lookup for `claude`) is
removed in Milestone 1.

### Milestone 1 — Machine Lifecycle and Connection

> **Establish the minimum honest WasmMachine lifecycle: create
> a named machine, start it if necessary, connect interactively,
> disconnect without destroying it, reconnect, stop/start it,
> and destroy it. No workload-specific behavior. Claude Code
> becomes the first Milestone 2 workload.**

The first command Milestone 1 attempts is `wasmmachine create
dev`. Everything else is discovered by trying to make
`create` → `start` → `connect` → `disconnect` → `stop` →
`start` → `connect` → `destroy` honest, in that order.

**M1 does not need to pass either acceptance test.** It needs
to make `wasmmachine create dev` do something real and surface
the first thing that breaks.

### Milestone 2+ — "everything else follows from what breaks"

Open-ended. Milestone 2 is whatever Milestone 1's lifecycle
breaks dictate, with Claude Code as the first workload the
milestone validates against (Test B). We do not plan Milestone 3
before Milestone 2 ships.

## Scope boundary — what belongs in `wasmmachine/`

**In:** composition. Specifically:
- Argument parsing, machine-name validation, defaults.
- Machine registry: the record that `create` writes and
  `start`/`connect`/`stop`/`destroy` read. Where it lives on
  disk, what it serializes, how machines are named.
- Composing an `AuthoritySnapshot` from already-shipped
  substrate pieces (`wasmos-authority-model`,
  `wasmos-cosmonic-authority`, future identity + policy
  contributors) and binding it to a machine at `create` time.
- Capability-shaped presentation of the composed state to the
  operator (the same vocabulary the Inspector uses — Inspector
  Slice 2/3 are the renderers of record).
- Lifecycle orchestration: deciding which substrate piece
  answers each of `create`/`start`/`connect`/`stop`/`destroy`,
  and surfacing capability-shaped breaks when nothing does.
- Routing: calling the Inspector for presentation, calling
  broker/providers only through composed-authority surfaces,
  not through their internal types.

**Out:** anything that implements a new subsystem. Specifically:
- Firecracker lifecycle, microVM provisioning, rootfs
  management.
- Policy evaluation, Z3 integration.
- Storage engines, ZeroFS internals.
- WIT plumbing, component composition.
- TegmentumIAM internals.
- Any new runtime trait, protocol, or ABI.

The rule stands: *if we find ourselves implementing one of
those, Campaign II has discovered a substrate gap, which is a
finding, not a Campaign II deliverable.*

## Public surface discipline

- **No `wasmmachine/README.md` with a pitch** until the CLI
  does what the pitch says.
- **No edits to the WasmOS `README.md`** this campaign.
  Addressing §1 of the walk is a Campaign II output; the output
  arrives when the thin shell can honestly describe itself.
- The `wasmmachine/README.md` file today says essentially
  "Campaign II product shell; see this document for scope" and
  nothing more.

## Classification key (Campaign II specific)

Every milestone deliverable carries:

- **PASS** — the shell did the thing without reaching into the
  substrate.
- **PASS-WITH-FRICTION** — did the thing, with a noted rough
  edge in orchestration (naming, defaults, packaging).
- **SUBSTRATE-GAP** — could not satisfy the golden path without
  the substrate growing. This is a Campaign II output pointed at
  WasmOS; it does NOT get fixed inside `wasmmachine/`.
- **DISCOVERABILITY/INTEGRATION GAP** — the capability may
  already exist in the substrate; the Campaign II product
  shell has no path to it. Introduced 2026-10-07 after the
  prior-art audit found `MachineSpec` + `InstanceRecord` in
  the webmachine triad. Materially different from
  SUBSTRATE-GAP: the fix is wiring, not building. Guards
  against declaring a gap substrate-shaped when it is
  actually naming-shaped or dependency-graph-shaped.
- **SCOPE-VIOLATION** — attempted to fix something inside
  `wasmmachine/` that should have been a SUBSTRATE-GAP. Caught
  and reverted.

## Milestone 0 — findings

### M1 pivot — the product primitive is a machine, not an invocation

**What happened.** Milestone 0 built `wasmmachine run <agent>
<workspace>` and the audit for its first break (SUBSTRATE-GAP
M1-01) came back with a clean composition-boundary diagnosis.
Reviewing that result against the campaign's own operating rule
("expose capabilities, not mechanisms") exposed a shape error
one level upstream: the primitive isn't *governed invocation*,
it's *a machine*. Workloads run inside machines; the "give an
agent a sandbox" workflow is a lifecycle (`create → connect →
install → use`), not a single invocation.

**Why this matters.** The old framing led the shell toward a
per-invocation security envelope wrapped around every agent
process. The new framing consolidates authority on the machine
and treats agents as *ordinary software installed into it*.
That matches how VMs, containers, and dev environments actually
work, and it removes the Claude-specific special case the shell
was starting to accrete (agent profiles, PATH lookup for the
runner, `--allow-host` as an invocation-time flag).

**Scope consequence.** M1 pivots to Machine Lifecycle and
Connection (see Milestone 1 above). SUBSTRATE-GAP M1-01 is
retained as a technical finding but demoted from "M1
requirement" — it may re-emerge when a machine's `connect` or
in-machine `exec` needs to lower a program invocation through
the broker. If so, we will have proven *why* that translator is
necessary and exactly what contract it must satisfy. Not
before.

### SUBSTRATE-GAP M1-01 — governed invocation (demoted)

**Status.** Retained as a discovered technical finding from
M0's audit. **Not an M1 requirement** after the pivot. Expected
to re-promote when `connect` or in-machine process invocation
needs it.

**Shape.** WasmOS lacks — or WasmMachine cannot currently reach —
a single capability-shaped governed-invocation boundary that
accepts a workload plus composed authority and executes that
workload without inheriting host-user authority.

**Audit result (M1 investigation, 2026-10-07).** The primitive
is ~70% built on the execution side and 0% built on the
authority-consumption side.

Present:
- `wasmos-exec-broker` — `Broker::{acquire, execute, release}`
  with `ExecutionRequirement { runtime, architecture,
  environment, resources, network: NetworkPolicy, ttl }` and
  `Invocation { argv, cwd, env, stdin, timeout, workspace }`.
- `ExecutionProvider` trait — abstracts over local / firecracker
  / future providers.
- `wasmos-exec-provider-local` — spawns `tokio::process::Command`;
  enforces `NetworkPolicy::Offline` via Linux netns on Linux.
  Filesystem posture: **host-visible** (cwd set, nothing else).
- `wasmos-exec-provider-firecracker` — microVM + jailer + tap
  device enforces `NetworkPolicy::{Offline, CargoStandard,
  Custom(hosts)}`.

Missing:
- **The translator.** No code anywhere turns an
  `AuthoritySnapshot` into `(ExecutionRequirement, Invocation,
  filesystem-policy)`. The only consumers of `AuthoritySnapshot`
  today are presentation (`wasmmachine-inspect-{cli,web}`) and
  composition (`wasmmachine/`). The cosmonic adapter *produces*
  pieces of a snapshot; nothing *consumes* one for enforcement.
- **Filesystem authority as an enforced input.** The `workspace:
  Option<Arc<dyn Workspace>>` hook on `Invocation` is a
  *namespace* split (Workspace / Target / caches), not a *grant*
  surface (`/workspace` rw, `/tmp` rw, deny-the-rest). Local
  provider cannot enforce path grants without a mount-ns or
  chroot implementation that does not yet exist in-tree.
- **Identity authority as an enforced input.** The `urn:wasmmachine:*`
  identity on the snapshot is a label. Local inherits host uid;
  Firecracker uses `jailer_uid` from its own config.
- **Tool authority** has no provider-side surface at all.

**Mohabi is not the primitive.** `wasmos-host-engine-core` is a
host-side satisfier for the mohabi JS-engine component's custom
WIT imports (`host-callbacks`, `caller-realm-hook`,
`tegmentum:url/parser`, `tegmentum:case/convert`). Milestone 1
does not touch it. Milestone 1 is about `(workload, authority) →
execution`; mohabi is about `(component) → ran imports`.

**Open unknowns before Milestone 1 shape is set:**
- `crates/wasmos-exec-workspace/` and `wasi-fs-overlay/` — may
  already carry a filesystem-grant primitive that would shrink
  the Local-provider gap. Not yet read.
- Full `FirecrackerProvider::execute` body — may already have
  mount-config hooks that the shell does not need to invent.

**Headline.** The gap is a composition boundary, not a new
subsystem — *unless* Local-provider filesystem-grant enforcement
turns out to need a mount-ns implementation that doesn't exist,
in which case that one piece is substrate work.

**Scope-violation trap (first-order).** The translator
`AuthoritySnapshot → (ExecutionRequirement, Invocation,
filesystem-policy)` **must not live in `wasmmachine/`.** It
belongs in a substrate crate — candidates: a thin
`wasmos-governed-invocation` crate, or an addition to
`wasmos-exec-broker` where `ExecutionRequirement` already lives.
If this translator ends up in the product shell, Campaign II has
turned WasmMachine into a second substrate layer by accident.

**Target primitive** (names TBD; the shape is the contract):

```
runtime.spawn(
    Workload::Command { program, args, cwd },
    AuthoritySnapshot { filesystem, network, compute, identity, … },
) -> Execution
```

**What WasmMachine must NOT have to know** at the call site:
Firecracker lifecycle, jailer configuration, ZeroFS mount
layout, vsock plumbing, Mohabi orchestration internals,
component composition. If WasmMachine reaches for any of those,
the substrate has an architectural leak and the fix is on the
substrate side.

**Status at M0 close.** M0 composes the `AuthoritySnapshot` and
prints it. The shell then exec's the agent runner with cwd set
and nothing else enforced — the agent runs with the user's
authority until this primitive exists. Milestone 1 investigates
whether the substrate already has ~90% of this (Mohabi, the
runtime crate, host-engine-core, and whatever reads
`AuthoritySnapshot` today) and closes the composition gap, or
reports that the primitive genuinely does not exist yet.

**Milestone 1 is `Governed Invocation`, not `Mohabi
integration`.** Mohabi may be the implementation. Naming the
milestone after the mechanism would restore the exact
mechanism/product confusion Campaign II exists to prevent.

### Finding M0-F1 — `EphemeralVm` is a mechanism, not a capability

**Observed.** The M0 shell prints:

```
Compute
  ✓ WasmMachine runtime  (EphemeralVm)
```

`EphemeralVm` is a substrate implementation choice (lease a
microVM for the duration of the workload). The question the
operator is actually asking — *"what can this machine do, and
what can it see?"* — is answered in capability terms:

```
Compute
  ✓ Native execution
```

with the microVM-vs-container-vs-process decision below the
fold.

**Reinforced by the M1 pivot.** The user creates and refers to:

```
dev
```

not:

```
EphemeralVm(provider=firecracker, …)
```

Whether `dev` is backed by Wasm, Firecracker, a remote VM,
browser execution, or a hybrid is precisely the implementation
machinery the **machine abstraction exists to hide**. Any
public-facing WasmMachine vocabulary that surfaces a mechanism
name is a leak and gets caught here.

**Classification.** Architectural leak — not merely potential.
The §8 "Explainability" concern from Campaign I. The fix is a
vocabulary change in the shell's renderer and, if the leak
reaches the type level, in `wasmos-authority-model`'s `Compute`
variant. Addressed naturally in M1 because the lifecycle output
does not have a legitimate reason to say "EphemeralVm" — a
machine either exists or it doesn't.

### Finding M0-F2 — software is installed into a machine, not run by the shell

**Principle.** The shell must not know what Claude Code is.

A WasmMachine has software. Some of that software is agents;
some of it is `git`, `python`, `cargo`, the shell itself. All
of it reaches the machine the same way the operator reaches
any other machine's software: install it from inside, or
pre-provision it at `create`. The shell orchestrates `create`
/ `connect` / `install` as capability-shaped operations; it
does not route a Claude-shaped invocation specially.

**What the pivot invalidates in M0.**
- `wasmmachine run <agent> <workspace>` — gone. The command
  doesn't exist in M1. May re-appear as sugar once lifecycle is
  honest: `wasmmachine create dev --with claude --connect`
  decomposing to `create → start → install claude → connect`.
- Agent profiles baked into the shell (`claude` vs
  `claude-code`, `runner_cmd = "claude"`, `default_tools`) —
  gone. Software is installed, not registered as a shell-side
  profile.
- PATH lookup for `claude` from the shell — gone. The host's
  `claude` binary is irrelevant; what matters is the machine's.
- `--allow-host github.com` as an invocation flag — gone. The
  machine has a network grant, set at `create` and visible on
  `inspect`. Not a per-invocation knob.

**What the pivot preserves in M0.**
- `wasmos-authority-model` composition. The authority shape
  (filesystem, network, compute, identity, policy, session) is
  what a machine carries. It just binds at `create`.
- The Inspector vocabulary for capability-shaped output. Still
  the renderer of record. The subject changes from "an
  invocation" to "a machine."
- The scope boundary itself: `wasmmachine/` composes; it does
  not implement subsystems.

### Future substrate audit — "is there a durable-machine primitive?"

The audit done for the old M1 answered "where does
`AuthoritySnapshot` meet the broker?" That is the wrong
first-order question after the pivot. The new first-order
question is:

> **Does WasmOS have anything shaped like a durable, long-lived
> machine with lifecycle operations — or is everything today
> transactional and TTL-bounded?**

Known signals from the earlier audit:
- `wasmos-exec-broker` is transactional: `acquire → execute →
  release`.
- `WorkerLease` is nascent-machine-shaped but one-shot and
  TTL-bounded (`ExecutionRequirement.ttl`).
- `wasmos-exec-provider-firecracker` can produce a microVM that
  *could* persist, but the current driver treats it as a per-
  execution lifecycle.
- Nothing surfaces a persistent-machine abstraction yet.

**Not investigated.** The audit of
`crates/wasmos-exec-workspace/` and `wasi-fs-overlay/` was
deferred because the old M1 pointed there. The new M1 may or
may not care about them; let `wasmmachine create dev` tell us.
No speculative substrate reading until the lifecycle attempt
breaks against something concrete.

### M1 discovery questions

These are the product-driven substrate questions M1 is expected
to answer by trying. Not a checklist to resolve in advance —
each is a thing `wasmmachine create` / `start` / `connect` will
hit when it tries to be honest.

- What *is* created by `create`? A record? A rootfs? A VM? A
  pending reservation against a provider?
- Does the machine have durable identity across sessions, host
  reboots, provider restarts?
- What persists between `stop` and `start`? Filesystem? Running
  state? Open connections?
- What is the machine's filesystem — the host's `~/.wasmmachine`
  bind, a dedicated overlay, a ZeroFS-backed volume?
- What boots? Nothing (lazy)? A shell? An init process? A full
  OS?
- What does `connect` connect **to**? Over what transport?
- Is there a shell inside the machine? Where does it come from?
  How is it provisioned?
- Does SSH fit naturally, or is `connect` something else?
- Can a browser attach to the same machine the CLI attached to?
- What happens after `disconnect`? Does the machine keep
  running? Idle out?
- Can the machine survive `stop` / `start` without losing
  installed software and files?
- Where is machine authority first *established* (vs. merely
  described)? At `create`? At `start`? At each `connect`?
- Can I install ordinary software (`apt`, `curl | sh`, etc.)
  once connected, and does the machine have the network and
  identity authority to make that work?

## Milestone 1 — findings (first break of `wasmmachine create`)

Recorded 2026-10-07 after `wasmmachine create dev` ran
end-to-end. The command creates a state directory, writes a
`machine.json` record, and prints a capability-shaped summary.
It involves no substrate contact — pure disk I/O against the
operator's filesystem. That is deliberate for `create`
(declaration of intent) and is the reason the first substrate
break lands at `start`, not here. These findings are what
`create` *could not answer* without inventing something, or
what it exposed as model-shape mismatches.

### Finding M1-F1 — `IdentityState` is agent-centered

**Observed.** `wasmos-authority-model::IdentityState` requires
an `agent_urn: String`. A machine at `create` time has no
software installed and therefore no agent. The shell set
`agent_urn = ""` as the honest signal.

**Shape mismatch.** The authority model's identity shape was
earned when the primitive was an invocation (agent-in-a-sandbox).
Under the Milestone 1 model (machines as the primitive, software
installed into them), identity should be *machine-centered*:

```
IdentityState {
    machine_urn,
    software: Vec<SoftwareIdentity>,   // or similar
    session_urn: Option<_>,
    attestations,
    ...
}
```

An agent URN, if there is one, is one entry under `software`
when the machine has an agent installed and running.

**Classification.** SUBSTRATE-GAP M1-02 — type-level fix in
`wasmos-authority-model`. Does not get patched in `wasmmachine/`.

### Finding M1-F2 — `session_urn` does not belong at `create`

**Observed.** `IdentityState` requires `session_urn: String`.
`create` is not a session — the operator has not attached to a
running machine. The shell wrote
`session_urn = "session:create-<unix>"` to satisfy the type.

**Shape mismatch.** A session is a user's attachment to a
running machine. `create` happens before any such attachment
exists. `session_urn` is correctly required when the subject of
the authority is "this user, right now, interacting with this
machine", but it is nonsensical when the subject is "this
machine, at rest, as declared."

**Classification.** SUBSTRATE-GAP M1-03 — type-level. Likely
makes `session_urn: Option<String>` or splits the snapshot into
"declared authority" and "effective authority" shapes.

### Finding M1-F3 — `FilesystemGrant.backing_label` is unanchored

**Reclassification pending (2026-10-07):** the prior-art audit
found `rootfs_ref` / `disk_refs` / `snapshot_refs` on
`MachineSpec` in the webmachine triad. This may be a
DISCOVERABILITY/INTEGRATION GAP, not a SUBSTRATE-GAP:
the capability may already exist; the Campaign II shell has
no path to it. Pending the reconciliation read.


**Observed.** The shell declared `/root` with
`backing_label = "machine-rootfs"` and `/tmp` with
`backing_label = "ephemeral"`. No substrate concept of "a
machine's rootfs" exists. The labels are capability-shaped
strings pointing at nothing.

**Shape mismatch.** For an invocation, `backing_label` named
the host path a workspace was bound to — a real thing. For a
machine, the grant is a declaration of what the machine's
filesystem *will contain* once `start` provisions it. The label
is forward-referential and the substrate target does not
exist.

**Classification.** SUBSTRATE-GAP M1-04 pointed at *filesystem
provisioning*. The next real question: *does WasmMachine expose
a persistent-storage primitive, or is `machine-rootfs` a
substrate-side thing waiting to be built?* M0's deferred-audit
candidates (`wasmos-exec-workspace`, `wasi-fs-overlay`) become
relevant here, but on `start`'s terms, not on `create`'s.

### Finding M1-F4 — `start` demands a durable-machine primitive

**Reclassification pending (2026-10-07):** the prior-art audit
found `MachineSpec` + `InstanceRecord` + explicit lifecycle
states in the webmachine triad. This may be a
DISCOVERABILITY/INTEGRATION GAP, not a SUBSTRATE-GAP: the
durable-machine primitive may already exist; the Campaign II
shell has no path to it. Pending the reconciliation read.


**Observed.** The shell has nothing to orchestrate for `start`.
`wasmos-exec-broker` is transactional (acquire → execute →
release), `WorkerLease` is TTL-bounded. No substrate primitive
represents a machine that boots, runs idle, accepts
connections, survives disconnect, and persists state across
stop/start.

**Shape mismatch.** This is the real first break. `create`
writes a declaration; `start` must turn the declaration into a
running thing. Nothing in the substrate currently *is* that
running thing, and the existing primitives are the wrong shape
to grow into it (transactional ≠ durable).

**Classification.** SUBSTRATE-GAP M1-05 — the first-order
substrate gap of Milestone 1. The old M1-01 (governed
invocation) is a subset of this: once a machine is running,
*executing something inside it* reduces to the M1-01 translator.
But the lifecycle itself needs a surface that doesn't exist.

### Finding M1-F5 — "Classification" of a non-running machine is premature

**Observed.** `machine.json` has `"classification": "Restricted"`
even though compute is empty and the machine is not running.
The classifier is working off declared filesystem + network
alone.

**Shape mismatch.** Classification is a property of an
*effective* authority, not a declared one. A machine whose
`/root` is declared `rw` but is never provisioned has no
effective filesystem authority; calling it RESTRICTED is a
leak of implementation detail into vocabulary.

**Classification.** PASS-WITH-FRICTION. The classifier is
right about what it was handed. The vocabulary leak is in
*applying classification to declarations*. Fix: split
"declared classification" (what the machine would have) from
"effective classification" (what the machine currently has, 0
when not running). Deferred to the same type-level pass that
addresses M1-F1 / M1-F2.

### Finding M1-F6 — the machine-registry layout is a shell invention

**Observed.** `create` writes to
`$WASMMACHINE_STATE_DIR` / `$XDG_STATE_HOME/wasmmachine` /
`$HOME/.local/state/wasmmachine`, structured as
`machines/<name>/machine.json`. The shell made this up — the
substrate offers no machine-registry primitive.

**Shape mismatch.** None, yet. For now this is pure
orchestration (the shell deciding where its own records live).
It becomes a SUBSTRATE-GAP the moment two consumers need to
read the same registry (e.g. an in-machine agent asking "which
machine am I?" or a daemon enumerating machines independent of
the CLI). Watch for this on `start` and `list`.

**Classification.** PASS, with a flag: if a second consumer
appears, the registry contract should move to a substrate
crate before any mechanism-specific knowledge accretes in
`wasmmachine/`.

### Milestone 1 summary

- `create` works and does only `create`. ✓
- Substrate contact: none. First substrate break lands at
  `start` (M1-F4 / SUBSTRATE-GAP M1-05).
- Type-level shape mismatches surfaced: M1-F1, M1-F2, M1-F5.
  These are findings pointed at `wasmos-authority-model`, not
  at `wasmmachine/`.
- Filesystem provisioning (M1-F3 / SUBSTRATE-GAP M1-04) and
  durable-machine lifecycle (M1-F4 / SUBSTRATE-GAP M1-05) are
  the two substrate conversations M1.5 or M2 opens, depending
  on how we proceed.
- EphemeralVm leak (M0-F1) stayed hidden because `create`
  emits no compute grants. Will reappear the moment `start`
  composes a compute grant.

**Order of operations for the next decision.** The user chose
option 3 (narrow audit) followed by option 1 (attempt `start`).
Option 2 (fix the authority-model type shape) is deferred — the
empty `agent_urn = ""` scar is left visible until we know what
should replace it, which we will not know until a running
machine's identity has been forced into concrete shape by
`start`.

## Milestone 1 — narrow substrate audit

Scope: `crates/wasmos-exec-workspace/`, `wasi-fs-overlay/`, the
full body of `FirecrackerProvider::execute`. Three questions:

1. Does anything represent durable machine identity/lifecycle?
2. Does anything provide a persistent filesystem/rootfs that
   can be attached across executions?
3. How much of "start a machine" already exists hidden behind
   the transactional `execute` abstraction?

### A1 — nothing represents durable machine identity/lifecycle

The closest thing is `WorkspaceId(String)` in
`wasmos-exec-workspace`
(`crates/wasmos-exec-workspace/src/lib.rs:28`). It is a stable
per-project key whose storage survives drops — the doc comment
explicitly says *"dropping it does NOT destroy the underlying
storage"* at `:149`. But it is keyed to **project source**
(Workspace / Target / CargoRegistry / CompilerCache / Tmp), not
to a machine, and it has no lifecycle operations beyond open /
namespace / commit.

The Firecracker provider holds per-VM state in
`vms: Mutex<HashMap<LeaseId, LaunchedVm>>`
(`crates/wasmos-exec-provider-firecracker/src/lib.rs:160`), but
the key is `LeaseId`, not a machine URN; state is TTL-bounded
(default 1h, `:133`); and `release` purges it absolutely. Not
durable across leases.

Snapshot machinery is scaffolded —
`registry: Arc<wasmos_exec_snapshot::InMemorySnapshotRegistry>`
and `snapshot_dir: PathBuf` at
`crates/wasmos-exec-provider-firecracker/src/lib.rs:89,164` —
but **not wired** into `launch_vm` / `execute` / `release`.
Pending phase-7 work per the config comment at `:89`.

`wasi-fs-overlay` has no identity and no lifecycle.

### A2 — no persistent filesystem that attaches across executions

**`wasmos-exec-workspace`** persists on disk across lease
boundaries, keyed by `(WorkspaceId, Generation)`. Mechanically
close to what a durable machine's filesystem needs (keyed
storage, non-destructive drop, commit → new generation). But
the namespace is a **fixed five-way cargo-build split**
(Workspace / Target / CargoRegistry / CompilerCache / Tmp,
`crates/wasmos-exec-workspace/src/lib.rs:103`). A machine wants
`/root` with arbitrary content (installed packages, user state,
config files). **Shape mismatch**: reusable persistence
mechanics under the wrong vocabulary.

**Firecracker's rootfs is ephemeral.**
`materialize_rootfs(template, overlay, cow)` at
`crates/wasmos-exec-provider-firecracker/src/lib.rs:209`
produces a per-VM rootfs from a fixed template at acquire; the
`teardown` path at `:307` deletes it absolutely. The
`Overlayfs` CoW variant at `:107` is the only variant that
*could* retain state (the overlayfs upperdir would survive if
the delete were skipped) but no code path keeps it.

**`wasi-fs-overlay`** is a compose-time decorator between two
`overlay-fs:backing` provider imports — union-mount reads +
copy-up writes + whiteout deletes. Right-shape **only if the
machine itself is a Wasm component** consuming
`wasi:filesystem`. Wrong layer for a microVM realization.

### A3 — Firecracker constructs-and-destroys per lease

The transactional `execute(lease, invocation)` signature does
not hide a richer lifecycle inside: the body
(`crates/wasmos-exec-provider-firecracker/src/lib.rs:382`) is a
vsock RPC into an **already-booted VM**. The actual lifecycle
sits in `acquire` → `launch_vm` at `:179` (CID alloc, API
socket, rootfs materialize, Firecracker spawn, 6-PUT API boot
sequence, kernel cmdline cap-token bake-in, vsock readiness)
and `release` → `teardown` at `:299` (kill via dropped child,
overlay + sockets deleted). The VM is **not** paused /
snapshotted / resumed between executes within a lease; across
leases there is nothing retained.

**The `WorkerLease` is already the closest thing in-tree to a
`RunningInstance`.** It holds one running VM across multiple
`execute` calls. The gaps between a lease and a RunningInstance
are specific and small in surface area:

| RunningInstance needs                              | WorkerLease has                            |
|----------------------------------------------------|--------------------------------------------|
| machine-URN-keyed identity                         | lease-id-keyed identity                    |
| indefinite lifetime (survives disconnect)          | TTL-bounded (default 1h)                   |
| retained rootfs across leases                      | rootfs materialized/destroyed per lease    |
| realization substrate interchangeable per machine  | fixed to the provider that produced it     |

### SUBSTRATE-GAP M1-07 — persistence seam between leases

The substrate needs an identity-keyed store (`machine_urn` →
rootfs delta + metadata, and some lightweight runtime state)
that `acquire` can seed from and `release` can commit back to.
This is a *small* substrate change in surface area but
load-bearing: it is what turns a `WorkerLease` into a thing
that can realize a `RunningInstance`. Specifically:

- A machine registry primitive (likely a substrate crate — not
  in `wasmmachine/`).
- An `acquire_for(machine_urn, ...)` seam on broker/provider.
- A `release_commit(lease, machine_urn)` seam on broker/provider.
- A persistent rootfs backing (one candidate: wiring the
  existing Firecracker snapshot scaffolding; another:
  retaining the `Overlayfs` upperdir keyed by `machine_urn`).

### SUBSTRATE-GAP M1-08 — rootfs namespace is wrong for OS-shape

`wasmos-exec-workspace`'s cargo-build namespace cannot hold a
machine's `/root`. A general-purpose rootfs namespace (likely
just a `(machine_urn, path)` keying with no shape constraint)
would let the existing persistence mechanics be reused. Fix is
in `wasmos-exec-workspace` (add a namespace variant / loosen
the trait) or in a new sibling crate — a substrate decision,
not a `wasmmachine/` one.

## Milestone 1 — prior-art audit

Scope: `crates/wasmos-machine/` and the nested `wasm-machine/`
workspace (`webmachine-types`, `webmachine-daemon`,
`webmachine-controld`, `webmachine-execd`).

### `crates/wasmos-machine/` — off-axis

`BootstrapCapabilities` + `MachineGraph`. Answers *"what
hardware did WasmOS boot on?"* — a one-shot capability probe
at init time, per ADR-0006 §7–§8. The word "machine" here
means *host hardware/runtime being bootstrapped onto*, not a
WasmMachine instance. No identity, no lifecycle, no persistence.

**Classification.** Related but off-axis. Different "machine"
meaning. Not prior art for Campaign II.

### `wasm-machine/` webmachine triad — substantial prior art

Two tracks in this nested workspace:

- v86 ports (`v86-component`, `v86-core`, `v86-devices`,
  `v86-posix-*`, `v86-fs-host`) — Pentium emulator compiled to
  Wasm. Below-the-fold realization substrate.
- **The webmachine daemon triad** — `webmachine-types`,
  `webmachine-daemon`, `webmachine-controld`, `webmachine-execd`.

The triad's vocabulary **is a direct match** for Campaign II:

- `webmachine-types/src/machine.rs:9` —
  ```
  MachineSpec {
      schema_version, name, machine_id,
      capability_profile, kernel_ref, rootfs_ref,
      disk_refs, snapshot_refs, tool_refs, restore_policy,
      vtpm_binding, network_attachments, network_policy,
      policy_ref, deployment_hints,
  }
  ```
  with `machine_id = blake3(spec)` (content-addressed).
- `webmachine-types/src/instance.rs:4` —
  ```
  InstanceState ::= Admitted | Materializing | Starting
                  | Running | Stopping | Stopped | Failed
                  | Denied | Queued
  InstanceRecord { instance_id, machine_id, state,
                   exit_code, error }
  ```
- `webmachine-daemon` CLI subcommands: `Daemon`, `Machine`
  (lifecycle), `Transport` (migrate machine host-to-host),
  `Cache`, `Package`, `Run`.
- `controld` — control plane (identity, policy, admission,
  placement).
- `execd` — multi-tenant cell host.
- WireGuard overlay for inter-daemon transport.

### The identity collisions

**`MachineSpec` ≈ Campaign II "WasmMachine (declared)".**
Content-addressable, persistent, holds declared authority
(`capability_profile`, `network_policy`), persistent storage
refs (`rootfs_ref`, `disk_refs`, `snapshot_refs`), identity
(`vtpm_binding`). The `MachineSpec` schema is cleaner and
richer than the `machine.json` the Milestone 1 shell wrote.

**`InstanceRecord` ≈ Campaign II `RunningInstance`.** Separate
`instance_id`, back-reference `machine_id`, lifecycle state.

**The declared/effective-authority split Campaign II reasoned
toward in response to M0-F1 and M1-F5 is already a type-level
distinction in the webmachine triad.** The split is not a new
Campaign II concept; it is a rediscovery of existing in-tree
modeling.

### Status

Cargo.toml comments reference a "2026-09-16 port to
wasmos-runtime-api"; the triad references
`wasm-machine/docs/wasm-machine-follow-on.md`. These signals
suggest **active recent work, not abandoned prior art**.

### SUBSTRATE-GAP M1-09 — Campaign II has been reasoning about an abstraction that already exists in-tree

**Classification.** Not a substrate gap in the usual sense (the
substrate has the thing — Campaign II did not know). The
"gap" is reconciliation: `wasmmachine/` and the webmachine
triad model the same primitive. One is the product shell, the
other is… likely also product-adjacent, since it has operator
CLI subcommands.

**Immediate consequence.** `wasmmachine start dev` must not be
implemented before this is reconciled, under the campaign's
own operating rule:

> *Prefer orchestration, naming, defaults, packaging, and
> hiding machinery over implementation. No new capability
> unless an existing subsystem cannot satisfy an observed
> requirement.*

If the webmachine triad can satisfy "start this named machine
and return a RunningInstance," Campaign II's job is to
*orchestrate* it, not to reimplement it.

### Pending — docs the audit did not read

Audit recommended one more bounded read before implementation:

- `wasm-machine/docs/golden-path.md`
- `wasm-machine/docs/machine-storage-model.md`
- `wasm-machine/docs/operator-ux-v1.md`

These likely state the triad's intended product UX, which
determines whether Campaign II's acceptance tests A and B are
already (partially) solved by work in flight — and whether
`wasmmachine` is a renaming of `webmachine-daemon`, a UX layer
on top, or genuinely different.

## Milestone 1 — reconciliation read

Scope: `wasm-machine/docs/golden-path.md`,
`machine-storage-model.md`, `operator-ux-v1.md`. One question:
*Can the existing webmachine stack serve as the substrate
behind the WasmMachine product abstraction Campaign II
independently derived?*

### Headline

**Shared vocabulary; different product model.** Webmachine is
prior art on **content-addressed one-shot machine execution
and transport**, not on **durable interactive lifecycle with
install-after-connect**. The matching type names
(`MachineSpec`, `InstanceRecord`, `InstanceState`) hide
different usage models underneath.

### Four extractions

**Operator.** A developer or operator moving the same machine
artifact between hosts for verifiable execution. Fleet and
supply-chain concerns are first-class; interactive-use-of-a-
living-machine is absent.

**Lifecycle.** `define → seal → (bundle → transport → ingest)?
→ admit → run → report`. Transactional. `run` is one-shot:
resolve → admit → materialize → attach → execute → report
exit code. `InstanceState` enum exists but is not exercised as
a long-lived entity in the docs.

**CLI / product surface.** `webmachine seal`, `webmachine run
[--target …] [--dry-run] [--json]`, `webmachine bundle
{create, inspect, dehydrate, ingest}`. Eight target kinds
(local, ssh, docker, kubernetes, fly, cloudflare, ec2, nomad).
No `connect`, no `start` disjoint from `run`, no `stop`, no
interactive attach. Future shape confirms this: `run / publish
/ pull`, not lifecycle operations.

**Vocabulary leaks.** Fewer than expected at the operator
surface — docs are capability-shaped where they can be
(`capability_profile.{filesystem,network,compute,repository}:
bool`, `trust_mode: strict|standard|development`). Leaks
observed: `kernel_ref` with `application/x-bzimage`; `rootfs_ref`
with `application/x-cpio`; `blake3:` digest prefixes;
`WasmtimeDirect` vs `RemoteSsh` execution-strategy names. The
*boolean-shaped* `capability_profile` is the bigger product
mismatch, not a leak per se — Campaign II needs grant-shaped
authority (`/workspace rw`, host list), not a boolean per
category.

### Reconciliation table

Columns: Campaign II concept → WebMachine concept → verdict.
Verdict ∈ {**usable-as-is**, **adapt**, **replace**,
**unresolved**}.

- machine identity → `machine_id = blake3(spec)` →
  **usable-as-is**.
- observed authority → workflow report + `chain_digest` →
  **usable-as-is**.
- WasmMachine (durable, declared) → `MachineSpec` (sealed
  artifact) → **adapt**.
- declared authority → `capability_profile` (boolean) →
  **adapt** (grant-shaped vs bool).
- RunningInstance → `InstanceRecord` → **unresolved** (type
  exists; usage pattern isn't durable).
- machine lifecycle states → `InstanceState` enum →
  **unresolved** (shape matches; no demonstrated multi-run
  persistence).
- persistent filesystem / rootfs → `rootfs_ref` + `disk_refs
  {mode: "read-write"}` → **unresolved** (artifact refs exist;
  across-runs mutation story not in these docs).
- effective authority → implicit in `plan_deployment`
  admission result → **adapt** (admission diagnostics exist;
  no stable "effective snapshot" record).
- `wasmmachine create` → nothing → **replace** (webmachine has
  no equivalent; `seal` produces identity but not a persistent
  registered machine).
- `wasmmachine start` → `webmachine run` → **replace** (`run`
  is `start+exec+stop` fused).
- `wasmmachine connect` → nothing → **replace**.
- interaction surface → captured stdout of one-shot run →
  **replace**.
- software installed into a machine → `tool_refs` baked into
  `MachineSpec` at seal → **replace** (pre-package vs install-
  after-connect — materially different models).
- agent-shaped special case → agent tool ABI + workflow
  harness (`operator-ux-v1`) → **adapt** (webmachine treats
  agents as workloads whose outputs you inspect, not as
  software installed into a machine).

### Final answers to the three explicit questions

- **Can `wasmmachine start dev` consume the existing stack
  as-is?** **No.** No `start` disjoint from `run`, no
  `connect`, no durable-instance surface. The `InstanceRecord`
  type exists but is not exercised as a long-lived entity.
- **Does it require webmachine-side change?** **Yes.** Either
  (a) a new API seam —
  `materialize_persistent(spec) → InstanceHandle`,
  `attach(handle)`, `stop(handle)` — layered over the existing
  admission + resolution, or (b) a durable instance registry so
  `InstanceRecord` outlives one `run`. Shape: new public API on
  controld/execd, not just documentation.
- **Does webmachine's UX conflict with Campaign II's
  acceptance tests?** **Test A material conflict** — no
  `connect`, no persistent-across-sessions. **Test B harder
  conflict** — `tool_refs` sealed into spec is incompatible
  with "install Claude Code inside after connect". **Campaign
  II is not merely the missing product UX; the underlying
  lifecycle model differs.**

### Prior-art-as-product flag

The webmachine docs **do** present as the product itself. The
operator surface and `operator-ux-v1` explicitly address
operators. The right framing is **two products overlapping
in vocabulary with different lifecycle models**, not
product-over-internal-control-plane. This is the correction
the earlier flag deserved.

### Impact on earlier findings

- **M1-F3** (`FilesystemGrant.backing_label` unanchored) and
  **M1-F4** (`start` demands durable-machine primitive)
  reclassify as **part DISCOVERABILITY, part SUBSTRATE**: the
  type shapes exist (`MachineSpec`, `InstanceRecord`,
  `rootfs_ref`), but the durable/interactive usage of them
  does not. Campaign II does not build from scratch; it
  **extends**.
- **SUBSTRATE-GAP M1-07** (persistence seam between leases)
  survives in sharper form: webmachine's `InstanceRecord` is
  the shape, but it is not persisted beyond one `run`. The
  seam goes between `run`s, not between leases, and it
  specifically needs `materialize_persistent / attach / stop`
  on the webmachine daemon side.
- **SUBSTRATE-GAP M1-08** (rootfs namespace wrong for
  OS-shape) survives but shifts target: webmachine already has
  OS-shaped artifact refs (`rootfs_ref` + ext/cpio), so the
  namespace is right; the gap is now "does any
  `rootfs_ref`-backed storage retain writes across runs?"
  which the docs did not resolve.

### SUBSTRATE-GAP M1-11 — no capability-provisioning seam

**Shape.** When `wasmmachine start dev` tries to reconcile a
machine's desired capabilities (`--with claude`) with a running
substrate, there is no place to put the installed software.
Software installation into a durable machine's persistent
storage requires one of:

- a running environment to install into — chicken-and-egg;
- a shared package layer exposed by the substrate — not present;
- component-level composition — applies only to Wasm-component
  realizations.

None are wired for durable WasmMachines.

**Discovered by.** `wasmmachine start dev` M1 run, 2026-10-07.
The declared/realized split made this honest: `create` records
intent, `start` discovers the substrate cannot make that intent
true. The gap would have been invisible under the earlier
"install at create" framing because `create` had no path to
install either; the declarative model forced it to the right
layer.

**Classification.** SUBSTRATE-GAP, downstream of the durable-
machine primitive (SUBSTRATE-GAP M1-07). Does not get fixed
inside `wasmmachine/`.

### SUBSTRATE-GAP M1-10 — authority shape is boolean, not grant-shaped

`webmachine-types::capability_profile` has
`filesystem: bool`, `network: bool`, `compute: bool`,
`repository: bool`, plus a resource block. Campaign II needs
`/workspace rw`, `/tmp rw`, deny-the-rest; `allow github.com`
on 443, deny the rest. The webmachine shape cannot express
these without extension. This is a webmachine-side type
widening, not something `wasmmachine/` fixes.

### Decision — four shapes, pending user call

A. **Fork webmachine's types, build Campaign II's lifecycle.**
   Reuse `MachineSpec` (with `capability_profile` extended to
   grant-shaped), reuse `InstanceState`, add
   `start/connect/stop/destroy` surface and the persistence
   seam in `wasmmachine/`. Clean separation between the two
   products.

B. **Extend webmachine with a durable+interactive public
   API.** Add `materialize_persistent / attach / stop` as
   substrate surface on controld/execd and widen
   `capability_profile` to grant-shaped. `wasmmachine start
   dev` orchestrates that. One lineage; requires work in
   another author's crate.

C. **Build Campaign II independently of webmachine.** Likely
   rebuilds admission, identity, transport. Discouraged by
   the operating rule.

D. **Pause and question Campaign II's premise.** Is "durable
   machine with install-after-connect" the actual product, or
   has webmachine already answered this with "sealed machine,
   one-shot run" + "ordinary workflows are agent-shaped
   workloads"? Two authors reasoning from the same substrate
   converged on different models — worth re-examining before
   building either.

## Milestone 1 — product-model checkpoint (2026-10-07)

The reconciliation forced a product-model question that A/B/C
could not answer without first being answered. **D ran as a
checkpoint — not a retreat from Campaign II, a stop-and-ask —
and the answer selected A (with reuse, not forking, as the
rule).** B was specifically rejected.

### Decision — WasmMachine is a durable, mutable, interactive machine

> **WasmMachine is a durable, mutable, interactive machine
> abstraction. Its identity persists independently of its
> current runtime instance, configuration digest, filesystem
> contents, installed software, and user sessions. Users
> create machines, start them, connect to them, modify them,
> disconnect, stop them, and later resume them.**
>
> **WebMachine remains a distinct sealed, content-addressed
> execution abstraction. Campaign II may reuse compatible
> substrate primitives but will not extend WebMachine's
> transactional lifecycle into a durable-machine lifecycle
> merely to avoid introducing a separate abstraction.**

The decisive test the decision rests on:

```
I create dev.
I connect to dev.
I type commands.
I install something.
I disconnect.
Tomorrow I reconnect to dev.
What I installed is still there.
```

If we cannot do that, calling the abstraction a *machine*
starts becoming misleading.

### Why B was rejected

`materialize_persistent()` layered over `MachineSpec` pulls
webmachine's elegant transactional abstraction into an
ontology it wasn't designed for. Downstream:

- `MachineSpec` is no longer actually immutable (mutable disk
  state lives somewhere else).
- `machine_id = hash(spec)` stops identifying the thing the
  user thinks of as "my machine" (the user's dev survives
  config changes; the hash doesn't).
- `InstanceRecord` acquires durable semantics it was not
  designed to carry.

The transactional ontology is correct for its own product. We
leave it unchanged.

### Future complementarity (not now)

The two products may converge later via explicit operations
between them —

```
wasmmachine snapshot dev     → immutable artifact
webmachine seal …
```

or

```
sealed WebMachine artifact   → instantiate as durable WasmMachine
```

— but *not now*. That is the seductive architecture work
Campaign II's operating rule exists to prevent.

## WasmMachine identity model

Added 2026-10-07 as part of the product-model checkpoint.

Durable mutable identity cannot be the hash of an initial
specification. The reconciliation table's row
`machine_id = blake3(spec)` → **usable-as-is** is wrong for
WasmMachine's needs. The identity decomposition instead is:

- **`machine_id`** — stable durable identity of the machine.
  Does not change when configuration changes, when state
  changes, when software is installed, when the machine is
  snapshotted, when a different instance realizes it, when a
  user attaches, when the machine is stopped and restarted.
- **`machine_spec`** — the current desired configuration.
  Mutable. The spec is what `create` writes and what a future
  `configure` would change.
- **`spec_digest`** — content identity of the current
  `machine_spec` at a point in time. Changes when the spec
  changes. Useful for reproducibility and for noticing drift.
  This is webmachine's `machine_id`, repurposed as a *spec*
  identity rather than a *machine* identity.
- **`instance_id`** — identity of the current particular
  realization. Belongs to a `RunningInstance`. A machine can
  have many `instance_id`s across its lifetime.
- **`snapshot_id`** — content identity of a captured machine
  state (filesystem + metadata). Immutable per snapshot.
- **`session_id`** — identity of a user's attachment to a
  running instance. Multiple sessions per instance in
  principle; one at a time in practice until that's an actual
  requirement.

Reconciliation row corrected: `machine_id` is **replace**
(must be stable across spec changes); `spec_digest` is where
webmachine's `blake3(spec)` is **usable-as-is**.

## WasmMachine capability lifecycle

Added 2026-10-07 as part of the product-model checkpoint.
Terminology refined later the same day: `create` is
*declarative*, not imperative.

A machine can declare capabilities with desired-state intent
without being imperatively configured. The split is between
**machine lifecycle** (create / start / connect / …) and
**capability lifecycle** (desired / provisioned / running).
The two compose cleanly.

### Declare at `create`; realize at `start`

`create` **establishes the durable machine and its desired
state.** It does *not* promise that software has already been
physically installed. The CLI shape is declarative:

```
wasmmachine create dev --with claude --startup ssh
```

means *"machine `dev` is created with Claude and SSH declared
as capabilities that must be provisioned before the machine
becomes ready; SSH is also declared to be launched when the
machine starts."* It does NOT mean "Claude has been installed
onto dev's disk." Installation is a realization strategy; the
spec does not care about strategy.

`start` is the **reconciliation point** between desired state
and realized state:

```
machine spec
    │
    ├── desired capabilities
    ├── startup capabilities
    ├── authority
    └── storage
          │
          ▼
       START
          │
          ├── materialize execution environment
          ├── attach/provision persistent storage
          ├── reconcile desired capabilities
          ├── establish effective authority
          ├── launch startup capabilities
          └── expose connection endpoints
          │
          ▼
        READY
```

### Three capability states

- **Desired** — the capability is declared on the machine.
  Written by `create` or by `wasmmachine capability add` (not
  yet implemented). Persists on the record. **This is the
  only authoritative specification field.**
- **Provisioned** — the capability is physically installed /
  materialized into the machine's persistent state.
  Reconciled at `start`. **An observation, not a spec field.**
- **Running** — the capability is currently executing inside
  the RunningInstance. True for startup capabilities after
  `start` and for on-demand capabilities after a user
  invokes them. **An observation, not a spec field.**

### Observations vs. specification

Added 2026-10-07 after M1 `start` smoke-tested. The three
states look symmetric but they are not: **Desired is
authoritative, Provisioned and Running are observations.** The
durable record says:

```
claude.desired = present
ssh.desired    = present
startup        = [ssh]
```

while the reconciler determines:

```
claude.provisioned = ?
claude.running     = ?
ssh.provisioned    = ?
ssh.running        = ?
```

Keeping `provisioned` and `running` out of the authoritative
spec prevents the machine record from acquiring two competing
sources of truth. The reconciler is the single place that
answers the observed questions; the spec is the single place
that declares desired state.

### One reconciler, many entry points

The desired-state model gives a strong consequence: there is
**one reconciler** reached from every entry point.

```
wasmmachine create dev --with claude
      → sets desired → reconcile

wasmmachine capability add dev postgres   (future)
      → sets desired → reconcile

wasmmachine start dev
      → reconcile (nothing changed; apply current desired)

inside the machine: capability change propagated out  (future)
      → sets desired → reconcile
```

If each of these converged on a different implementation,
there would be a second provisioning architecture per entry
point. They don't. That is a strong indication the model is
right.

### Expected observation combinations

Every combination of (Desired, Provisioned, Running) is
reachable and has a meaning:

| Desired | Provisioned | Running | Meaning                                    |
|---------|-------------|---------|--------------------------------------------|
| Present | Yes         | Yes     | healthy desired state                      |
| Present | Yes         | No      | installed but stopped                      |
| Present | No          | No      | provisioning required                      |
| Absent  | Yes         | No      | deprovisioning required                    |
| Absent  | Yes         | Yes     | shutdown + deprovision required            |
| Absent  | No          | No      | not present, not wanted (default absent)   |

The reconciler's job is to drive observations toward the
corresponding Desired state. The shell's job is to make the
operator's intent (both forms of change — the CLI and
intra-machine) hit that reconciler. **A reconciliation
system, not a pile of imperative lifecycle commands.**

A capability may be any combination of these. Examples:

- `claude` — desired, launched on demand after connect (user
  types `claude`).
- `claude` with `--startup claude` — desired, launched at
  machine-start.
- `ssh` — desired + launched at machine-start.
- `cargo` — desired, on-demand.

### Inspector output shape (target)

The three-state model becomes directly visible per capability:

```
Capabilities

claude
  Desired       Present
  Provisioned   No
  Running       No

ssh
  Desired       Present
  Provisioned   No
  Startup       Enabled
  Running       No
```

After a successful `start`:

```
claude
  Desired       Present
  Provisioned   Yes
  Running       No

ssh
  Desired       Present
  Provisioned   Yes
  Startup       Enabled
  Running       Yes
```

### Desired-state model, not imperative-event model

Later changes operate on desired state. There is no special
path for "wasn't present at creation":

```
wasmmachine capability add dev cargo
```

changes desired from `[claude] → [claude, cargo]`. The next
reconciliation provisions `cargo`. Removal is symmetric:
`desired: [claude]` with `realized: [claude, cargo]` means
reconciliation has something to remove or disable (subject to
each capability's semantics).

### Declarative creation form (shape, not committed syntax)

```yaml
name: dev
capabilities:
  - git
  - python
  - claude
  - cargo
startup:
  - ssh
  - claude
```

### Capability-shaped, not package-shaped

A capability is an operator-level concept. Its *realization*
is a substrate concern.

- `claude`     → installed software
- `ssh`        → machine service
- `cargo`      → remote/native execution service
- `browser`    → Wasm component
- `github`     → authenticated external service
- `filesystem` → substrate facility

The machine asks for the capability; WasmMachine determines
how it is realized. **Expose capabilities. Hide mechanisms.**

### Reconciles the webmachine `tool_refs` conflict

Webmachine's `tool_refs` baked into the sealed `MachineSpec`
is a legitimate *provisioning* mechanism — the mistake for
WasmMachine would be making that the *only* way software can
enter the machine and sealing the result forever. Durable
machines must support both pre-provisioned capabilities AND
install-after-connect.

Reconciliation row updated: `tool_refs` → `provision:
capabilities[]` is **adapt** (declarative provisioning), with
install-after-connect as the parallel path. Not **replace**.

## Milestone 1 — slice 2 findings (reconciler against the substrate)

Slice 2 implemented `wasmmachine start <name>` as an
observe → diff → realize → observe reconciler. Scope: no new
runtime capability inside the product shell. Every requirement
the shell could not realize had to become a precise
outward-pointing finding, not a quietly-synthesized observation.

Both acceptance scenarios compile, run, and return NOT READY
on every requirement that depends on substrate the tree does
not yet have. The reconciler never flips an observation to
true, never mutates `machine.json`, and the second invocation
is byte-identical to the first — idempotence falls out of the
reconciler being read-only w.r.t. the authoritative record and
honest about what cannot be observed.

The runs produced four new findings, each the same shape as
earlier substrate gaps but seen through the reconciliation
lens. They do not add new substrate problems; they confirm the
earlier ones from the only angle that could falsify them —
*actually asking the running system to realize them*.

### SUBSTRATE-GAP M1-12 — no durable-machine realization primitive

**What the reconciler saw.** `Need::Compute` cannot be
discharged. The shell has no in-tree provider for "turn a
machine_id into a running thing addressable by that same
machine_id after a stop/start cycle."

**Why this is distinct from earlier findings.** M1-F4 /
SUBSTRATE-GAP M1-05 named this abstractly from the shell side
("`start` demands a durable-machine primitive"). The webmachine
prior-art audit then flagged in-tree the shape of a
*transactional* execution lifecycle — WorkerLease ≈
RunningInstance, materialized-and-destroyed. M1-12 is the same
gap from the *reconciler* lens: the diff between "desired:
machine realized" and "observed: machine realization Absent"
produces exactly one capability-shaped need, and nothing in
the tree today provides it.

**Classification.** SUBSTRATE-GAP. Durable-machine realization
is the first-order fix; everything else in M1 is downstream of
it (nothing to probe, nothing to attach to, no state to
survive).

**How to apply.** Any attempt to make `start` pass acceptance
must bring the durable-machine primitive into the substrate
first, under the capability-provisioning seam named by M1-11.
It must not live inside `wasmmachine/`.

### SUBSTRATE-GAP M1-13 — no re-attachable persistent filesystem

**What the reconciler saw.** `Need::PersistentFilesystem` cannot
be discharged. The reconciler probes for a materialized
`rootfs/` under the machine's state directory as the only
shell-side evidence of realization, and finds `Absent`. Even
with Firecracker providers in-tree, materialization is
per-lease, not per-machine.

**Why this is distinct.** This is M1-07 (persistence seam
between leases) and M1-08 (rootfs namespace is wrong for
OS-shape) seen as a reconciler need, not an architectural
diagnosis. The reconciler names the capability-shaped
requirement, not the mechanism; the fix choice (persisted
snapshot, overlayfs, Firecracker drive-reuse) is a provider
concern.

**Classification.** SUBSTRATE-GAP. Prerequisite for anything
labeled "capability provisioning survives a restart."

### SUBSTRATE-GAP M1-14 — no capability-provisioning seam into persistent state

**What the reconciler saw.** `Need::Capability("claude")` and
`Need::StartupCapability("claude")` both fall out of the diff
whenever a capability is declared with `--with`. Neither can be
discharged: there is no path by which "install this software
into the machine's durable rootfs" lands as a provider action.

**Why this is distinct.** M1-11 named the missing seam from the
substrate-audit side. M1-14 is the demand side of the same
gap: given a declared machine with `--with <cap> --startup <cap>`,
the reconciler produces exactly the two needs M1-11 says
nothing can satisfy. The slice-2 output is the first time the
gap has been forced through the reconciler, so it is now
reproducible in-process (`wasmmachine start dev` on a
`--with claude` machine prints `capability:claude  No provider
available [M1-14]`).

**Classification.** SUBSTRATE-GAP. Downstream of M1-12 (nothing
to provision *into* until the durable machine exists). The
`startup-capability` need is downstream of both — launching
inside a running instance that does not yet exist.

### DISCOVERABILITY-INTEGRATION-GAP M1-15 — observation primitives are missing

**What the reconciler saw.** The observer could only honestly
return `Absent` or `Unknown` for every machine-level and
capability-level fact. "Effective authority" and per-capability
`provisioned` / `running` resolved to `Unknown (no running
instance to probe)` — not because they cannot be known, but
because there is no running instance *and* no provider API
through which the shell could ask "what capabilities are
provisioned?" or "what is this running instance's effective
authority?" even if one existed.

**Why this is a distinct finding.** M1-12/13/14 are gaps in
*realization*. M1-15 is a gap in *inspection*. Both are
needed: a reconciler without a probe cannot detect convergence
after an action, which breaks the second half of the loop
(observe → diff → realize → *observe*). Today the second
observation is a no-op because no action can succeed; once
providers exist, the shell will have no API to confirm what
they realized.

**Classification.** DISCOVERABILITY-INTEGRATION-GAP. Not a
missing capability; a missing boundary between the product
shell and the running substrate for the question "what is
true right now?"

**How to apply.** Any substrate seam that lands under M1-11
should carry an observation twin: a read-only API that lets
the reconciler see what the provider realized, keyed by
machine_id, with no shell-side cache. Observation must not
infer from the record.

### Reconfirmed earlier findings

- **SUBSTRATE-GAP M1-01** (effective authority is declared
  but never enforced) came up again as `Need::EffectiveAuthority`
  with `NoProvider [M1-01]`. No change — slice 2 just made it
  reproducible under reconciler output rather than reading-only.
- **SUBSTRATE-GAP M1-11** (no capability-provisioning seam) is
  the substrate twin of M1-14 above; the reconciler lens
  confirmed it exactly, no softening required.

### What slice 2 proved about the product model

The invariant "Desired is authoritative configuration;
Provisioned and Running are observations" survived first
contact with implementation. The reconciler never had to tell
a convenient lie to produce a usable output. Every
unrealizable requirement surfaced as an outward-pointing
finding tagged with a substrate ID; the shell did not quietly
synthesize a running state, did not persist an observation,
and did not change desired state.

The reconciler shape (observe → diff → realize → observe) is
reusable for `connect`, `stop`, `resume`, and `destroy` — each
is a different entry into the same loop with a different
Desired. Milestone 1's remaining lifecycle verbs do not need
new scaffolding; they need the substrate seams named above.

## Milestone 1 — slice 3 findings (durable-machine realization)

Slice 3 built the ownership root the earlier slices named without:
a long-running wasmmachine-local daemon that owns runtime
realizations, keyed by machine URN, with a UDS HTTP boundary at
`<state>/daemon.sock`. The reconciler of slice 2 is unchanged in
shape; its `Need::Compute` now routes to the daemon, and its
`observe()` consults the daemon rather than synthesizing
`Unknown`. The campaign invariant (Desired on disk, Provisioned
and Running are observations) survives this round unchanged.

### Partially resolved

- **M1-12 (durable-machine realization primitive) — PARTIAL.**
  The daemon crate `wasmos-machine-daemon` is the new primitive.
  It owns a `HashMap<MachineUrn, Realization>` live index that
  is explicitly NOT an authoritative machine registry
  (`machine.json` on disk remains authoritative Desired; daemon
  crash means the index is lost, next `start` observes `Absent`
  and re-realizes). The `WasmtimeChildRuntime` backend
  (cross-platform) spawns `wasmtime run sentinel.wat` with
  stdin held open by the daemon; the sentinel blocks in
  `fd_read` and dies with the pipe. Lifetime falsifier: a
  second `wasmmachine start bare` from a fresh shell observes
  the same instance_id and PID that the first created. The
  FirecrackerRuntime (Linux-only) is a scaffold with explicit
  `Unavailable` return — slice 3b lands the honest wrapper on
  a Linux + KVM host.

- **M1-15 (observation API) — PARTIAL.** `GET /machines/:urn`
  on the daemon's UDS answers from provider-side liveness,
  not from in-memory bookkeeping alone: `WasmtimeChildRuntime`
  calls `try_wait()`, `FirecrackerRuntime` (slice 3b) will
  `GET /` on the Firecracker API UDS. The schema is stable
  (`wasmos.machine.daemon.v1`). The daemon returns 404 when
  it has no record of a URN — that is the honest `Absent`
  the reconciler consumes.

### Still open

- **M1-01 (effective authority) — OPEN.** The slice-3
  realization boots under minimum authority sufficient for
  realization only; `machine_realization=Present` is paired
  with a note that effective authority is not fully enforced.
  The reconciler's `effective_authority` observation now
  reports `Present (minimum authority — translator not
  implemented)` when a realization exists, with the M1-01
  cross-reference preserved in the output. The translator
  itself lives in a future slice.

- **M1-13 (durable persistent filesystem) — OPEN.** The
  wasmtime sentinel does not use a filesystem; the Firecracker
  scaffold explicitly separates `runtime-boot-rootfs`
  (substrate-owned, non-persistent) from the machine's durable
  filesystem (unsolved). `persistent_storage=Present` in
  slice-3 output carries the note "runtime-boot sufficient
  (not durable machine storage — M1-13 open)". Named as scope
  so the next slice has a hole to fill, not a renamed success.

- **M1-14 (capability provisioning) — OPEN.** Unchanged from
  slice 2. A `--with claude --startup claude` machine still
  fails readiness because capability:claude and
  startup-capability:claude have no provider.

### Readiness scope — new

`Readiness::Ready` now carries a `scope` string. Slice 3
produces `Ready { scope: "runtime-realization" }` when every
observation necessary for a running realization is Present
but at least one of M1-01, M1-13, M1-14 is unresolved. The
full Campaign-II READY is a strictly higher scope that lands
once those three resolve. The output lists the open gaps
inline so a reader cannot mistake "READY (runtime-realization)"
for "READY (campaign-ii-complete)."

### New findings surfaced during slice 3

#### SUBSTRATE-GAP M1-17 — Unix-domain socket path-length limit

**What slice 3 saw.** The daemon's socket lives at
`<state_root>/daemon.sock`. On macOS the sockaddr_un path limit
is 104 bytes; on Linux 108. State roots deeper than ~90
characters cause `bind` to fail with `path must be shorter than
SUN_LEN`. The default resolution (`$HOME/.local/state/wasmmachine/`)
fits comfortably on both; the sharp edge is reached by
test-harness scratch paths (e.g. the per-session scratchpad
under `/private/tmp/claude-501/...`).

**Classification.** SUBSTRATE-GAP, low priority. Not a correctness
problem for real users; a sharp edge for CI and nested dev
containers. Mitigation options when it bites: a short-path
indirection file (`<state_root>/daemon-sock-path` pointing at
`/tmp/wmd-<hash>.sock`), or binding relative to a chdir into
`state_root`. Deferred — flag only, no code.

#### SUBSTRATE-GAP M1-18 — latent `kill_on_drop` + Child-drop in Firecracker provider

**What recon surfaced.** `crates/wasmos-exec-provider-firecracker/
src/lib.rs:811` spawns Firecracker with `kill_on_drop(true)`.
`launch_vm` then drops the resulting `Child` handle at the end
of the function without taking care to prevent the kill. Reading
tokio's `Child::drop` carefully, this should SIGKILL Firecracker
immediately after launch returns; the broker's current behavior
suggests either the test coverage never exercises the window
or something keeps the handle alive that the audit did not spot.

**Classification.** SUBSTRATE-GAP in `wasmos-exec-provider-firecracker`.
Slice 3b must own the `Child` in the daemon's `Realization` and
either set `kill_on_drop(false)` or ensure the handle lives for
the realization's full lifetime.

**How to apply.** Any slice-3b change that re-uses `launch_vm`
unmodified propagates this issue. The honest fix is to decompose
the launch into the eight steps named in the recon and hold the
`Child` ourselves.

#### DISCOVERABILITY-INTEGRATION-GAP M1-19 — in-memory daemon index

**What slice 3 chose.** The daemon's `HashMap<MachineUrn,
Realization>` lives only in memory. A daemon crash drops the
whole index; the next `wasmmachine start` autostarts a fresh
daemon that sees `Absent` and re-realizes. For slice 3 this is
*correct* behavior — Desired is authoritative, Observations
are observations, and losing one does not imply losing the
other. But a daemon crash in the middle of a long-lived
machine's lifetime silently drops its realization.

**Classification.** DISCOVERABILITY-INTEGRATION-GAP, scheduled
for after slice 3b. A tiny on-disk journal keyed by machine_urn
(pid + instance_id + provider + spawn time) would let a fresh
daemon reclaim ownership of still-live children on startup.
Out of slice-3 scope; named here so the next slice has it in
view and the design does not calcify around "crash = re-realize
is fine."

### Scope invariant preserved

The slice did not weaken what Slice 2 established. `machine.json`
remains the only durable authoritative state. The daemon's
index is observations; `start` still does not write to the
record on failure or success. The reconciler never flipped an
observation to true from desire — every `Present` in slice-3
output is traceable to a provider that was asked, probed, and
answered. "No fake implementations" survives contact with real
realization code.

## Milestone 1 — slice 4 findings (durable machine storage)

Slice 4 answers the question the product started asking after
Slice 3: "Fine. My machine is running. Where is my stuff?"
The claim is strong — not just that a directory on the host
survives a process, but that **machine state belongs to the
durable machine, not its current runtime realization** AND
is reachable from inside the realization. The acceptance
test proves all three facts in one shape (A writes, A dies,
B reads/writes same state).

### Three storage classes, named

Slice 4 fixes a term the earlier slices leaned on vaguely
("persistent storage"). The product now has three distinct
storage classes with different lifetimes and ownership:

| Class                 | Owned by     | Survives    | Slice 4 status                    |
|-----------------------|--------------|-------------|-----------------------------------|
| runtime-boot          | substrate    | one realization | implementation detail; not observed  |
| machine-durable       | machine      | many realizations | realized at `<state>/machines/<n>/durable/`, mounted at guest `/machine` |
| instance-ephemeral    | realization  | one realization | modeled via `Persistence::Ephemeral`; not realized yet |

The observation field previously called `persistent_storage`
is renamed `machine_durable_storage`. The slice-3 note
"runtime-boot sufficient (not durable machine storage)" is
retired — slice 4 does not conflate the two.

### Resolved

- **M1-13 (durable persistent filesystem) — RESOLVED (for
  slice 4's scope).** Machine-durable storage lives at
  `<state_root>/machines/<name>/durable/` on the host. It is
  created at `create` time, outside the daemon's realization
  dir on purpose (daemon crash loses the realization, must
  not lose durable state). The reconciler's new
  `Need::MachineDurableStorage` idempotently mkdirs the
  directory if missing. Future slices decide whether this
  manifests inside the realization as `/`, a block device, an
  overlay, or something else; the semantic lifetime claim is
  what slice 4 proves.

- **M1-01 (effective authority) — PARTIAL.** The slice wires
  exactly ONE grant from the declared `AuthoritySnapshot`
  into enforced runtime constraints: the machine-durable
  directory is mounted into the realization as a WASI preopen
  at `/machine` by passing `--dir <host>::/machine` to
  `wasmtime run`. The sentinel guest actively consumes the
  preopen (path_opens `marker` with APPEND, writes a line,
  logs to stdout). This is a hard-wired translator **used
  solely to validate M1-13**; the general `AuthoritySnapshot
  → provider` translator remains open. The reconciler's
  `effective_authority` observation now reports "one grant
  translated (machine-durable); general translator open
  (M1-01 PARTIAL)" to prevent silent drift of what READY
  means.

### Readiness scope — upgraded

Slice 3 produced `Ready { scope: "runtime-realization" }`.
Slice 4 produces `Ready { scope: "machine-durable" }` — a
strictly higher scope: the realization not only exists but
is attached to the machine's durable storage, and that storage
is observed Present only when it is BOTH on disk AND attached
by the current realization. The full Campaign-II READY still
needs M1-14 (capability provisioning); that is the next slice.

### Acceptance proven (end-to-end, macOS, wasmtime provider)

```
wasmmachine create dev          → mkdir durable/
wasmmachine start dev           → instance A, pid 21753
                                  guest wrote "ping\n" to /machine/marker
kill 21753                      → daemon's probe sees Dead, tears down
wasmmachine start dev           → instance B, pid 21774
                                  guest wrote second "ping\n" to same marker

cat durable/marker              → "ping\nping\n" (2 lines)
machine_id(A) == machine_id(B)  (urn:wasmmachine:local:dev)
instance_id(A) != instance_id(B)
```

Three facts proven simultaneously, as stated in the slice-4 brief:

- machine durable state ≠ host-side bookkeeping (it's a real
  directory with real guest-written content, not just a daemon
  map entry)
- machine durable state ≠ runtime instance (survived kill +
  re-realize)
- machine durable state is actually available inside the
  realization (instance B's guest wrote line 2 via the preopen)

### Still open

- **M1-14 (capability provisioning).** Unchanged. `--with
  claude --startup claude` still produces NOT READY on
  capability:claude + startup-capability:claude. Slice 5.
- **M1-01 (effective authority) — general translator.** One
  grant is wired; `/tmp` (declared with
  `Persistence::Ephemeral` since slice 1) is NOT yet realized,
  nor is the deny-all network, nor the policy status. These
  land when the general translator does.

### New findings surfaced during slice 4

#### SUBSTRATE-GAP M1-20 — `wasmtime` CLI as a dev-host dependency

**What slice 4 saw.** `WasmtimeChildRuntime::realize` resolves
the `wasmtime` binary via PATH if `wasmtime_bin` is unset. The
daemon's realize fails loudly if `wasmtime` is absent, with no
in-crate fallback. For the dev-host target (macOS, Linux
without KVM) this is fine — Homebrew's `wasmtime` is on PATH
and matches the slice-3 reference. For CI and reproducibility,
this is a sharp edge: the daemon binary is useless without a
sibling CLI.

**Classification.** SUBSTRATE-GAP, deferred. Slice 4 does not
fix this; the honest fix is a build-time option to embed
`wasmtime` as a library and run the sentinel in-process (losing
the "daemon owns a child process" story) or vendor a known
`wasmtime` binary. Flag only.

#### DISCOVERABILITY-INTEGRATION-GAP M1-21 — the sentinel is now a product-visible artifact

**What slice 4 changed.** Slice 3's sentinel was a block-on-
stdin WAT that proved only the daemon shape. Slice 4's
sentinel writes to the machine's durable storage. It is no
longer purely substrate-owned — it participates in a product
claim ("the realization reaches its own storage"). The WAT
file is still generated by the daemon per-realization under
`<state>/daemon-realizations/<urn>/sentinel.wat`, but its
behavior is now observable in the product's output.

**Classification.** DISCOVERABILITY-INTEGRATION-GAP. The
Wasmtime provider is a slice-3-era not-a-VM; promoting its
guest to "the thing that writes to machine state" risks the
sentinel becoming load-bearing for a semantic claim it was
not designed to carry. Future slices that bring real
workloads (claude) replace the sentinel; until then, the
sentinel must stay narrowly scoped. Named here so slice 5
has it in view.

#### WATCH-ITEM M1-22 — the sentinel's APPEND open is not read-first

**What slice 4 proved and what it did NOT.** The sentinel
calls `path_open("marker", OFLAGS_CREAT | FDFLAG_APPEND)`
and writes "ping\n". It never reads what's there. The
acceptance test's "guest reaches its own storage" proof is
limited to WRITE access; the "guest can see prior state"
claim is proven indirectly (the second guest wrote a second
line via the same preopen, so it had read + create authority
on the preopen). A later variant — before claude lands — may
want a sentinel that also reads and logs prior content, to
make the three-fact proof direct rather than indirect. For
slice 4 the indirect proof is sufficient; naming for
visibility, no action.

### Scope invariant preserved

The slice did not weaken what slice 2 established. `machine.json`
on disk remains the only authoritative Desired. The daemon's
HashMap<MachineUrn, Realization> is still the live-realization
index, not a machine registry. `start` still does not mutate
the record. Observations trace to provider-side probes (the
daemon's `try_wait()`; now also "attached" check against the
daemon's reported `machine_durable_dir`). No fake implementations.

## Milestone 1 — slice 5 findings (capability provisioning)

Slice 5 is the first slice where a declared capability became
real in machine-owned durable state. `--with claude` now
transitions through the same reconciler the earlier slices
established — Desired → Observe → Diff → `Need::Capability` →
Provision → Observe — into `Provisioned=Yes` with
`Running=No` preserved as a distinct state. The claim is:

> A WasmMachine can realize a declared capability into its
> durable machine state, and that capability remains
> provisioned across runtime replacement.

The acceptance matrix passed on first green build, including
the host-disappearance falsifier: with claude's directory
stripped from `$PATH`, `wasmmachine start dev` observes claude
Provisioned=Yes anyway, performs no provisioning action, and
the machine's own 236 MB artifact in durable storage proves
the claim without consulting the host.

### Resolved

- **M1-14 (capability provisioning seam) — RESOLVED (for
  slice 5's scope).** The `CapabilityProvisioner` trait in
  `wasmmachine/src/provision.rs` is the narrow substrate
  contract: `can_provision`, `provision`, `observe`. The
  registry is a `Vec<Box<dyn CapabilityProvisioner>>` built
  per reconciliation; slice 5 ships one entry
  (`ClaudeHostCopyProvisioner`). Observation reads only
  durable state, so the "host disappears" falsifier passes.
  Later slices add more provisioners without touching the
  seam.

### Partially resolved (unchanged from slice 4)

- **M1-01 — PARTIAL.** The single machine-durable preopen
  wired in slice 4 is still the only translated grant.
  Nothing changed here. Named inline in each
  `effective_authority` observation note.

### Still open

- **M1-23 (NEW, SUBSTRATE-GAP) — startup realization gap.**
  Expected by the slice-5 brief and surfaced on the first
  `--with claude --startup claude` run: a capability can
  live in durable state (Provisioned=Yes), but no
  capability-shaped mechanism launches a declared startup
  capability inside the running realization and
  independently observes it as Running. The reconciler now
  reports Running=Unknown with "no capability-level
  launcher (M1-23)" and the readiness list carries "startup
  capability '<name>' running (no capability-level
  launcher — M1-23 open)". This is slice 6.

### Readiness scope ladder — upgraded

```
slice 3  →  "runtime-realization"
slice 4  →  "machine-durable"
slice 5  →  "capability-provisioned"
```

Scope selection rule: a bare machine with no declared
capabilities stays at `machine-durable`; a machine with
declared capabilities (all provisioned) reaches
`capability-provisioned`. The ladder is strictly ascending;
no scope is both weaker and renamed as a stronger one.

### Shape of the capability-provisioning seam

The trait is deliberately narrow:

```rust
trait CapabilityProvisioner {
    fn name(&self) -> &'static str;
    fn can_provision(&self, capability_id: &str) -> bool;
    fn provision(&self, ctx: &MachineContext, id: &str, decl: &CapabilityDecl)
        -> Result<ProvisionOutcome, ProvisionError>;
    fn observe(&self, ctx: &MachineContext, id: &str, decl: &CapabilityDecl)
        -> ProvisionObservation;
}
```

`MachineContext` carries `machine_id`, `machine_name`, and
`durable_dir`. `MachineContext::capability_dir(id)` names the
convention `<durable>/capabilities/<id>/`. The provisioner
decides what the artifact IS inside that directory; the
reconciler only cares that `observe()` returns Present.

The slice does NOT add:
- a package manager / dependency resolver,
- a version pinner,
- a capability-registry file (desired is already in
  `machine.json`, observed is already in durable state),
- a Claude-specific lifecycle verb anywhere in the reconciler.

### The Claude-host-copy recipe

`ClaudeHostCopyProvisioner::provision` locates host claude
via `$PATH`, copies the bytes with `std::fs::copy` (resolves
symlinks, so the machine ends up with a real file), chmods
0o755, and writes a `manifest.json` recording source path +
byte count + timestamp. The manifest is metadata; the
artifact IS the file. Removing the manifest alone would NOT
revoke provisioning — `observe()` checks the artifact
directly.

The recipe explicitly violates nothing in the slice-5 brief's
"do not provision into" list: not daemon-owned ephemeral
state, not /tmp, not the sentinel, not host-user global
state, not the runtime boot image. It writes to the
machine-durable preopen directory established in slice 4.

### Acceptance matrix (end-to-end, macOS)

| Scenario | Expected | Observed |
|---|---|---|
| `create bare; start bare` | READY, machine-durable | PASS |
| `create dev --with claude; start dev` | Provisioned=Yes, Running=No, READY (capability-provisioned) | PASS, 236 MB artifact copied |
| second `start dev` | no reprovision action | PASS, actions list only shows connection-endpoint NoProvider |
| kill instance; `start dev` | new instance_id, claude still provisioned, no reprovision | PASS, artifact bytes unchanged |
| `--with claude --startup claude` | Provisioned=Yes, Running=No, NOT READY on M1-23 | PASS |
| host claude unreachable after provisioning | Provisioned=Yes stays, no reprovision attempt | PASS, PATH-stripped |

### New findings

#### SUBSTRATE-GAP M1-23 — startup realization gap

**What slice 5 saw.** `--with claude --startup claude` now
produces Provisioned=Yes but Running=Unknown, with the
reconciler listing "startup capability 'claude' running (no
capability-level launcher — M1-23 open)" as the sole
unresolved. The machine has the capability as a durable
artifact; what it lacks is a mechanism that transitions
"artifact present in durable state" → "artifact running
inside the realization" and an observation surface for that
Running state.

**Classification.** SUBSTRATE-GAP, slice 6. The capability-
provisioning seam does not scale into this gap by extension;
launching is a distinct trait with distinct observation
semantics (running processes inside a realization, not
files in durable state).

**How to apply.** Any attempt to collapse provision + launch
into one trait will collide with the slice-5 invariant
("Provisioned and Running are observations of different
things"). Keep them separate.

#### WATCH-ITEM M1-24 — provisioner precedence

**What slice 5 chose.** `pick_provisioner` returns the FIRST
match. Slice 5 ships one provisioner, so precedence is
vacuous; later slices will ship multiple provisioners (an
`NpmInstallClaudeProvisioner` would also claim
`"claude"`), and the "first match" rule becomes a design
decision that affects which recipe runs.

**Classification.** WATCH-ITEM. Named now so the next slice
that adds a second provisioner has it in view: the choice
is between "first match", "configured preference", or
"machine spec declares its own provisioner". No action in
slice 5.

### Scope invariant preserved

The slice did not weaken what the earlier slices established.
`machine.json` on disk still carries only Desired. The
provisioner writes to `<durable>/capabilities/claude/`, which
is machine-owned durable state (slice 4), not daemon-owned.
Observation is independent of the host and of the daemon.
`start` does not mutate `machine.json`. The three-class
storage model (runtime-boot / machine-durable /
instance-ephemeral) is preserved.

## Milestone 1 — slice 6 findings (capability startup)

Slice 6 closes the last gap in the M1-23 isolation diagram:

```
Desired=Present  →  Provisioned=Yes  →  Startup=Enabled  →  Running=Yes
```

The product can now launch a provisioned capability inside its
runtime realization and independently observe it as Running,
all without changing anything about the earlier scopes.

The money test — kill the machine instance, start again, get a
new instance_id, same machine_id, new capability instance, and
NO reprovision — passed on first green build. Artifact size on
disk is byte-identical across replacement.

### The capability-runtime seam

New in `crates/wasmos-machine-daemon/src/runtime/`:

```rust
trait CapabilityRuntime {
    fn name(&self) -> &'static str;
    fn can_run(&self, capability_id: &str) -> bool;
    async fn start(
        &self,
        machine_urn: &str,
        capability_id: &str,
        artifact_path: &Path,
        machine_durable_dir: &Path,
        realization_state_dir: &Path,
    ) -> Result<CapabilityInstance, CapabilityRuntimeError>;
}
```

Deliberately parallel to `MachineRuntime`. Each
`CapabilityInstance` has its own `CapabilityInstanceInner`
(probe + teardown). The daemon stores capability instances
inside their parent `Realization` — this is where the
ownership tree lives.

### Ownership tree in the model

```
Daemon
  └── Realization (machine)
         └── CapabilityInstance (claude)
```

`Realization.capabilities: HashMap<CapabilityId, CapabilityInstance>`.
`teardown_realization()` tears down capability children BEFORE
tearing down the machine itself (ownership-tree ordering). On
macOS this is a modeled relationship — both machine and
capability are native children of the daemon as sibling
processes — but the daemon's data structures enforce the
semantic: killing the machine kills its capabilities. On
Firecracker (slice 3b) this becomes real guest-containment.

Named inline in the capability's notes: `note: slice-6 macOS
exec is modeled containment, not sandboxed; real isolation
lands on Firecracker`.

### Resolved

- **M1-23 (startup realization gap) — RESOLVED (for slice-6
  scope).** The reconciler's `Need::StartupCapability` now
  dispatches to `daemon.start_capability(urn, cap_id,
  artifact_path)`. The artifact path is machine-owned (slice 5
  wrote it); the daemon does not discover artifacts on its
  own, and the shell resolves the path by asking the SAME
  provisioner that owns `observe()`. One capability runtime
  ships in slice 6: `ClaudeExecCapabilityRuntime`.

### Readiness scope ladder — upgraded

```
slice 3  →  "runtime-realization"
slice 4  →  "machine-durable"
slice 5  →  "capability-provisioned"
slice 6  →  "startup-realized"
```

Scope selection: a bare machine (no capabilities) stays at
`machine-durable`; a machine with capabilities declared but no
startup reaches `capability-provisioned`; a machine with
every startup-enabled capability independently observed
Running reaches `startup-realized`.

### Daemon wire — bumped

`SCHEMA_VERSION = "wasmos.machine.daemon.v3"`. Two new types,
two new endpoints:

- `POST /machines/:urn/capabilities/:cap/start`
  — body: `{ artifact_path: String }`, response: `CapabilityInstanceState`.
- `GET /machines/:urn/capabilities/:cap`
  — response: `CapabilityInstanceState` with provider-side probed `state`.

The daemon still does no discovery. The shell holds the
authority of "where artifacts live".

### Acceptance proven (end-to-end, macOS)

| Scenario | Result |
|---|---|
| `create bare; start bare` | READY (machine-durable) |
| `create dev --with claude; start dev` | READY (capability-provisioned), Running=No |
| `create devs --with claude --startup claude; start devs` | READY (startup-realized), claude pid alive |
| second `start devs` | idempotent — same capability instance |
| kill capability only; `start devs` | machine unchanged, capability restarted (new pid) |
| kill machine; `start devs` | new machine instance, new capability instance, no reprovision |
| host claude removed; `start devs` | READY (startup-realized), machine-owned artifact |

The kill-capability-only test is the strongest proof of the
ownership tree distinguishing "machine healthy / capability
missing" from "machine missing".

### Still open

- **M1-01 (effective authority) — PARTIAL.** Unchanged. Only
  the machine-durable grant is in the translator.
- **M1-25 (NEW, INTERACTION-GAP) — no attachable interaction
  surface.** The capability runs, but the human cannot yet
  connect to it. Named in slice-6 output; this is slice 7.

### New findings

#### INTERACTION-GAP M1-25 — no attachable interaction surface

**What slice 6 saw.** `claude` runs under slice 6 with piped
stdin held open by the daemon and stdout/stderr captured to a
log file. It stays alive and is independently observable, but
the human cannot actually use it: no PTY attached, no shell
multiplexing, no stdin passthrough from a CLI client, no way
to see the capability's TUI. The daemon owns the stdin pipe
(by design — that is what keeps the sentinel pattern honest);
the client has no path to that pipe.

**Classification.** INTERACTION-GAP, slice 7. This is the
first gap that is purely about human-in-the-loop rather than
substrate shape. Named explicitly so slice 7 can be defined
by what trying to run real claude demands: PTY? session
multiplexing? transport? Some combination?

**How to apply.** Any `connect` design must be driven by what
the slice-6 claude capability actually needs, not by a
pre-decided transport. The product is now ready to tell us
what connect means instead of us deciding.

#### WATCH-ITEM M1-26 — capability stdout/stderr log can appear empty under test

**What slice 6 saw.** Scenario-3 test invoked
`cat "$LOG"` on the capability-claude.log file about 500ms
after start; the file was empty despite claude having written
to stderr. The file WAS created, had a valid fd, but was
either not yet flushed or claude's stderr was redirected
differently. The capability was running correctly (pid
visible) regardless.

**Classification.** WATCH-ITEM. Likely stdio buffering on the
Rust side (`Stdio::from(log_err)` wraps a `File` whose writes
may be buffered until the process group terminates). Observable
behavior correct; log tooling may need tweaking later. No
action in slice 6.

### Scope invariants preserved

- `machine.json` on disk still carries only Desired.
- Capability processes are children of the daemon, keyed by
  machine URN, modeled as children of the machine Realization.
- Observation of Running is provider-side `try_wait()` — not a
  marker file, not daemon-local bookkeeping.
- Machine-owned artifact drives execution; host unreachable
  does not revoke a running capability.
- The three-class storage model is intact; `/machine` is still
  the only wired preopen into the sentinel.
- No sentinel enhancements; no PTY design; no credentials
  wiring; no init manager; no restart policies.

### Where we are on the campaign map

```
Slice 3   Machine exists while running             ✓
Slice 4   Machine owns durable state                ✓
Slice 5   Machine owns installed capabilities       ✓
Slice 6   Machine starts capabilities               ✓
Slice 7   Human connects to machine                 ← next
```

M1-25 names exactly what slice 7 must address.

## Milestone 1 — slice 7 findings (human connects to machine)

Slice 7 is where the architecture stops being isolated proofs
and becomes a coherent thing a human can sit down at. The
scope was deliberately open-ended: don't decide "connect means
SSH / PTY / shell"; attempt the actual product interaction and
let the discovery tell us.

What we built is deliberately thin:

- **`Session`** — a new daemon abstraction parallel to
  `CapabilityInstance`, owned by the `Realization`, ephemeral,
  not a reconciled Desired. Ownership tree now:

```
Daemon
  └── Realization
         ├── CapabilityInstance (claude)
         └── Session (shell-bash)
```

- **`ShellSessionProvider`** — spawns `/bin/bash` as a daemon
  child, cwd = machine durable dir, piped stdin/stdout/stderr,
  **no PTY** (slice-7 non-goal). PATH prepends every
  provisioned-capability bin dir so machine-owned claude
  shadows host claude in the session.
- **Per-session UDS**: `<state>/daemon-realizations/<urn>/sessions/s<nonce>.sock`.
  Client (`wasmmachine connect`) connects as a raw byte stream;
  daemon's bridge task copies bytes bidirectionally between
  the UDS and bash's std fds.
- **Identity chain finally real**: `machine_id → instance_id
  → session_id`. Session env carries all three.
- **Watchdog** — periodic 500ms sweep in the daemon detects
  dead realizations and tears them down (plus their sessions
  and capabilities). On macOS, where the realization is a
  modeled container rather than a real one, this is how
  "machine death terminates session" is enforced without a
  process-containment mechanism.
- **Process-group kill** — bash is spawned with `setsid()`, so
  bash leads its own session + pgroup. When bash runs
  something like `sleep 30` and we need to kill the session,
  we `killpg(bash_pid, SIGKILL)` so the sleep (which inherited
  bash's stdout pipe) also dies and the client's EOF
  propagates cleanly. Without this, orphan children keep the
  stdout pipe open and the connect client hangs.

### What connect means

Based on what the implementation told us: **connect is byte
transport over an existing realization boundary, plus a shell
that can resolve the machine's own tools from its own PATH**.
Not SSH. Not necessarily a PTY. The transport can later be
UDS (local), vsock (Firecracker guest), or TLS (remote); the
provider that owns the session can be bash (macOS), execd
(Firecracker guest), or whatever a specific realization
model supplies. Slice 7 kept these distinctions visible but
did not architect them.

### What `wasmmachine connect` deliberately does not do

- Does not autostart the daemon or the machine. If the
  daemon is absent or the URN is not realized, `connect`
  errors honestly and tells the user to `start` first. The
  campaign note "Commands requiring the control plane may
  ensure it exists. Pure durable-state inspection should not
  require it." sorted connect into the "already has a running
  thing" category — not an autostart trigger.
- Does not mutate `machine.json`. Session state is purely
  observed/runtime. Verified: `state: "created"` on disk
  after a dozen connects.

### Resolved

- **M1-25 (interaction surface) — RESOLVED (for slice-7
  scope).** `wasmmachine connect <name>` creates an
  ephemeral session attached to the running realization.
  Bytes cross from the client CLI, through the daemon's UDS
  bridge, into bash's stdin on another process. Not faked
  in the client — bash parses and executes.

### Acceptance proven (end-to-end, macOS)

| Scenario | Result |
|---|---|
| `echo hello \| connect dev` → "hello" | ✓ bytes cross the realization boundary |
| session's `pwd` is machine durable dir | ✓ |
| session's `HOME` is `<durable>/home` | ✓ |
| session's `which claude` → machine-owned path | ✓ |
| `claude --version` in session → "2.1.293 (Claude Code)" | ✓ machine-owned binary runs |
| **FALSIFIER: host claude stripped from PATH** → session's `claude --version` still runs | ✓ machine owns its claude |
| `machine.json` state after many connects | ✓ `"created"` — Desired untouched |
| two connects → distinct session_ids, same instance_id | ✓ |
| kill machine → active session terminates via watchdog + killpg | ✓ |
| after kill, `start` + `connect` → new instance, new session | ✓ no silent reconnect |
| bare `claude` (no TTY) → silent exit code 1 | M1-28 lands exactly where predicted |
| `claude -p "say hi"` → "Not logged in · Please run /login" | M1-30 lands exactly where predicted |

### New findings

#### SUBSTRATE-GAP M1-27 — honestly: NO new session-creation gap

The slice-7 brief anticipated:
> M1-27 SESSION-GAP — running machine has no facility for
> creating an interactive guest-side process/session.

The implementation revealed this was not actually the honest
blocker. On macOS the realization is modeled (slice-6
ownership tree, not real containment), so there is no "inside
the realization" that needs a guest-side session facility —
bash as a daemon-owned sibling IS the modeled session. On
Firecracker (slice 3b) the equivalent would be an in-guest
execd invoked over vsock; the ABSTRACTION slice 7 landed is
compatible with both. **No gap under this heading today.**

#### SUBSTRATE-GAP M1-28 — terminal/PTY gap

**What slice 7 saw.** `claude` with no args, run inside the
session, exits with code 1 and prints nothing. The pipe-only
transport prevents claude from detecting a TTY; its TUI
refuses to start.

**Classification.** SUBSTRATE-GAP. For interactive capabilities
(claude, bash with readline, less, vim), the slice-7 pipe
transport is insufficient. A PTY layer is the standard
mechanism; a slice-8+ decision could be to allocate a PTY on
the daemon side and pass the master end through the UDS, or
to use some other approach (openpty, forkpty-equivalent,
etc.). The brief explicitly deferred this: "No generalized
PTY subsystem unless proven necessary." It is now proven
necessary for interactive capabilities.

**How to apply.** The transport abstraction already stacks
cleanly:

```
connect
  ├── transport (UDS today; vsock, TLS later)
  └── session (bash now; could grow a PTY layer)
```

Slice-8+ PTY work goes under "session", not "transport".

#### CREDENTIAL-GAP M1-30 — machine has no notion of its own identity to Claude

**What slice 7 saw.** `claude -p "say hi"` — the
non-interactive path, which does NOT need a TTY — runs
through to Anthropic's auth check and prints "Not logged in ·
Please run /login". The machine has no credentials, no
`~/.config/claude`, no stored auth. The slice-5 provisioning
copied the binary; it did not copy user config, and the
machine's `HOME` was created empty.

**Classification.** CREDENTIAL-GAP. Belongs squarely to
"machine identity" — a WasmMachine running Claude needs a
place for Claude's authentication state that is MACHINE-OWNED
(survives realization replacement; does not leak to other
machines; is not the host user's identity). This probably
means a machine-durable config dir under
`<durable>/capabilities/claude/home/.claude/` or similar,
provisioned honestly (user runs `claude /login` inside a
session once; the config persists), NOT inherited from the
host user's `~/.config/claude`.

#### WATCH-ITEM M1-29 — session environment coherence

**What slice 7 saw.** Session env is minimal: PATH, HOME,
SHELL=/bin/bash, TERM=dumb, PWD, WASMMACHINE_*. macOS bash is
3.2.57 (ancient; shipped by Apple). Nothing else from the
host leaks in by design. If the user runs `python3`, `node`,
`cargo` inside the session, they resolve to host binaries
(since those dirs appear after the machine-owned capability
dirs in PATH). On Firecracker these would resolve to the VM's
own binaries; on macOS they currently cross-leak. Named for
visibility; slice-8+ may want to decide whether capability
provisioning covers more than just claude.

### Scope invariants preserved

- `machine.json` carries only Desired.
- The daemon's live-realization index is observations.
- Session state is observation-only; connect does not reconcile.
- `connect` does not autostart (asymmetric autostart rule).
- Machine-owned artifact drives execution — host claude
  removal does not affect the session's `claude --version`.
- Ownership tree now has three levels: machine → capability /
  session. Teardown propagates top-down.

### Where we are on the campaign map

```
Slice 3   Machine exists while running             ✓
Slice 4   Machine owns durable state                ✓
Slice 5   Machine owns installed capabilities       ✓
Slice 6   Machine starts capabilities               ✓
Slice 7   Human connects to machine                 ✓
```

The architecture earned the right to stop testing itself
and start answering the question **"what does running real
Claude require?"**. The two findings — PTY and credentials —
are the first items on that list. Each is a legitimate
product requirement that only slice 7 could have surfaced.

What's next is the first slice we do not predict. The next
requirement should come from sitting down at the machine
and trying to use it — and today, trying to use it means
addressing M1-28 (PTY) and M1-30 (credentials) in some order.

## Milestone 1 — slice 8 findings (interactive PTY session)

Slice 8 upgrades `wasmmachine connect` from byte-stream shell
into a genuine interactive terminal session. The money test —
real Claude Code's TUI launches rather than exiting on
no-TTY — passes.

The slice-7 abstraction (transport vs interaction) survives
intact. The implementation changed only the interaction side:

```
     Session
      /   \
transport  interaction
   │           │
  UDS         PTY
               │
              bash -i
```

Future vsock + guest-execd will plug in with the same shape.

### The change in one picture

Daemon side:

```
nix::pty::openpty((rows, cols))
       │
   ┌───┴──────┐
master       slave
   │           │
AsyncFd    bash -i (setsid + TIOCSCTTY on fd 0)
   │
UDS bridge ⟷ client
```

Client side:

```
isatty(0) && isatty(1) → read TERM + winsize + termios
       │
AttachSessionRequest { terminal: Some { cols, rows, term } }
       │
enter_raw_mode() → RawModeGuard  (restored on EVERY exit path)
       │
tokio::signal(SIGWINCH) → POST /sessions/:sid/resize
       │
bytes ⟷ UDS
```

### Resolved

- **M1-28 (terminal/PTY gap) — RESOLVED for slice-8 scope.**
  Real PTY: `test -t 0 && test -t 1` reports yes inside the
  session. `stty size` reports the host's dimensions. TERM is
  propagated. Resize via SIGWINCH updates the guest. `claude`
  launches its TUI (ASCII art banner, theme picker, syntax
  demo, "Press Ctrl-C again to exit"). Non-interactive piped
  mode is preserved as a parallel path: when the client's
  stdin is not a TTY, the slice-7 piped shell runs unchanged.

### Acceptance proven (end-to-end, macOS)

| Scenario | Result |
|---|---|
| `isatty(stdin) && isatty(stdout)` inside session | ✓ PTY_YES |
| `stty size` reflects host dimensions | ✓ 30×100 |
| `$TERM` matches host (`xterm-256color`) | ✓ |
| SIGWINCH on host → `stty size` inside updates | ✓ via resize endpoint |
| `which claude` → machine-owned artifact | ✓ |
| `claude --version` through PTY | ✓ `2.1.293 (Claude Code)` |
| **bare `claude` under PTY** | ✓ TUI launches (theme picker + first-run) |
| FALSIFIER: host claude removed, machine's TUI still runs | ✓ |
| `exit` disconnects, machine remains | ✓ (new session_id on reconnect) |
| kill machine → active PTY session terminates honestly | ✓ via slice-7 watchdog + killpg |
| host terminal restored on normal + abnormal exit | ✓ via `RawModeGuard` Drop + manual drop before `process::exit` |
| non-interactive `printf 'echo hi\|' \| connect` | ✓ pipe path unchanged |

### The first session-level control plane

Slice-7 brief anticipated: "resize may force the first
explicit session control plane. That's legitimate
product-derived architecture." It did. Session-level control
now lives on the daemon's main HTTP UDS as
`POST /machines/:urn/sessions/:sid/resize`, body
`{cols, rows}`. The per-session UDS stays pure bytes. Future
control messages (environment updates, signal injection, …)
go through the same HTTP endpoint pattern, not through the
byte stream.

### Still open

- **M1-30 (credential/identity gap) — unchanged.** Doing its
  job precisely as the slice-7 brief predicted. Under PTY,
  `claude` reaches its first-run theme picker instead of a
  no-TTY exit. The next step the user would take (choose
  theme → `/login`) is exactly what M1-30 is about: the
  machine has no notion of its own identity to Anthropic.
- **M1-01 (effective authority) — PARTIAL.** Unchanged.

### Implementation notes worth preserving

- **PTY plumbing**: `nix::pty::openpty(Some(winsize), None)`
  returns `(master, slave)` as `OwnedFd`. The slave is dup'd
  three times (stdin, stdout, stderr) into bash via
  `Stdio::from(OwnedFd)`. `pre_exec` runs `setsid` then
  `ioctl(0, TIOCSCTTY)` so bash's fd 0 becomes its controlling
  terminal — required for `-i`.
- **Async master**: wrapped in `tokio::io::unix::AsyncFd<OwnedFd>`
  behind an `Arc`. The `Arc` is cloned into both bridge
  tasks (reader + writer) and into `SessionInner` (so the fd
  stays alive for the resize ioctl after the bridge ends).
- **Resize ioctl**: `TIOCSWINSZ` set on the master propagates
  automatically to the slave; no need to track slave fd for
  resize.
- **Client raw mode**: `nix::sys::termios::{cfmakeraw,
  tcsetattr}` on stdin fd. `RawModeGuard` has a `Drop` impl
  that calls `tcsetattr(TCSANOW)` with the saved `Termios`.
- **Client exit discipline**: `std::process::exit(0)` after
  explicit `drop(_restore_guard)`. Without the explicit
  process-exit, `tokio::io::stdin()`'s background blocking
  thread kept the client alive after main returned — the
  thread is blocked on `read()` of a pty slave whose host
  terminal is still open, and no abort of the JoinHandle
  releases the thread. See M1-33 below.

### New findings

#### SUBSTRATE-GAP M1-31 — session control plane was legitimately absent

**What slice 8 landed.** Before slice 8 the per-session UDS
was the only session-level channel. Resize forced an explicit
control plane — the resize endpoint on the daemon's main
HTTP UDS. The slice-7 brief anticipated exactly this.

**Classification.** SUBSTRATE-GAP, now RESOLVED by making
the HTTP control plane address `/machines/:urn/sessions/:sid/*`
part of the session concept, not just machine-level. Future
session-level control messages extend this pattern.

#### SUBSTRATE-GAP M1-33 — tokio::io::stdin() blocking thread

**What slice 8 saw.** `tokio::io::stdin()` on Unix uses a
dedicated OS thread for blocking reads. Aborting the
JoinHandle of a task that reads from it DOES NOT release the
thread — the thread stays blocked on `read()` until the fd
closes. When the client is attached to a PTY slave whose
host terminal is still open (the normal case), the fd never
closes, so `main` returning does not terminate the process.

**Classification.** SUBSTRATE-GAP, worked around in slice 8
by explicit `std::process::exit(0)` after `drop(_restore_guard)`.
This leaves the client with a slightly ugly exit shape (Rust
code paths after main-return are skipped). A proper fix would
use `AsyncFd` on fd 0 directly instead of `tokio::io::stdin()`,
or use a signal/notify-based cancellation path on the
blocking thread. Deferred — the workaround is honest and
cleanup fires via explicit `drop`.

#### WATCH-ITEM M1-34 — ancient bash on macOS

**What slice 8 saw.** macOS ships `bash 3.2.57 (1)-release`
(from 2007, kept at that version for GPL reasons). The
session uses `/bin/bash -i`, so interactive features like
readline and job control work, but PS1 is minimal and the
first prompt emits a one-time Apple notice about zsh. This
is cosmetic for slice 8; a later slice may want to provision
a modern bash (or busybox-sh, or a provisioned shell as a
capability) into the machine's durable state and use it
instead. Named for visibility; no action in slice 8.

### Scope invariants preserved

- `machine.json` state unchanged across many connects.
- `connect` does not autostart (asymmetric rule).
- Machine-owned claude is the one that runs — host-removal
  falsifier passes under both PTY and pipe mode.
- Three-level ownership tree intact: machine → capability /
  session. Session teardown via watchdog + killpg still
  works.
- Session is subordinate to instance: kill machine → session
  terminates (observed 0.92s latency on macOS).

### Where we are on the campaign map

```
Slice 3   Machine exists while running             ✓
Slice 4   Machine owns durable state                ✓
Slice 5   Machine owns installed capabilities       ✓
Slice 6   Machine starts capabilities               ✓
Slice 7   Human connects to machine                 ✓
Slice 8   Interactive terminal                      ✓   ← M1-28 closed
Slice 9   TBD                                       — M1-30 is the natural next
```

The brief anticipated slice 9 being M1-30 but withheld
design. The right next step is run claude to `/login` and
see what it actually writes, reads, and expects before
designing a credentials story.

## Milestone 1 — slice 9 discovery probe (claude identity)

**Not an implementation slice.** The brief for the next slice
was deliberately deferred until we interrogated the actual
application rather than predicting what it needs. This section
records what the probe found.

Probe setup: isolated state root at `/tmp/wmprobe9`, a `dev`
machine created with `--with claude --startup claude`, bash
sessions driven in pipe mode so every byte is captured. No
host integration added, no credential dirs created, no changes
to any code path. The machine was used exactly as a user would.

### Four questions, answered empirically

**Q1 — what does Claude consider its home?**

Observed from inside the running machine:

```
HOME=/tmp/wmprobe9/machines/dev/durable/home       (empty on first boot)
PWD=/tmp/wmprobe9/machines/dev/durable             (NOT $HOME)
USER=                                              (empty)
LOGNAME=                                           (empty)
SHELL=/bin/bash
TERM=dumb                                          (pipe mode)
XDG_*                                              (unset)
```

`$HOME` already points inside durable storage, so machine-
scoped. But the guest's cwd is `durable/` itself, which is a
substrate-shape leak into the user's view (`durable/` is a
WasmMachine implementation detail, not a thing a user would
think about). And `USER` / `LOGNAME` are empty, so any
application that constructs paths or display names from them
sees a hole where identity should be.

The `claude auth status --json` output removes any ambiguity:

```json
{
  "configDirectory": ".../durable/home/.claude",
  "projectsDirectory": ".../durable/home/.claude/projects"
}
```

Claude's config directory is **entirely a function of `$HOME`**.
That is a dotfile convention; no WasmMachine-side integration
is required to make it machine-owned. The HOME override we
already set is sufficient.

**Q2 — what does `/login` actually require?**

`claude auth login` (the default `--claudeai` subscription flow)
printed, verbatim:

```
Opening browser to sign in…
If the browser didn't open, visit: https://claude.com/cai/oauth/authorize?
  code=true&client_id=...&response_type=code
  &redirect_uri=https%3A%2F%2Fplatform.claude.com%2Foauth%2Fcode%2Fcallback
  &scope=org%3Acreate_api_key+user%3Aprofile+user%3Ainference
         +user%3Asessions%3Aclaude_code+user%3Amcp_servers
         +user%3Afile_upload+user%3Aplugins
  &code_challenge=...&code_challenge_method=S256&state=...
Paste code here if prompted >
```

Flow shape: **PKCE OAuth with paste-back code**. Not device
code. Not localhost callback. The redirect URI is
`https://platform.claude.com/oauth/code/callback` — a page
that renders the authorization code for the user to copy.

Consequence: a machine needs **no browser, no port forward,
no inbound reach** to authenticate. It needs:

```
outbound HTTPS to    claude.com
                     platform.claude.com
                     (and api.anthropic.com for inference)
stdin                to receive the pasted code
disk under $HOME     to store the resulting token
```

This is a dramatically kinder shape than if `/login` had been
built around a localhost callback.

Three alternative paths also exist:

```
claude auth login --console   — Anthropic Console (API billing)
claude auth login --sso       — SSO
claude setup-token            — long-lived subscription token
```

**Q3 — where does identity actually land, and does it survive
instance replacement?**

A `claude auth login` attempt (not completed — stopped at the
paste-code prompt) wrote four things under `$HOME`:

```
$HOME/.claude.json                                 — primary config (not .claude/.claude.json)
$HOME/.claude/                                     — directory
$HOME/.claude/backups/.claude.json.backup.<ms>     — pre-write snapshot
$HOME/.npm/_logs/<ts>-debug-0.log                  — npm's own log
```

The `.claude.json` file carried:

```
"machineID": "91602901...94f"       (opaque, claude-generated)
"userID":    "3438389c...292"       (opaque, claude-generated)
"firstStartTime": "2026-10-08T01:58:36.566Z"
```

Then: killed the wasmtime process (instance A), `wasmmachine
start dev` to spawn instance B, re-read `.claude.json`. Same
`machineID`, same `userID`, same `firstStartTime`.

**Identity persistence works today, with zero WasmMachine
changes, because `$HOME` is inside `durable/`.** The abstraction
that was supposed to be a slice-9 goal is a consequence of
the slice-4 abstraction already landed.

**Q4 — is identity capability-owned or user-owned?**

Capability-owned would mean Claude writes to
`durable/capabilities/claude/<...>`. User-owned means Claude
writes to `durable/home/.claude/<...>`.

Observed: **every write Claude made was under `$HOME`.** The
capability directory (`durable/capabilities/claude/`) was never
touched. The `.claude.json` file at the top of HOME follows
the universal dotfile pattern; `.npm/` under HOME is npm doing
the same thing on its own account (not claude).

This confirms the architectural prize the brief anticipated.
The right shape is:

```
durable/
├── capabilities/                   ← what the machine *has*
│   └── claude/
│       └── bin/claude              ← executable artifact; read-only to the app
└── home/                           ← who the machine *is*
    ├── .claude/                    ← this app's config, by convention
    ├── .claude.json                ← this app's config, by convention
    ├── .npm/                       ← npm's config, by convention
    └── ...                         ← git, gh, cargo, aws, gcloud, …
```

and NOT:

```
durable/
└── capabilities/
    └── claude/
        ├── bin/
        └── home/.claude/           ← would require WasmMachine knowing claude's convention
```

The upside is enormous: **WasmMachine does not need to know
any application's configuration convention.** It needs only
to:

1. Make `$HOME` point inside `durable/home/`.
2. Set `USER`, `LOGNAME`, and possibly `XDG_*` so apps that
   use them see consistent identity.
3. Launch bash with cwd = `$HOME`, not cwd = `durable/`.

Items 2 and 3 are the only things that need code. The dotfile
convention does the rest.

### Secondary findings surfaced by the probe

Several non-target observations are worth recording because
they will each become their own slice or finding.

**M1-35 — HOME convention present, cwd/USER convention
missing.** INTEGRATION-GAP. `$HOME` is correctly machine-owned
but the guest's cwd is `durable/` (substrate shape) and
`USER`/`LOGNAME` are empty. Any app that reads `USER` sees a
hole; any app that prints `cwd` shows the user WasmMachine's
internals. The fix is three environment lines and one chdir.
Natural core of slice 9 if slice 9 is "machine user identity"
instead of "credentials".

**M1-36 — capability wrapper leaks host runtime.** INTEGRATION-
GAP. The npm debug log emitted by `claude doctor` showed:

```
0 verbose cli /opt/homebrew/Cellar/node/26.9.0/bin/node /opt/homebrew/bin/npm
5 silly config load:file:/opt/homebrew/etc/npmrc
```

The claude binary we provisioned is a thin wrapper; it spawns
the **host's** node and npm. The capability is not self-
contained. For reproducibility across hosts this is a problem.
For today's product claim it is tolerable because node is
not where identity lives.

**M1-37 — host Keychain reachable from inside the machine.**
SUBSTRATE-GAP, security-relevant. `claude doctor` reported:

```
macOS Keychain is not writable
(security: SecKeychainItemCreateFromContent (<default>):
 The authorization was canceled by the user.;
 add-generic-password: returned -60006)
```

The guest process holds the host uid, so Keychain Services
calls run against the host user's Keychain. Write failed only
because macOS auto-cancelled an unattended auth prompt; a read
of a key the host user already stored would succeed. The host-
removal falsifier does not catch this: removing the host
`claude` binary doesn't remove the host user's Keychain. A
machine running "inside a WasmMachine" today could silently
read an Anthropic API key stored in the host user's Keychain.

The practical mitigation is to not use `claude auth login
--console` on macOS (it is the only flow that targets the
Keychain). The structural mitigation needs the authority
translator to deny Keychain Services. OPEN.

**M1-38 — ANTHROPIC_API_KEY env-var auth path is file-free.**
DISCOVERY. With `ANTHROPIC_API_KEY=<key>` in the guest env,
`claude auth status` reports:

```json
{ "loggedIn": true, "authMethod": "api_key",
  "apiKeySource": "ANTHROPIC_API_KEY", ... }
```

No file write, no keychain, no OAuth. This is the thinnest
possible provisioning path — if the user is willing to hand
WasmMachine an API key, slice 9's whole implementation becomes
"declare an env var at `create` and surface it to the guest".
Worth evaluating against the OAuth path on hygiene (API keys
leak more easily than tokens) and on who controls the
credential lifecycle.

**M1-39 — path-leakage in user-visible messages.** COSMETIC.
`claude doctor` printed `/tmp/wmprobe9/machines/dev/durable/
home/.local/bin` back to the user. Durable storage shape is
visible. Once `$HOME` is a user-shaped path (`/home/user` or
similar virtual root), this will go away.

### What slice 9 should actually be

The probe reclassifies M1-30 from "credential provisioner" to
"**machine user**". The product claim "WasmMachine owns
identity" has two layers; after this probe we know:

```
machine identity (claude.ai-machineID, userID,       — already works via $HOME ✓
 .claude.json contents, project state)                 (slice 4 abstraction)

user identity (USER, LOGNAME, cwd, maybe XDG_*)      — not wired, 3-env-var fix
                                                       (what slice 9 should do)

application credentials (OAuth tokens, API keys)     — delegated to the app via
                                                       the dotfile convention,
                                                       plus a decision on
                                                       OAuth-flow-vs-env-var
```

Credentials are not the primary slice-9 object. **Machine user
identity** is, and credentials fall out of it. The slice should
be narrow:

1. Launch the session shell with `cwd = $HOME`.
2. Set `USER`, `LOGNAME` to a machine-scoped identity (e.g.
   `machine` or the machine name).
3. Optionally set `XDG_CONFIG_HOME`, `XDG_CACHE_HOME`,
   `XDG_STATE_HOME` so XDG-aware apps also land in `$HOME`.
4. Decide whether `ANTHROPIC_API_KEY` is a first-class machine
   spec field (M1-38 path) or whether the user is expected to
   run `claude auth login` once per machine (M1-30 path).
5. Hold the keychain-reachability finding (M1-37) as a
   substrate concern, not a slice-9 blocker.

Nothing in this list requires a credential provisioner.
Nothing in this list requires knowing anything about Claude
specifically.

### Campaign map after the discovery probe

```
Slice 3   Machine exists while running             ✓
Slice 4   Machine owns durable state                ✓   ← also covers identity persistence
Slice 5   Machine owns installed capabilities       ✓
Slice 6   Machine starts capabilities               ✓
Slice 7   Human connects to machine                 ✓
Slice 8   Interactive terminal                      ✓
Slice 9   TBD — machine user, not credential provisioner
                findings M1-35..M1-39 ready for brief
```

## Milestone 1 — slice 9 findings (machine user environment)

**Status:** M1-30 is reclassified as *resolved by the slice-4
abstraction*, with the identity-plumbing gap M1-35 as the
actual slice-9 target. Both are closed here. M1-37 is
explicitly classified, not solved. M1-36 and M1-39 remain
open.

### Scope landed

Three sites changed. The sites alone define this slice:

```
crates/wasmos-machine-daemon/src/runtime/machine_user.rs   (new)
  const MACHINE_USER: &str = "machine"
  home_dir(durable) -> durable/home
  apply_env(cmd, home_dir)
    HOME, USER, LOGNAME, XDG_{CONFIG,CACHE,DATA,STATE}_HOME

crates/wasmos-machine-daemon/src/runtime/shell_session.rs   (session shell)
  env_clear → apply_env → PATH/SHELL/TERM/PWD/WASMMACHINE_*
  current_dir(home_dir)      (was: machine_durable_dir)
  PWD        = home_dir      (was: machine_durable_dir)

crates/wasmos-machine-daemon/src/runtime/claude_exec.rs    (startup capability)
  previously inherited the DAEMON's env
  now env_clear → apply_env → PATH/SHELL/TERM/PWD
  current_dir(home_dir)      (was: machine_durable_dir)

wasmmachine/src/main.rs                                     (create path)
  durable/home/ created at `wasmmachine create` time so every
  realization and session sees a valid $HOME from first boot

wasmmachine/src/main.rs                                     (create summary)
  new line: "Machine user    machine  (durable; $HOME at …)"
```

That is the whole slice. No new wire schema. No new HTTP
endpoints. No new readiness scope. No credential provisioner.
No API-key env injection.

### Decisions and why they are the shape they are

**Fixed username `"machine"`.** The brief: "exactly one default
machine user". A fixed string is the thinnest possible honest
answer. The machine's own name lives in `WASMMACHINE_NAME`,
which is a separate concept (the machine's identifier, not its
user's name). A per-machine derived username would have
suggested multi-user capacity we are not building and would
have made the "who" of the machine confusable with the "which".

**No new persisted state.** The machine user is a *property*
of the durable machine, not a *record* in it. It is the
constant `MACHINE_USER` plus the derived `home_dir(durable)`.
Nothing in `machine.json` describes it; nothing needs to.
This matches the campaign invariant: Desired is authority,
not identity.

**cwd = `$HOME`, not `durable/`.** The old cwd was durable
storage root. That is a substrate-shape leak — `durable/` is a
WasmMachine implementation detail, not something a user would
think about. Users land in their home like they do everywhere
else.

**XDG set to `$HOME/.{config,cache,local/share,local/state}`.**
Done because it was free and because an XDG-aware application
that falls back to `~/.config/<app>` picks machine-scoped
state automatically. Not done to accommodate any specific
application. The directories are not pre-created; applications
create them on first use (standard behaviour).

**Startup capabilities get the same env.** Before this slice,
`claude_exec.rs` set no env at all — it inherited the daemon's
env, which meant a startup `claude` could silently write to
the HOST user's `~/.claude.json`. That was a quiet correctness
hole slice 9 closes. The connect-session env story and the
startup-capability env story are now the same story.

### Acceptance matrix (as the brief defined it)

Probe setup: isolated state dir, `dev` machine with `claude`
capability + `claude` startup.

| Test | Expected | Observed |
|---|---|---|
| `$HOME` | machine-owned durable home | `/tmp/.../durable/home` ✓ |
| `$USER` | explicit machine user | `machine` ✓ |
| `$LOGNAME` | same machine user | `machine` ✓ |
| `pwd` after connect | `$HOME` | identical to `$HOME` ✓ |
| `claude /login` flow | normal PKCE | unchanged — browser URL + paste-back prompt ✓ |
| auth writes land | under machine HOME | `$HOME/.claude.json`, `$HOME/.claude/backups/` ✓ |
| kill/recreate instance | user state survives | same `machineID`/`userID`/`firstStartTime` after instance B ✓ |
| machine.json content | no credentials | only authority-model `secrets: []` field, no values ✓ |
| host API key absent | auth still works from state | no `ANTHROPIC_API_KEY` set anywhere; `.claude.json` persists correctly ✓ |
| host Claude removed | machine Claude usable | `which claude` → machine-owned path; `claude --version` succeeds ✓ |
| machine-user env in PTY | identical to pipe mode | PTY probe shows `USER=machine HOME=... pwd=$HOME` ✓ |
| host Keychain visibility | explicitly classified | PARTIAL, see below (M1-37) |

Twelfth row (money test — `dev$ claude` reaches TUI) is
inherited from slice 8 and re-verified under the new env.

### M1-30 — reclassified as resolved by slice 4

The brief's framing "credential provisioner" presupposed that
WasmMachine would own some new storage, data model, or
process to hand credentials to applications. The probe showed
that was the wrong level. Claude authenticates by writing
tokens into `$HOME/.claude/` using the ordinary dotfile
convention. Slice 4 made `$HOME` durable. Slice 9 pointed
`$HOME`, `USER`, and cwd at the right place and gave the
dotfile convention a coherent machine user to live under.
There is no credential provisioner. There is a durable `$HOME`.
That is enough. **M1-30 RESOLVED.**

### M1-35 — resolved

`$HOME` was already machine-owned; `cwd` was `durable/`,
`USER`/`LOGNAME` were empty, and `XDG_*` were unset.
Fixed as described above. **M1-35 RESOLVED.**

### M1-37 — classified, deliberately not solved

The brief said: "the output and observation model must not
claim `Host identity isolation: Yes` when it isn't true." The
probe produced a more nuanced result than slice-8's framing of
M1-37 anticipated.

Observation on the macOS development provider, running
`security list-keychains` and `security default-keychain`
from inside a machine session:

```
host baseline:                 host-user login keychain visible
HOST=<machine HOME> security:  host-user login keychain NOT in search list
inside wasmmachine session:    host-user login keychain NOT in search list
```

Why: the `security(1)` tool and much of Keychain Services
resolve "the user's login keychain" via `$HOME/Library/
Keychains/login.keychain-db`. By overriding `$HOME`, we
side-effectually remove the user's login keychain from the
process's search list. The host's **system** keychain
(`/Library/Keychains/System.keychain`) remains visible.

Classification:

```
Host identity isolation (macOS dev provider):  PARTIAL / UNRELIABLE

login keychain:          not reachable via standard HOME-based lookup
                         (coincidental, from the HOME override)
system keychain:         visible to `security list-keychains`
uid:                     inherited from host user
other credential APIs:   uid-scoped services (iCloud Keychain,
                         Keychain Services called with an explicit
                         keychain path, SecCode, file-permission
                         based host services) remain reachable
structural isolation:    NONE
```

This is **not** structural containment. It is a side-effect
of the HOME-override that happens to blind the one most
common lookup path for host user credentials. An application
that references `~zacharywhitley/Library/Keychains/
login.keychain-db` by absolute path, or that queries iCloud
Keychain, or that opens any other uid-scoped host service,
still reaches host identity.

The resolution of M1-37 lives in a real containment
realization (Firecracker, where guest uid is meaningful only
inside the guest). We will not pursue it on the macOS
provider. **M1-37 remains OPEN, now classified rather than
latent.** Any machine summary this provider emits must not
claim "Host identity isolation: Yes".

### M1-36 — preserved; next ownership violation

Unchanged from the discovery probe. The slice-9 code *mentions*
the finding in `claude_exec.rs`'s PATH comment, but does not
address it. The capability wrapper still shells out to host
`node`/`npm`. The brief said "That's the next ownership
violation" — a strong candidate for slice 10 because it asks
the deeper question "what does it mean for a capability to be
self-contained?" which may revisit the slice-5 definition.
**M1-36 OPEN.**

### M1-38 — recorded, intentionally not used

`ANTHROPIC_API_KEY` in the guest env yields `loggedIn: true,
authMethod: api_key` with no filesystem writes. This slice
does NOT exploit that path. The brief ruled it out: "secret
material masquerading as configuration" is not permitted in
Desired. If a later secrets abstraction materializes, it
would route through its own mechanism; this slice makes no
accommodation for it. **M1-38 OPEN by choice, not oversight.**

### M1-39 — preserved; stays cosmetic

Error messages and `claude doctor` still echo the host-visible
substrate path (`/tmp/wmp9/machines/dev/durable/home/...`).
Not virtualized here — Firecracker will give us guest-native
paths naturally. Building a path-rewriting illusion into the
macOS provider was explicitly ruled out by the brief.
**M1-39 OPEN, cosmetic.**

### Machine-user semantics summary

```
Machine
├── machine_id        urn:wasmmachine:local:<name>
├── durable storage   <machines>/<name>/durable/
├── capabilities      durable/capabilities/<id>/
└── user  (default; one per machine)
    ├── username      "machine"          constant
    ├── $HOME         durable/home       created at `wasmmachine create`
    ├── env           HOME, USER, LOGNAME, XDG_*_HOME
    │                 applied by machine_user::apply_env in every
    │                 process the machine owns (session + startup)
    └── application state   dotfiles under $HOME, owned by the apps
```

What this does NOT include, and what makes it honest:

```
NOT ├── host-identity isolation      — M1-37, structural, open
    ├── self-contained capability    — M1-36, orthogonal, open
    ├── credential provisioning      — delegated to the dotfile convention
    └── multi-user                   — not a Campaign II goal
```

### Campaign map after slice 9

```
Slice 3   Machine exists while running             ✓
Slice 4   Machine owns durable state                ✓
Slice 5   Machine owns installed capabilities       ✓
Slice 6   Machine starts capabilities               ✓
Slice 7   Human connects to machine                 ✓
Slice 8   Interactive terminal                      ✓
Slice 9   Machine user environment                  ✓   ← this slice
                M1-30 resolved (by slice-4 abstraction)
                M1-35 resolved
                M1-37 classified (OPEN; needs containment)
Slice 10  TBD — M1-36 is the leading candidate
                "what makes a capability self-contained?"
```

## Milestone 1 — slice 10 findings (capability closure — discovery)

**Discovery slice. No code change.** The brief for slice 10
asked for a characterization pass before any changes, on the
assumption that provisioned Claude silently depends on host
node/npm. This section records what the probe actually found.
The main finding **falsifies the slice-10 working hypothesis**:
Claude 2.1.294 is self-contained; M1-36 is resolved by the
vendor's packaging choice; the "capability closure" problem
reduces, for this capability, to a non-problem. The slice-9
observation of host `node`/`npm` in the npm debug log was a
`claude doctor` self-check artifact, not a runtime dependency.
No abstraction was demanded by the evidence, so none was
written. Slice 10 is closed as a discovery slice.

### What the artifact actually is

```
capabilities/claude/
├── bin/claude          Mach-O 64-bit arm64 executable
│                       236 MB, Bun-compiled, embedded JSC
│                       (__BUN, __jsc_int, __jsc_opcodes segments)
│                       dyld deps: 4 macOS system libs
│                         libicucore.A.dylib
│                         libresolv.9.dylib
│                         libc++.1.dylib
│                         libSystem.B.dylib
│                       (resolved via the macOS dyld shared cache;
│                        no additional on-disk files required)
└── manifest.json       capability_id, provisioner, source_at_
                        provision_time, artifact_relpath,
                        artifact_bytes
```

The slice-9 characterization of this artifact as "a wrapper
that shells out to host node/npm" was **wrong at the artifact
level and right at the behavioral level under slice-9 env**.
At the artifact level, it is a complete self-contained
executable. Behaviorally, when host PATH contained `npm`, a
specific `claude doctor` probe fired `npm config get prefix`
to check whether a parallel npm install existed. That was a
*feature* of doctor, not a dependency of claude.

### Progressive host-removal results

Probe setup: `dev` machine with `--with claude --startup
claude`, pipe-mode sessions. PATH narrowed at the session
inside the machine. Nothing on the host was deleted.

| PATH shape inside the session | `claude --version` | `claude --help` | `claude auth status` | `claude doctor` | `claude` TUI | npm log appears |
|---|---|---|---|---|---|---|
| full host PATH (slice-9 default) | ✓ | ✓ | ✓ | ✓ | ✓ (slice 8) | yes |
| capability + macOS core (`/bin`, `/usr/bin`, …) | ✓ | ✓ | ✓ | ✓ (no npm probe) | n/a | no |
| capability bin only | ✓ | ✓ | ✓ | n/a (`\| head` not available) | ✓ (verified via PTY) | no |

**TUI under capability-bin-only PATH**: the welcome banner,
theme picker, and syntax demo all render. Claude requires
nothing on PATH to execute its interactive flow.

**dyld**: `otool -L` of the claude binary shows four macOS
system libraries, all under `/usr/lib/`. On Big-Sur-and-newer
macOS these resolve via the dyld shared cache, which is part
of the OS, not an on-disk .dylib set. `DYLD_PRINT_LIBRARIES`
is stripped from hardened binaries so dynamic open-tracing
isn't available on this provider, but static analysis plus
the successful runs under capability-only PATH give the same
answer.

### Reconciliation does handle entrypoint-absent

The brief anticipated a negative test:

> Delete one required private runtime artifact … then
> `wasmmachine start dev` must observe `Provisioned=No` and
> reconcile the missing closure.

Observed:

```
precondition:  CAP_BIN was renamed to CAP_BIN.hidden
               ls CAP_BIN → No such file or directory
start command: reports provisioned: present
postcondition: CAP_BIN exists again as a 236MB Mach-O; the
               .hidden file is still there as a stale copy
```

That means the provisioner's observe→realize→observe loop
*did* run: it saw the artifact absent, re-provisioned from
`source_at_provision_time` in the manifest, and the final
observation returned "present". The user-visible JSON reports
only the final observation. **Reconciliation works for the
entrypoint-is-closure case.**

The stronger observation the brief anticipated — detect
*corrupted* closure, not merely absent — is not currently
implemented. observe() checks file existence, not content.
For a single-artifact capability this gap is low-risk
(a corrupted claude binary would fail to exec and surface
elsewhere), but it is a real gap if we ever provision a
capability whose closure is multi-file.

### Reclassification

**M1-36 → RESOLVED-BY-VENDOR.** Formal wording:

> **M1-36 RESOLVED-BY-VENDOR — Claude Code 2.1.294 is
> distributed as a self-contained Bun-compiled native
> executable. Observed Node/npm activity originated from
> Claude Doctor's installation-method detection and is not
> required for execution. Capability execution succeeds with
> PATH restricted to the machine-owned capability directory.
> Reopen if the vendor distribution changes such that
> execution requires external private runtime artifacts.**

The reclassification is on the finding, not on the invariant.
The product claim "a provisioned capability has everything it
requires from the machine to execute" is **true for this
capability today**, and the resolution text names the exact
circumstance that would re-open it.

**New candidate: M1-40 WATCH-ITEM — base userspace.** The
brief anticipated:

> M1-40 BASE-USERSPACE-GAP — capabilities can own their
> private runtime closure, but machine sessions still inherit
> fundamental executables/libraries from the host because the
> Wasmtime development realization has no defined machine
> userspace.

The probe confirms this exists, but at a thinner surface than
expected because Claude needs almost nothing from the base.
What the SESSION needs:

```
/bin/bash              session shell (launched by the daemon)
/usr/bin/env           POSIX convention; no claude dependency on it
/usr/lib/* (via dyld shared cache)   macOS system libs
```

What claude optionally *integrates with* (not runtime
closure):

```
/usr/bin/git           when the user asks about a repo
/usr/bin/open          when claude auth login opens the browser
anything the user types into Bash tool
```

Both sets live outside the machine's ownership. On the macOS
Wasmtime development provider this is fine because the host
IS the base userspace, and that is a property of the provider,
not of WasmMachine. On a Firecracker realization, "what's in
the base userspace of the guest" becomes a real question —
the answer would be a small posix root (bash, coreutils,
cert bundle, maybe git) that is provider-defined and not a
capability.

**M1-40 recorded as WATCH-ITEM.** No action needed on this
provider. The Firecracker realization will need to answer it
honestly, probably by shipping a minimal base image rather
than by inventing a new "base-userspace capability" concept
inside WasmMachine.

### Decision: Slice 10 closes as a discovery slice, no code

The brief sketched a slice built around the assumption that
Claude needed a private Node runtime. The evidence falsifies
that assumption, so there is no abstraction demanded by the
evidence. Three honest options were considered — A (stop),
B (strengthen `observe()` with hash/size validation), and
C (introduce a second capability to force the multi-file
closure case) — and **A was chosen**.

B is sensible but unmotivated. The current semantic claim is:

```
Claude provisioned  ⇔  required artifact exists
```

For Claude 2.1.294 the entrypoint IS the private runtime
closure. When a capability lands for which that isn't true,
the provisioner's `observe()` contract already gives the seam
to strengthen; writing hash validation now would be
architecture in search of a requirement.

C is not manufactured here either. The next real capability
will provide a better test than an artificial Python
experiment.

**What the probe did produce**, besides falsifying the
hypothesis, is a cleaner statement of a distinction we had
been running together:

```
Capability closure           Machine userspace
      ≠

Claude's closure =           macOS provider's userspace =
  claude binary                /bin/bash
  + platform ABI               /usr/bin/env
                               macOS loader/system libs
                               …
```

Capability closure is a **capability concept** that WasmMachine
owns. Machine userspace is a **provider property** that the
realization owns. On the macOS Wasmtime development provider
these are both answered by the host OS and so look the same
problem; on Firecracker they will be visibly distinct, with
the base image answering machine userspace while capability
closure remains unchanged.

### Acceptance matrix (as the brief defined it)

| Test | Expected | Observed |
|---|---|---|
| provision Claude | closure realized into machine-owned state | self-contained 236MB native binary copied into capabilities/claude/bin ✓ |
| observe Claude | Provisioned=Yes only if required closure complete | entrypoint-is-closure for this capability; current observe is file-exists, which equals closure-complete for this artifact ✓ (B would strengthen) |
| remove host Claude | works | PATH-based removal: machine `claude` still resolves ✓ |
| remove host Node | works | ✓ — `claude` runs; no npm probe fires |
| remove host npm | works | ✓ — no .npm artifacts appear under machine HOME |
| kill machine realization | new instance | from slice-9, ✓ |
| reconnect | machine environment coherent | ✓ |
| `claude --version` | works | ✓ under PATH = capability-only |
| interactive `claude` | TUI works | ✓ under PATH = capability-only (banner + theme picker + syntax demo) |
| existing authentication | survives | ✓ (slice 9) |
| second `start` | no reprovision | ✓ — provisioner skips when artifact present |
| `machine.json` | still Desired only | ✓ (slice 9) |
| negative: delete entrypoint | observes absence, reconciles | ✓ — re-provisions from manifest's `source_at_provision_time` |

### M1-37 remains untouched

The brief was explicit: do not let capability closure turn
into host isolation. Slice 10 does not change the Wasmtime
provider's host-UID surface. M1-37's PARTIAL/UNRELIABLE
classification from slice 9 is unchanged.

### M1-20 remains out of scope

Wasmtime CLI as a provider-implementation dependency is still
a provider concern, not a capability concern. The slice-10
probe did not even touch it.

### Campaign-II checkpoint

Slice 10 is the point at which Campaign II stops being a
series of substrate experiments and becomes a **usable
product spine**. What has been demonstrated end-to-end:

```
Machine identity                                   ✓
Runtime realization                                 ✓
Independent observation                             ✓
Durable machine state                               ✓
Capability provisioning                             ✓
Capability startup                                  ✓
Interactive connection                              ✓
PTY semantics                                       ✓
Machine user                                        ✓
Durable application state                           ✓
Claude Code TUI                                     ✓
Capability host-independence                        ✓
```

The remaining open findings are deliberately
provider-related:

```
M1-18   Firecracker child ownership bug
M1-20   Wasmtime CLI dev-host dependency
M1-37   host-UID security isolation
M1-40   base-userspace ownership
```

Each of these smells like the same next experiment:

> **Does the product spine survive replacement of the macOS
> development realization with an actual containment
> realization?**

That is slice 3b coming back around with a very different
significance. Earlier, Firecracker would merely have proved
we could start another provider. Now it tests the entire
machine we've built. M1-18, M1-37, and M1-40 all land in that
same experiment.

### Two legitimate post-checkpoint branches

The campaign now has two product-derived directions, neither
of which is a stronger candidate than the other on first
principles:

```
                 Campaign-II product spine
                           ✓
                         /   \
                        /     \
             containment       secret authority
             Firecracker       RustyVault / Wasm
                 │                  │
           M1-18 / 37 / 40    M1-30 / 38 evolution
```

**Containment branch** addresses the four provider-shaped
findings above by replacing the Wasmtime macOS development
realization with a Firecracker-based one. The macOS provider
stays; it is just no longer the only realization shape. The
substrate audit that already landed in the campaign (slice 2
"narrow substrate audit") set up exactly this question.

**Secret authority branch** addresses the shape of M1-30 that
slice 9 did not fully resolve: credentials that applications
need but WasmMachine should not persist in Desired. The
sketch is to treat the machine's secret authority as a
first-class component, separate from the ordinary durable
filesystem — a reference to a secret can live in Desired,
but the value cannot. The RustyVault/Wasm project is the
nearest candidate implementation and warrants a narrow
feasibility audit (storage/sealing model, Wasm/WASI boundary,
auth model, secret engines, lease/revocation, server-shaped
vs embeddable) *before* a design slice. That audit is a
separate activity, not part of this closure.

**Neither branch is chosen in this doc.** Slice 10 is the
closure of the current sequence; branch selection is the
start of the next.

### Campaign map after slice 10

```
Slice 3   Machine exists while running             ✓
Slice 4   Machine owns durable state                ✓
Slice 5   Machine owns installed capabilities       ✓
Slice 6   Machine starts capabilities               ✓
Slice 7   Human connects to machine                 ✓
Slice 8   Interactive terminal                      ✓
Slice 9   Machine user environment                  ✓
Slice 10  Capability closure — discovery, no code   ✓
                hypothesis "claude needs host node/npm"
                falsified. M1-36 RESOLVED-BY-VENDOR.
                M1-40 WATCH-ITEM — base userspace is a
                provider property, not a capability one.
                Capability closure ≠ Machine userspace.

Next      Not labeled a slice yet. Two legitimate branches:
          — containment realization (Firecracker)
          — secret authority (RustyVault audit → design)
          Branch selection is a separate decision.
```

## Milestone 1 — upgraded acceptance test

Replaces the "make `start dev` do something real" scope.

> **Create a machine with a declared capability, start it with
> a declared startup capability, connect to it, verify both
> are available, stop it, restart it, reconnect, and verify
> the machine's durable state survived.**

Covers both acceptance tests A (product-is-a-machine) and the
first substantial fragment of B (useful for Claude Code).
Decomposes along the capability-lifecycle split:

- `create ... --with <c>` — records declared capabilities;
  provisioning is a `start`-time reconciliation concern, not a
  `create`-time action. See the capability lifecycle section:
  declare at `create`, realize at `start`.
- `start` — materializes a running instance; launches declared
  startup capabilities.
- `connect` — attaches the operator to the running instance.
- `stop` → `start` → `connect` — exercises durable state
  survival.

Each of these is its own first break. The thinnest honest
attempt at each is still the operating rule.

## Related documents

- `docs/research/fresh-user-walk-report.md` — Campaign I.
- `crates/wasmos-authority-model/` — the composition surface
  Campaign II orchestrates.
- `crates/wasmmachine-inspect-cli/` — the renderer the shell
  calls into (or whose output shape it mirrors).
- `wasmos/wasmmachine/` — the product shell this campaign
  builds.
