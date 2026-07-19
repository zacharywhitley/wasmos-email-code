# FC-0023 — Conformance Suite

- **Status:** Draft, pending real-user validation (see [spec/README.md § RFC status designations](README.md#rfc-status-designations))
- **Version:** 0.1
- **Depends on:** FC-0004 (Standard WIT Interfaces — the surface the
  suite pins behaviour through), FC-0010 (Runtime Capability Broker —
  broker semantics the suite exercises), FC-0018 (Phase 6 Role
  Exports — the role-export dispatch order the suite exercises)
- **Enables:** Third-party FortuneCookie runtimes that prove interop by
  running a common fixture set instead of chasing byte-level parity
  with the reference wire encoding.

## Abstract

FortuneCookie has always described its behaviour at two altitudes:

- The **wire form** (FC-0002 canonical `.fc` envelope; FC-0014 WIT →
  canonical CBOR mapping) — what a well-formed cookie looks like on
  the network.
- The **guest interface** (FC-0004 standard WIT interfaces) — what a
  hosted component sees when the runtime calls it.

Between the two there is a runtime — the piece that parses the wire
form, verifies it, drives the graph, and hands each hosted component a
`ctx`. Everything an operator cares about — *did the signature
verify?*, *what grants did the authorizer emit?*, *what did the
producer contribute to the attribute bag?* — is observable through the
runtime, but that runtime's behaviour has never been pinned as a
first-class artefact.

FC-0023 introduces a fixture-based **conformance suite** that pins the
observable behaviour of a FortuneCookie runtime through the FC-0004 WIT
interface. Each fixture is a two-file bundle:

- A canonical `.fc` envelope (the input the runtime receives).
- A companion `.expected.toml` (the runtime-observable outcome the
  runtime SHALL produce).

A conforming runtime implements the [`ConformanceRuntime`
trait](#conformanceruntime-trait), runs each fixture through it, and
asserts the observed outcome matches the file. The reference wasmtime
runtime is one implementation; alternative runtimes (native, JS,
different WebAssembly engine, alternative wire encoding) are
compliant iff they pass the same suite.

## Motivation

Schemas describe **syntax**. Conformance is **behaviour**. A runtime
that parses every FC-0002 envelope correctly still fails users if its
Phase 6 order dispatches produce nodes after verify nodes; if its
`aggregate_decision` doesn't fold `Abstain` under the identity element;
if its authorize surface silently discards `Ok(vec![])` instead of
preserving an empty grant list. None of these are wire-format issues,
and none of them surface unless the runtime is driven end-to-end.

FortuneCookie needs a behavioural bar so:

- Alternative implementations can prove interop **without** agreeing on
  the wire encoding. A JSON-envelope runtime or a protobuf-envelope
  runtime that preserves the WIT-visible semantics is still compliant.
- The reference runtime has a regression net that survives internal
  refactors. Today's per-crate unit tests catch layer-local bugs, but
  the aggregation layer that a hosted policy actually observes is only
  exercised through crate-specific integration tests that scattered
  across the workspace.
- New runtimes can bootstrap against a known-good corpus rather than
  reverse-engineer behaviour from the reference implementation.

The suite is not a substitute for FC-0002 (wire format) or for
individual RFC test vectors. It sits above them: given the wire form
and the WIT interface are correctly implemented, the suite pins how the
runtime STITCHES the two together.

## Suite structure

The suite lives at `spec/conformance/fixtures/` and is organised by
category. Each category exercises one behavioural axis:

| Category           | Category byte | What it pins                                                   |
| ------------------ | ------------- | -------------------------------------------------------------- |
| `verify`           | `0x01`        | Verify-only decisions (allow/deny/abstain/challenge).          |
| `signatures`       | `0x02`        | Single-signer trust + crypto verification.                     |
| `multi_signer`     | `0x03`        | m-of-n signatures, mixed trust states.                         |
| `delegation`       | `0x04`        | FC-0007 chain walking, expiry/scope narrowing.                 |
| `timing`           | `0x05`        | `issued` / `not-before` / `expires` boundary behaviour.        |
| `phase6_produce`   | `0x06`        | Phase 6 `produce` dispatch and attribute merge.                |
| `phase6_explain`   | `0x07`        | Phase 6 `explain` dispatch and explanation aggregation.        |
| `phase6_delegate`  | `0x08`        | Phase 6 `delegate` dispatch and delegation-result surfacing.   |
| `phase6_authorize` | `0x09`        | Phase 6 `authorize` dispatch and grant surfacing.              |
| `grants`           | `0x0a`        | FC-0009 grant shape and aggregation semantics.                 |
| `constraints`      | `0x0b`        | Grant-attached constraint typing.                              |
| `attributes`       | `0x0c`        | Manifest-declared attributes + Phase 6 produce merge.          |
| `parity`           | `0x0d`        | Cross-runtime parity checks (reference-runtime baseline).      |

The initial target is 55+ fixtures across all categories. The
`grants`, `constraints`, and `attributes` categories ship with FC-0023
v0.1 as a 12-fixture seed (5 grants, 4 constraints, 3 attributes); the
remaining categories land under sibling waves.

Each fixture is exactly two files:

- `<name>.fc` — canonical envelope bytes, git-tracked. Deterministic
  Ed25519 seeds and frozen timestamps guarantee byte-identical
  regeneration.
- `<name>.expected.toml` — expected runtime-observable outcome, in the
  [schema below](#expected-toml-schema).

### Determinism

Every fixture is **byte-deterministic**: a signer with the category's
seed, a manifest with the category's frozen timestamps, and a Phase 6
guest with byte-identical inputs produce byte-identical envelope
bytes. This makes the checked-in `.fc` files an exact regression
target — any drift in the encoder, the canonical CBOR writer, or the
signer surfaces as a git diff on regeneration.

Category-to-seed mapping:

- The 32-byte Ed25519 seed for category `C` is
  `[0xFC, C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, ...]` (32 bytes
  total, byte 0 is always `0xFC`, byte 1 is the category tag from the
  table above, remaining bytes are zero).
- Every fixture uses issuer principal `did:web:auth.example.com` and
  signer principal `did:web:signer.example.com`.
- Every fixture is issued at `1_700_000_000` and (unless the fixture
  is a timing test) expires at `1_800_000_000`.

## ConformanceRuntime trait

The suite is runtime-agnostic. A runtime opts into the suite by
implementing:

```rust
pub trait ConformanceRuntime {
    fn verify(
        &self,
        envelope: &[u8],
        now: i64,
        trust_store: &TrustStore,
    ) -> ConformanceOutcome;
}
```

`ConformanceOutcome` is the projection of the runtime's own outcome
type into the shape the suite compares against. Every category's
expected TOML file describes one `ConformanceOutcome` value.

The exact shape of `ConformanceOutcome` and `TrustStore` is owned by
the wave that lands the runner (see `runtime/crates/fc-conformance/`).
The reference wasmtime runtime provides `WasmtimeConformanceRuntime`
as one implementation; alternative runtimes (native, JS bridges, other
WebAssembly engines) implement the trait against their own executor.

## Expected TOML schema

Every `.expected.toml` file carries one of two top-level blocks
depending on whether verification succeeded:

```toml
# Case A: verification succeeded (executed to a decision)
[verification]
decision = "Allow"                # Allow | Deny | Abstain | Challenge
trusted_signature_count = 1       # int
verified_signature_count = 1      # int

# Case B: verification failed before execution
[error]
kind = "NoTrustedSignature"       # matches fc_verify::VerifierError variant name
reason = "signer principal not in trust store"
```

Optional Phase 6 outcome arrays (absent = empty vector):

```toml
[[verification.signatures]]
algorithm = "EdDSA"               # matches fc_signature::Algorithm Debug
principal_type = "did:web"
principal_value = "signer.example.com"
verified = true
trusted = true

[[grants]]
interface = "wasi:filesystem/types@0.2.3"
operations = ["read", "stat"]
resource = "descriptor"           # optional

[[grants.constraints]]
key = "root"
kind = "string-value"             # string-value | bytes-value | integer-value | boolean-value | list-string-value
value = "/allowed"                # kind-specific type

[[produced_attributes]]
key = "produce.probe"
kind = "boolean"                  # string | integer | boolean | bytes-hex | list-string
value = true

[[manifest_attributes]]
key = "fc.audience"
kind = "string"
value = "public"

[[explanations]]
summary = "advisory error from produce guest"
severity = "info"                 # info | warning | error

[[delegations]]
permitted_signers = ["did:web:allowed.example.com"]
```

Additional per-category blocks (e.g. cross-cookie references for
`delegation`, per-signature verify results for `multi_signer`) MAY
appear as the suite grows. The schema is deliberately extensible: a
runtime that ignores a block it does not implement stays behaviourally
compliant for the blocks it does implement.

## How to add a fixture

1. Extend the generator binary in
   `runtime/crates/fc-conformance/src/bin/`. Every category's generator
   is a small `Vec<Fixture>` returned from an `all_fixtures()` function
   that the `main()` walks.
2. Regenerate: `cargo run -p fc-conformance --bin
   gen_grants_constraints_attributes` (or the category-specific binary
   name for a future category).
3. Confirm the emitted `.fc` and `.expected.toml` files are
   byte-identical across two runs. Deterministic seeds guarantee this
   — a drift is a bug in the generator or the underlying encoder.
4. Check in both files. The reference integration test in
   `runtime/crates/fc-conformance/tests/reference.rs` picks the
   fixture up automatically on the next `cargo test` run.

## How to run against a third-party runtime

1. Implement `ConformanceRuntime` for the target runtime. The
   implementation drives an envelope end-to-end through that runtime's
   own verify + execute pipeline and projects the result into a
   `ConformanceOutcome`.
2. Call `fc_conformance::run_suite(&runtime, fixtures_root)`. The
   suite reads every `.expected.toml` file under `fixtures_root`,
   compares against the observed outcome, and returns a
   `ConformanceReport`.
3. Assert `report.all_passed()`. The suite is monolithic: every
   fixture in the tree MUST match for the report to pass. Per-fixture
   diagnostics on failure name the specific field that mismatched.

Runtimes that consume a **different wire encoding** — say a JSON
envelope shape or a protobuf carrier — MAY re-encode the checked-in
`.fc` bytes into their own wire form before driving the runtime, so
long as the WIT-visible semantics survive. FC-0023 does not pin the
wire form; it pins the runtime-observable behaviour.

## Interop guarantees

The suite pins **behaviour through the WIT interface**. Two runtimes
that produce the same `ConformanceOutcome` for every fixture in the
suite MAY differ arbitrarily in:

- Wire encoding (FC-0002 canonical CBOR is one choice; JSON, protobuf,
  or msgpack carriers are all admissible).
- Concurrency model (sequential dispatch, thread-pool dispatch, async
  dispatch are all admissible so long as the observable
  ordering — Phase 6 role dispatch order, produced-attribute
  first-writer-wins — matches).
- Cryptographic backend (`ring`, `RustCrypto`, `AWS-LC`, hardware KMS
  are all admissible so long as verification pass/fail semantics
  match).
- Language of implementation (this workspace's reference runtime is
  Rust + wasmtime; a Kotlin + Chicory implementation, a Node.js +
  wasm-tools implementation, a Go + wazero implementation are all
  admissible).

Two runtimes that pass FC-0023 CAN cooperate: a producer that mints
cookies with one runtime and a verifier that admits them with a
different runtime observe the same runtime-visible behaviour on both
sides.

## Non-goals

- **Not a spec of wire format.** FC-0002 pins the canonical CBOR
  encoding; FC-0014 pins the WIT → CBOR mapping. FC-0023 sits above
  both — it pins what a compliant runtime does with a well-formed
  envelope, not how the envelope is encoded on the network.
- **Not a security audit.** Compliance means the runtime processes
  fixtures correctly, not that its cryptographic primitives are
  correctly implemented (that lives with FC-0006) or that its host
  linker is hardened against adversarial WebAssembly (that lives with
  FC-0010 and the wasmtime configuration surface).
- **Not a performance benchmark.** The suite exercises correctness. A
  runtime that passes FC-0023 in 200 ms per fixture and one that
  passes it in 2 s per fixture are equally compliant.
- **Not a replacement for per-RFC test vectors.** FC-0002 (canonical
  CBOR test vectors), FC-0006 (COSE signature test vectors), and
  FC-0014 (WIT → CBOR mapping test vectors) each carry their own
  corpora that exercise byte-level determinism. FC-0023 exercises the
  behavioural layer above those.

## Open questions

- **Fixture curation policy.** Who adds new fixtures? Does every RFC
  landing add a matching suite of fixtures, or do fixtures grow out of
  a separate cadence? The initial 12-fixture seed under `grants`,
  `constraints`, and `attributes` lands under FC-0023 v0.1; expansion
  policy is a v0.2 concern.
- **Fixture-suite versioning.** As the WIT interface evolves under
  FC-0004's semver, does the fixture tree branch by FC major version?
  A single flat tree keeps discovery simple but risks conflating
  incompatible behaviour across versions.
- **Coverage metrics.** Is there a machine-checkable way to certify
  that a given fixture set exercises every observable behaviour the
  runtime surfaces? A per-fixture "which axis does this pin" tag would
  make gaps visible; the tag surface is TBD.
- **`ConformanceOutcome` shape stabilisation.** The v0.1 shape mirrors
  `fc_runtime::RuntimeResult` closely. Alternative-encoding runtimes
  may need extension points (e.g. a per-runtime opaque diagnostics
  slot) the current shape does not carry.

## References

- FC-0002 — Artifact Format (`.fc` canonical CBOR envelope).
- FC-0004 — Standard WIT Interfaces (`fortunecookie:core/*`).
- FC-0005 — Execution Model (Phases 1..7).
- FC-0009 — Capability Grant Model (grant shape, constraint typing).
- FC-0010 — Runtime Capability Broker (broker semantics under test).
- FC-0014 — WIT → Canonical CBOR Mapping.
- FC-0018 — Phase 6 Role Exports (dispatch order under test).
- `runtime/crates/fc-conformance/` — the reference runner and the
  fixture generator binaries.
- `spec/conformance/fixtures/` — the checked-in fixture tree.
