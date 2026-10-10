# ADR 0040 — Microsoft MXC as an optional native execution provider

- **Status:** Accepted (2026-10-10)
- **Date:** 2026-10-10
- **Supersedes:** —
- **Superseded by:** —
- **Related:**
  [ADR-0021](ADR-0021-wasmos-host-capability-authority.md) (capability
  authority), [ADR-0035](ADR-0035-native-build-capability.md)
  (native-build capability as a wasmos capability), the MXC-WasmMachine
  Integration design brief pasted during the implementation session,
  and [docs/design/mxc-integration-reconciliation.md](../design/mxc-integration-reconciliation.md)
  (what the brief wanted vs. what already existed in-tree).

## Context

The ADR-0035 broker/provider/capability chain shipped seven native
providers (`local`, `aws`, `azure`, `digitalocean`, `firecracker`,
`flyio`, `gcp`). Microsoft's open-source MXC
(https://github.com/microsoft/mxc) adds another viable backend: a
policy-driven, layered-containment execution system whose Linux
default is Bubblewrap, with LXC/Hyperlight/MicroVM/Seatbelt/
ProcessContainer/WSLC/IsolationSession also available per host.

The MXC-WasmMachine Integration design brief proposed building MXC
as a new native execution provider, with Cargo compilation as the
first consumer. On inspection, the brief's "Slice 1" (provider-
neutral contract) overlapped substantially with ADR-0035; only one
new provider crate was actually required.

## Decision

Add `wasmos-exec-provider-mxc` as a new `ExecutionProvider`
implementation that wraps `mxc-sdk = "=1.0.0"`'s Bubblewrap backend.
Register it alongside `wasmos-exec-provider-local` in
`wasmos-cargo-cli` behind an optional `mxc` feature; when enabled,
register MXC *first* so `NetworkPolicy::Offline` requests prefer the
sandbox over the host-process local provider.

Per the brief:

1. **Capability-oriented service model preserved.** The agent-facing
   contract is `tegmentum:cargo@0.1.0` (`wit/cargo/build.wit`); MXC
   is never visible to the agent.
2. **MXC SDK imports isolated to the adapter crate.** Only
   `wasmos-exec-provider-mxc` imports `mxc_sdk::v1`.
3. **Linux Bubblewrap only in the MVP.** Other MXC backends map to
   `BrokerError::NoProviderMatches` at admission.
4. **Deny network by default.** `can_satisfy` accepts only
   `NetworkPolicy::Offline`; `CargoStandard` and `Custom` are
   MVP-rejected per the design brief's "deny-by-default" posture.
5. **Fail closed on unsupported policy.** `can_satisfy` returns
   false when the host cannot enforce mandatory limits (via
   `cgroup::probe_support` on non-Linux or an unwritable
   `wasmos.slice/`).
6. **Fixed command wrapper for sh-exec safety.** `wasmos-cargo-wrapper`
   (shipped by `wasmos-cargo-staging`) reads a structured
   `BuildRequest` JSON from a known path and invokes cargo via
   argv — never through the shell. Supplied via a host-controlled
   read-only mount so no caller can replace it.
7. **cgroup v2 enforcement.** `wasmos-exec-provider-mxc/src/cgroup.rs`
   wraps `/sys/fs/cgroup/wasmos.slice/<lease>/` for `memory.max` /
   `cpu.max` / `pids.max` + `cgroup.kill` cleanup verification per
   design brief §9. Linux-only; stub-returns-Unsupported on other
   platforms.

## Consequences

**Positive:**

- Operators get a backend-neutral sandbox for cargo-grade workloads
  on Linux without introducing a new orchestrator.
- MXC's typed Rust SDK (v1.0.0) does the heavy lifting; our adapter
  stays small and auditable.
- Replacement is one feature flag away: swap `--features mxc` for a
  future `--features firecracker` or `--features hyperlight` with no
  agent-visible change.

**Negative / residual risks:**

- Bubblewrap shares the host kernel. For highly adversarial
  multi-tenant execution, a true VM boundary is still required —
  design brief §6.1 documents this as an explicit tier limitation.
- MXC SDK API churn: `mxc-sdk` is at v1.0.0 (published 2026-10-06)
  with 493 commits on `main`. We pin the exact version; upgrades
  go through the adversarial-corpus qualification campaign
  (§12.5 + `tests/adversarial/`).
- Live cgroup v2 execution is Linux-only. macOS/Windows developer
  machines are compile-only.

**Deferred (tracked in docs/design/mxc-integration-reconciliation.md
§Revised slicing):**

- Second backend (LXC / Hyperlight / MicroVM): per-backend
  capability matrices + native validation, when a concrete workload
  wants stronger isolation than Bubblewrap.
- Pre-fork cgroup join: today the parent pid attaches post-spawn,
  leaving a small window during which descendants escape; a wrapper-
  level pre-exec cgroup join closes the window.
- Live adversarial corpus run in CI: the harness scaffolds
  `tests/adversarial/*/` + the `#[ignore]` live-execution test;
  Linux CI runners should execute it with `--ignored`.
- `tegmentum:cargo@0.1.0` WIT bindings: the contract is specified;
  wit-bindgen generation + a WIT-driven consumer are a future arc.

## Alternatives considered

1. **Build the broker ourselves.** Rejected: ADR-0035 already
   shipped it; the "Slice 1" of the brief was a design accident.
2. **Expose MXC's container API to agents directly.** Rejected: the
   whole point of ADR-0035 is that agents request *capabilities*
   (`cargo`), not infrastructure.
3. **Depend on a different sandboxing library (nsjail, firejail,
   gvisor).** Deferred: MXC's typed Rust SDK + policy schema +
   backend abstraction map cleanly onto the ADR-0035
   `ExecutionProvider` trait; nsjail et al would require more
   adapter code without clear advantage.
4. **Skip cgroup v2 for MVP.** Rejected: the design brief §9 is
   explicit that MXC's process timeout is not a complete resource
   isolation mechanism; shipping without cgroup enforcement would
   mislead operators about the actual threat model.
