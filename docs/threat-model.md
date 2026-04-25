# WasmMachine Threat Model

## Security Claim

WasmMachine does not trust storage, transport, tags, deployment targets, or runners by default. Trust is established through content identity, verification, admission, and typed execution reports.

A WasmMachine is trusted only to the extent that its identity, artifacts, admission decision, and execution report can be verified.

## Assets

| Asset | What It Is | Where It Lives |
|-------|-----------|----------------|
| MachineSpec identity | `machine_id = digest(sealed_spec)` | Derived, not stored |
| Artifact blobs | Kernel, rootfs, disks, tools, snapshots | Local store, bundles, remote sources |
| Bundle integrity | MachineSpec + verified blobs as transport package | `.wmachine` files |
| Local store correctness | Verified cache of content-addressed blobs | `~/.wasmmachine/store/` |
| DeploymentPlan admission | Record of capability/resource checks | In-memory during `run` |
| Attachment bindings | Filesystem, network, stdio realized from plan | Launch configuration |
| DeploymentInstance reports | Exit status, stdout, stderr, machine_id | `RunResult` / JSON output |

## Threats and Mitigations

### T1 — Artifact tampering

**Threat**: An attacker modifies a kernel, rootfs, tool, or disk image after it was published.

**Mitigation**: ArtifactRef digest is identity. The resolver computes blake3/sha256 over fetched bytes and compares to the declared digest. Size is also checked independently. Mismatched bytes are rejected before store admission.

**Evidence**: `resolver::tests::resolve_rejects_mismatched_digest`, `transport_returning_wrong_content_rejected`, `transport_returning_extra_bytes_rejected`, `transport_returning_truncated_bytes_rejected`.

### T2 — Manifest tampering

**Threat**: An attacker modifies a MachineSpec after sealing — changing the name, capability profile, or artifact references.

**Mitigation**: `machine_id` is computed from the spec content via `seal()`. `verify_id()` detects any modification. Bundle ingest rejects tampered manifests. The remote runner rejects responses where `machine_id` differs from the request.

**Evidence**: `machine_spec::tests::modified_spec_fails_verify`, `bundle::tests::s4_5_tampered_manifest_rejected`, `remote_runner::tests::d4_4_identity_mismatch_rejected`.

### T3 — Mutable tag confusion

**Threat**: A named reference (`my-machine`) is updated to point to a different machine, and the user runs the wrong machine without realizing.

**Mitigation**: Named refs are convenience pointers into the local store, not authoritative identity. The `machine_id` (content digest) is always computed and displayed. The operator sees the digest in every output — human and JSON. There is no `:latest` tag. There is no push-to-overwrite at the identity level.

**Non-claim**: Named refs in the local store can be overwritten. WasmMachine does not prevent the operator from updating a name. It does ensure the `machine_id` changes visibly when the underlying spec changes.

### T4 — Malicious transport

**Threat**: A network source (HTTPS, S3, IPFS) returns crafted content that passes size checks but carries a different payload.

**Mitigation**: The resolver never trusts transport metadata. It computes the digest of the fetched bytes independently. A source returning content with the correct size but wrong hash is rejected by digest verification. Sources are retrieval hints, not identity.

**Evidence**: `resolver::tests::transport_returning_wrong_content_rejected`.

### T5 — Poisoned local cache

**Threat**: An attacker or bug corrupts a blob in the local store after it was admitted.

**Mitigation**: The local store admits blobs only after digest verification. If a blob is corrupted after admission, `verify_bytes()` can detect the mismatch. The `materialize` path can re-verify cached blobs when `verify_before_launch` is set in execution constraints.

**Residual risk**: The current in-memory store does not re-verify on `get()`. A filesystem-backed store should re-verify on read in strict trust mode.

### T6 — Bundle substitution

**Threat**: An attacker replaces a `.wmachine` bundle file with one containing different artifacts or a different manifest.

**Mitigation**: Bundle ingest verifies every blob against its declared digest before store admission. The manifest's `machine_id` is checked via `verify_id()`. A bundle containing tampered blobs results in `blobs_rejected > 0`. A bundle with a tampered manifest is rejected entirely.

**Evidence**: `bundle::tests::s4_4_tampered_blob_rejected`, `bundle::tests::s4_5_tampered_manifest_rejected`.

### T7 — Unauthorized attachment access

**Threat**: A machine gains filesystem or network access that was not declared in its capability profile or admitted in the deployment plan.

**Mitigation**: Attachments are derived from the MachineSpec capability profile. Each attachment is checked against the deployment plan's admission decisions. Network access is denied unless explicitly admitted. The runner environment and `--dir` flags reflect only admitted bindings. `NotBound` attachments produce no environment variables or flags.

**Evidence**: `attachments::tests::d3_2_network_not_bound_if_not_admitted`, `d3_3_not_bound_excluded_from_env`, `d3_5_missing_required_prevents_completion`.

### T8 — Target capability mismatch

**Threat**: A machine is deployed to a target that cannot satisfy its requirements — insufficient memory, CPU, or missing network — and fails at runtime instead of at admission.

**Mitigation**: `plan_deployment()` checks target resources against spec requirements before execution. Insufficient memory, CPU, or missing network are denied at admission with typed `PolicyDecision` records. The runner refuses non-admitted plans.

