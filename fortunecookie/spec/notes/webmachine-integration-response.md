# Coordination response: WebMachine integration

**Companion to:** `spec/notes/webmachine-integration.md` (WebMachine, 2026-07-17).

**Status:** Fortunecookie-side response. Not an RFC. Documents what fortunecookie already
ships that addresses WebMachine's needs, what gaps remain, and the coordination shape
going forward.

**Date:** 2026-07-17

## 1. What fortunecookie already ships that addresses WebMachine §2

WebMachine's note enumerates seven blocking-ish needs. Six of them are already in the
tree — most landed in the last few weeks of iterative fanouts and were not visible to
WebMachine when their note was drafted.

| WebMachine §2 need                                     | Fortunecookie today                                                                                                                                                        |
| ------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **2.1 `fc-runtime` (Phase 6 wasmtime executor)**       | `runtime/crates/fc-runtime-wasmtime` ships, targets the real FC-0004 `verify(borrow<ctx>) -> decision` ABI, wired to wasmtime `=46.0.1`. See §2 for API deltas.             |
| **2.2 Cryptographic `SignatureTable::verify`**         | `fc-signature` ships Ed25519 (via `ed25519-dalek 2.x`), ES256 (`p256`), ES384 (`p384`), PS256 (`rsa 0.9`). `NotYetImplemented` is gone.                                     |
| **2.3 A real `Signer` trait implementation example**   | `runtime/crates/fc-signer-software` ships `Ed25519Signer`, `Es256Signer`, `Es384Signer`, `RsaPssSigner`. All impl `fc_issuer::Signer`. Deterministic-from-seed constructors. |
| **2.4 At least one broker Rust impl**                  | `fc-broker-fs` (native `std::fs`) + `fc-broker-fs-wasmtime` (host binding for a `restricted-directory` component-model resource) both ship.                                 |
| **2.5 `attenuation-broker` WIT**                       | **Not yet.** WebMachine's Appendix A is the design basis; a first-draft lands alongside this note at `wit/broker/attenuation-broker.wit` (Draft, pending co-design).        |
| **2.6 Revocation transport**                           | `fc-revocation` parses `.fcrev` and maintains a cache. The polling client is unshipped — WebMachine's §3.4 contribution is welcome.                                          |
| **2.7 Registry population conventions**                | `fc-registry` (cas://, memory, file-cache layers) ships. No convention yet on where policy components live — see §5 below.                                                 |

Concrete pointers for WebMachine implementors:

- End-to-end examples covering issue → sign → verify → execute → audit are in
  `examples/hello-cookie`, `examples/delegated-cookie`, `examples/audit-cookie`,
  `examples/wasm-cookie`, and `examples/broker-cookie`.
- Trust configuration example: `examples/delegated-cookie/src/main.rs` builds a
  `Verifier` with two `trusted_signer_key(Principal, PublicKey)` entries (parent +
  delegate) and demonstrates chain verification.
- Real crypto sign-then-verify roundtrip: any of the `wasm-cookie` /
  `broker-cookie` / `delegated-cookie` demos uses `fc_signer_software::Ed25519Signer`
  and `fc_verify::VerifierBuilder::trusted_signer_key`.
- `fc-cli --trust-config <toml> --parent-envelope <path>` provides the whole
  verifier stack at the command line, including delegation-chain resolution.

## 2. Deltas between WebMachine's proposed `fc-runtime` API and `fc-runtime-wasmtime`

WebMachine's §3.1 sketch is async, returns `ExecutionOutcome`, and takes an
`Arc<dyn BrokerRegistry>`. `fc-runtime-wasmtime` today is sync, returns
`fc_runtime::RuntimeResult`, and takes brokers via per-`Store<T>` linker
composition (not a registry trait).

Neither shape is wrong; they solve slightly different problems.

- **Sync executor.** `WasmtimeExecutor::execute(&Verification) -> RuntimeResult`.
  Suitable for a single-threaded verifier or a caller that owns its own tokio
  runtime.
- **Async layer (deferred).** A follow-on `WasmtimeExecutor::execute_async` (or
  a sibling crate) is the natural home for tokio integration. WebMachine's
  `execd`, running many concurrent cells, is the driving use case; we can
  co-design the shape.
- **`BrokerRegistry` vs. per-`Store<T>` linker.** The two are compatible.
  `fc-broker-fs-wasmtime::FilesystemBrokerHost::attach_to_linker<T>` composes
  cleanly into a caller-owned host state. A `BrokerRegistry` trait that dispatches
  on interface-id and returns a `Fn(&mut Linker<T>) -> Result<(), _>` is a
  natural higher layer — WebMachine can build it downstream, or we can host it
  upstream once its shape stabilises.

**Concrete offer:** WebMachine's proposed `Runtime::execute` API can land as
`fc-runtime-wasmtime::AsyncRuntime::execute` or a sibling `fc-runtime-async`
crate; either is fine with us. We recommend WebMachine open a design PR under
`spec/notes/fc-runtime-async-api.md` (title suggestion — pick whatever is
convenient) with the exact API before writing significant code, per WebMachine's
§3.1 coordination request.

## 3. Design proposals we accept from §4

### 3.1 Trusted-signer set is a set, never a singleton

Already supported: `VerifierBuilder::trusted_signer_key(Principal, PublicKey)`
accumulates across multiple calls. `Verification::verified_signatures` is a `Vec`
of signature indices — no cardinality assumption.

**Action item on our side:** FC-0006 amendment adding a multi-signer worked
example. Currently the RFC discusses multi-signer in prose but doesn't show a
concrete `VerifierBuilder` construction with three trust entries.

### 3.2 `delegate.delegate` returns list<principal>

This is an FC-0007 amendment. WebMachine's proposal in §4.2:

```wit
record delegation-result {
    permitted-signers: list<principal>,
    permitted-constraint-additions: list<constraint>,
    permitted-depth: u32,
    permitted-scope-hints: list<scope-hint>,
    // ... existing fields ...
}
```

**Accepted in principle.** Making the field a list from day one is much cheaper
than a schema break later. Coordination:

- We will draft the amendment as `spec/FC-0007-delegation-semantics.md` v0.2 in
  a follow-on. WebMachine can pre-comment via a PR against
  `spec/notes/fc-0007-multi-signer-delegation.md` if that's easier for WebMachine
  to iterate on.
- The corresponding WIT change lives in `wit/core/delegate.wit`; the current
  singleton-field shape needs to expand.

### 3.3 Revocation transport handles all three entry kinds from day one

WebMachine is right that extending a wire schema later is expensive. Current
state:

- `wit/revocation/types.wit` already declares the three-variant `revocation-entry`
  (cookie, signer, signer-key). No schema break needed.
- `fc-revocation`'s parser accepts all three from the FC-0014 variant
  serialisation.
- The transport-layer client (not yet shipped) MUST decode all three from day
  one. WebMachine's §3.4 client contribution should preserve this invariant.

**Nothing to do on the schema side.** The action item is on the client: whoever
lands the polling loop first (WebMachine per §3.4) commits to accepting all
three variants, even if publishers initially only emit `cookie`.

## 4. Contributions we welcome from WebMachine

Concrete PR/issue slots:

| Contribution                          | Landing zone                                                              | Priority                                     |
| ------------------------------------- | ------------------------------------------------------------------------- | -------------------------------------------- |
| `attenuation-broker` WIT co-design    | `wit/broker/attenuation-broker.wit` (Draft ships alongside this note)     | High — WebMachine is blocked without it      |
| Async `fc-runtime` layer              | `runtime/crates/fc-runtime-wasmtime-async/` or extension to existing crate | Medium — WebMachine can wrap sync for now    |
| Reference `http-broker` Rust impl     | `runtime/crates/fc-broker-http/` (new crate, sibling of `fc-broker-fs`)   | Medium — will land on our roadmap eventually |
| `fc-revocation` polling client         | Extension to `fc-revocation`, or new `fc-revocation-client` crate         | Medium — no consumer blocks on it upstream   |
| Ed25519 in `fc-signature::verify`     | **Already done.** No action needed.                                       | —                                            |
| Ed25519 in `fc-signer-software`       | **Already done.** No action needed.                                       | —                                            |
| Docs on FC-0006 multi-signer trust    | `spec/FC-0006-signature-and-evidence-model.md` § Multi-signer example     | Low — nice-to-have, not blocking             |

Coordination shape (WebMachine §6 choice deferred to us): **GitHub PRs against
`main` for code, design notes under `spec/notes/` for design proposals.** We
have no strong preference between "landing note first, code after" vs. combined
PRs; WebMachine picks whatever fits their process.

## 5. Registry-population convention (§2.7)

WebMachine asks for a fortunecookie convention on where policy components
should live. We agree this is worth defining and propose:

- A top-level `components/` directory in the fortunecookie repository, holding
  small, auditable, source-included policy components (e.g. `time-window`,
  `always-allow`, `always-deny`, `require-attribute`).
- Each component ships its WAT/Rust source, a `manifest.toml` describing the
  content-hash and expected imports, and a compiled `.wasm` in a `dist/`
  subdirectory (or built via `cargo-component` at CI time — TBD).
- Content-addressed references (`cas://fc/components/time-window@sha256:...`)
  in downstream consumer manifests.
- WebMachine's `webmachine-policy-components/` directory (per §2.7) can live
  downstream indefinitely and reference upstream primitives.

**This is not committed yet** — it's a suggested convention for co-design. The
first concrete step would be adding a single component under `components/` and
seeing how the workflow feels.

## 6. Non-goals we honour (§5)

WebMachine's non-goals give us useful negative signal:

- **No federation pressure.** We will keep any federation-related work
  clearly labelled as such and not conflate it with WebMachine-facing changes.
- **No hardware attestation pressure.** `evidence/attestation` remains
  fortunecookie-driven; WebMachine will consume whatever ships.
- **No offline verification pressure.** `fc-revocation`'s freshness modes and
  `fc-registry`'s offline-cache path already exist; they're not blocked on
  WebMachine.
- **No multi-controld HA pressure.** Trust-store composition (multiple trusted
  signers in one config file) is already supported; we won't add HA-specific
  affordances speculatively.

## 7. What lands with this note

1. `spec/notes/webmachine-integration-response.md` (this file).
2. `wit/broker/attenuation-broker.wit` — first-draft implementation of
   WebMachine's Appendix A. **Draft, pending co-design.** WebMachine's iteration
   is welcome via PR or a companion note.

Nothing else in this response commits code. FC-0006 and FC-0007 amendments are
scheduled but deferred until the next drafting cycle so WebMachine can review
the changes before they land.

## 8. References

- `spec/notes/webmachine-integration.md` — WebMachine's inbound note.
- `spec/FC-0004-standard-wit-interfaces.md` — WIT for the verifier world.
- `spec/FC-0006-signature-and-evidence-model.md` — signature model; multi-signer
  example is the pending FC-0006 v0.2 change.
- `spec/FC-0007-delegation-semantics.md` — delegation model; list<principal>
  is the pending FC-0007 v0.2 change.
- `spec/FC-0010-runtime-capability-broker.md` — broker semantics; the
  attenuation-broker fits here.
- `spec/FC-0013-revocation-transport.md` — revocation transport.
- `runtime/crates/fc-runtime-wasmtime` — current wasmtime executor.
- `runtime/crates/fc-signer-software` — real Signer implementations.
- `runtime/crates/fc-broker-fs` + `runtime/crates/fc-broker-fs-wasmtime` —
  first reference broker.
