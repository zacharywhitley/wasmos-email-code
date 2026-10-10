# ADR 0041 — Remote worker transport (scaffold)

- **Status:** Scaffold (2026-10-10); full acceptance deferred to the
  track-K-full implementation arc.
- **Date:** 2026-10-10
- **Supersedes:** —
- **Superseded by:** —
- **Related:**
  [ADR-0035](ADR-0035-native-build-capability.md) (native-build
  capability + broker/provider trait that this transport will carry
  off-host),
  [ADR-0040](ADR-0040-mxc-native-execution-provider.md) (MXC adapter —
  one example provider the remote protocol must NOT embed),
  the MXC-WasmMachine Integration design brief §10, and
  [docs/design/mxc-integration-followup.md](../design/mxc-integration-followup.md)
  track K.

## Context

ADR-0035 Phase 1 shipped the broker/provider contract with local
providers only. Scaling beyond a single host means a worker fleet
reachable over the network, and the design brief §10 lays out the
non-negotiables:

- Authenticated transport
- Mutually verified worker identity
- Bounded streaming (no unbounded in-memory buffering)
- Explicit job leases with generation numbers
- No MXC-specific types in the wire protocol

The scaffold ships the wire types; the transport implementation
follows.

## Decision

Introduce `wasmos-exec-protocol-remote` (scaffold-only in this ADR).
It exports:

- `Generation(u64)` — opaque broker-controlled generation per lease
- `RemoteLease { lease_id, worker_id, generation, issued_at_ms,
  expires_at_ms, broker_signature }` — wire form of a broker-issued
  lease
- `AuthEnvelope<T> { payload, issuer, audience, signature,
  issued_at_ms, expires_at_ms }` — generic signed envelope
- `RemoteJobRequest { lease, job_id, requirement_bytes,
  invocation_bytes }` — provider-neutral prepare-job call
- `RemoteTerminalEvent { Exited, Failed, LeaseExpired,
  WorkerUnreachable }` — terminal outcomes
- `is_lease_expired(&lease, now_ms)` — pure expiry predicate

Deferred to track K-full:

- A concrete transport (mTLS or signed-envelopes-over-HTTP).
- The signing scheme (likely ed25519 to match ADR-0040 provenance).
- The worker-side `RemoteWorker` daemon that accepts
  `RemoteJobRequest` + streams terminal events back.
- Reconnect / retry / backoff policy.
- Reconciliation of outstanding jobs after a broker or worker
  restart.

## Consequences

**Positive:**

- Downstream crates can type-check against the stable wire shape
  without blocking on the transport decision.
- `requirement_bytes` + `invocation_bytes` are opaque so the broker
  doesn't need to leak its serialisation format details to the
  transport.
- Provider-neutral by construction — MXC-specific `Containment`
  types never cross the wire.

**Negative:**

- Nothing actually talks to a remote worker yet. The local-worker
  story is still what every deploy uses.
- `requirement_bytes` + `invocation_bytes` as base64 strings add
  size + require re-serialisation on both sides. An alternative
  (binary wire format via rmp or bincode) belongs in K-full.
- `AuthEnvelope<T>` is a sketch, not a verified-signature type;
  the broker + worker implementations must share one canonical
  implementation.

## Alternatives considered

1. **Reuse webmachine-controld's existing HTTP endpoints as the
   transport.** Rejected: that control plane is for machine
   lifecycle, not provider worker leases.
2. **Build remote transport before scaffolding types.** Rejected:
   locking in a signing scheme + wire format without downstream
   crates typing against them tends to produce retrofits.
3. **Skip the remote transport entirely + rely on cloud providers'
   APIs.** Partially the current shipping story. But §10 is explicit
   that a provider-neutral remote worker is wanted for workloads
   where the cloud provider's own control plane isn't the right fit.