**Evidence**: `deploy_plan::tests::d1_3_insufficient_memory_denied`, `d1_3_insufficient_cpu_denied`, `d1_4_network_denied_by_target`, `d1_4_network_denied_by_policy`.

### T9 — Remote identity mutation

**Threat**: A remote runner executes a different machine than requested, or modifies the `machine_id` in the response to claim it ran the requested machine.

**Mitigation**: The `ExecutionRequest` carries `machine_id`. The `ExecutionResponse` must echo it exactly. `process_response()` compares the two and rejects mismatches with `RemoteError::IdentityMismatch`.

**Evidence**: `remote_runner::tests::d4_4_identity_mismatch_rejected`.

**Non-claim**: WasmMachine cannot verify that the remote host actually executed the declared machine. It can only verify that the remote host claims to have done so with the correct identity. Proving honest execution requires attestation beyond the current scope.

### T10 — Transport failure confused with execution failure

**Threat**: An SSH connection failure or HTTP timeout is reported as a machine execution failure, causing incorrect operational response.

**Mitigation**: `RemoteError` has distinct variants: `TransportFailed`, `RemoteExecutionFailed`, `RemoteDenied`, `RemoteMaterializationFailed`, `ProtocolMismatch`. The `is_transport()` and `is_execution()` methods allow programmatic distinction.

**Evidence**: `remote_runner::tests::d4_7_transport_failure`, `d4_7_execution_failure`, `d4_7_timeout_is_execution_failure`.

### T11 — Runner invents host access

**Threat**: The runner grants the machine access to host resources (files, network, devices) that were not declared or admitted.

**Mitigation**: The runner builds launch configuration from the deployment plan and realized attachments only. `build_launch_config()` is a pure function of the plan. `realize_attachments()` checks each attachment against plan admission decisions. There is no `--privileged` flag.

**Evidence**: `attachments::tests::d3_3_env_only_admitted`, `d3_2_network_not_bound_if_not_admitted`.

### T12 — JSON/human output ambiguity

**Threat**: An operator or automation tool misparses structured output because human diagnostics and machine output are mixed.

**Mitigation**: `--json` emits a stable `RunResult` schema. Human output goes to a separate format that is explicitly not valid JSON. The two modes are tested to be mutually exclusive in structure.

**Evidence**: `run_ux::tests::r1_7_human_format_not_json`, `r1_6_json_roundtrip`.

## Non-Claims

WasmMachine explicitly does not claim:

**Remote host honesty after execution starts.** Once bytes are handed to a remote runtime, WasmMachine cannot verify what actually happened. The `ExecutionResponse` is a claim, not a proof. Attestation, TEEs, or reproducible builds are required for stronger guarantees.

**Malicious kernel/rootfs behavior.** WasmMachine verifies that the kernel and rootfs match their declared digests. It does not analyze their behavior. A correctly-digested kernel that contains a backdoor will pass all verification checks.

**Mutable name trustworthiness.** Named refs (`my-machine`) are local convenience pointers. They can be overwritten. WasmMachine ensures the `machine_id` is always visible and correct, but it does not prevent the operator from pointing a name at a different machine.

**Workload sandboxing replacement.** WasmMachine's capability profile and attachment system restrict what the runner configures. The actual sandboxing of the running workload depends on the runtime (wasmtime, container, VM). WasmMachine controls the admission and configuration, not the sandbox enforcement.

**Confidential execution.** WasmMachine does not encrypt artifacts at rest or in transit (beyond what the transport provides). It does not run inside a TEE. Digest verification proves integrity, not confidentiality.

**Semantic equivalence across targets.** The same MachineSpec run on local wasmtime and on a Fly.io machine may produce different results due to runtime differences, timing, resource limits, or environmental factors. WasmMachine preserves identity, not behavior.

## Trust Boundaries

```
┌─────────────────────────────────────────────────┐
│  Operator / CLI                                  │
│  (trusts: own input, local policy)               │
├─────────────────────────────────────────────────┤
│  Admission (D1)                                  │
│  (trusts: sealed MachineSpec, deployment policy) │
│  (does not trust: target claims, transport)      │
├─────────────────────────────────────────────────┤
│  Local Store (S3)                                │
│  (trusts: digest verification at admission)      │
│  (does not trust: blob contents semantically)    │
├─────────────────────────────────────────────────┤
│  Resolver (S2)                                   │
│  (trusts: nothing from transport)                │
│  (verifies: size + digest of every fetch)        │
├─────────────────────────────────────────────────┤
│  Local Runner (D2)                               │
│  (trusts: admitted plan)                         │
│  (does not trust: unadmitted capabilities)       │
├─────────────────────────────────────────────────┤
│  Remote Runner (D4)                              │
│  (trusts: protocol version, machine_id echo)     │
│  (does not trust: remote honesty post-launch)    │
└─────────────────────────────────────────────────┘
```

## Doctrine

A WasmMachine is trusted only to the extent that its identity, artifacts, admission decision, and execution report can be verified.

Trust does not flow from names, tags, storage locations, transport protocols, or deployment targets. Trust flows from content digests, sealed identity, admission contracts, and typed verification results.
