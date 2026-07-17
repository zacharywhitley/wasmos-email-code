# delegated-cookie

A companion to [`examples/hello-cookie`](../hello-cookie/) that
demonstrates the **delegation** half of the FortuneCookie pipeline: a
*parent* cookie is issued, then a *delegate* cookie is issued whose
manifest carries a `delegation` record naming the parent by cookie id.

```
parent-manifest ─► sign (parent Ed25519 key)  ─► parent .fc bytes
                                                        │
                                                        ▼
                              fc_issuer::delegation_record_from_parent
                                                        │
                                                        ▼
delegate-manifest.delegation = { parent = SHA-256(parent-manifest), depth = 1 }
                                                        │
                                                        ▼
                                fc_issuer::issue_delegate (delegate Ed25519 key)
                                                        │
                                                        ▼
                                                delegate .fc bytes
```

The normative reference for the semantics this example illustrates is
[FC-0007 — Delegation
Semantics](../../spec/FC-0007-delegation-semantics.md). In particular,
FC-0007 §Delegation encoding fixes the three fields carried inside a
delegate manifest:

- `parent` — the SHA-256 cookie id of the immediate parent,
- `via` — the ancestry chain (empty here; the runtime reconstructs it
  by walking parents when absent), and
- `depth` — the total length of the ancestry chain including this
  cookie, so a delegate of a root parent has `depth = 1`.

## Run it

```sh
cd examples/delegated-cookie
cargo run
```

Like `hello-cookie`, this example lives outside the `runtime/` workspace
on purpose and depends on the reference crates by `path`. No network
access, no test vectors — everything is built in memory from
deterministic fixtures.

## What each step does

Every step prints a heading. Numbers below match the console output.

1. **Build parent manifest.** `fc_testing::ManifestBuilder` assembles
   the root parent: `did:web:parent.example.com` as issuer, one embedded
   `verify` component (`wide-verify` — the "unattenuated" policy), and
   a far-future `expires`. The parent has no `delegation` record.

2. **Sign parent envelope.** `fc_signer_software::Ed25519Signer::from_seed`
   builds a deterministic Ed25519 signer from the fixed seed
   `[0xAA; 32]`. `fc_issuer::issue` assembles the `COSE_Sign_Tagged`
   payload, packs the embedded component into the envelope's component
   bag, and emits the `.fc` bytes.

3. **Build delegate manifest.**
   `fc_issuer::delegation_record_from_parent` parses the parent
   envelope, hashes its embedded manifest, and returns a
   `DelegationRecord { parent, via: [], depth: Some(1) }` naming the
   parent by cookie id. The delegate is built with a different issuer
   (`delegate.example.com`) and a different embedded component
   (`narrow-verify` — the "attenuating" policy). We pin the
   `delegation` field on the manifest after `ManifestBuilder::build()`.

4. **Sign delegate envelope with `issue_delegate`.** A *second*
   `Ed25519Signer` (fixed seed `[0xBB; 32]`,
   `signer.delegate.example.com`) signs the delegate.
   `fc_issuer::issue_delegate` enforces three FC-0007 invariants
   before it delegates to `fc_issuer::issue` for the actual signing:
   - the delegate manifest carries a `Some(DelegationRecord)`,
   - `delegation.parent` equals the parent envelope's cookie id, and
   - `delegation.depth`, when set, is `>= 1`.

5. **Parse delegate envelope round-trip.** `fc_artifact::Envelope::parse`
   frames the delegate `.fc` bytes; `fc_signature::SignatureTable::parse`
   pulls out the signer principal from the `fc.signer` protected header;
   `fc_manifest::Manifest::parse_canonical` recovers the signed manifest
   from the COSE payload. The example asserts that the delegate signer's
   principal and the delegate's `delegation.parent` both round-tripped
   through the wire format unchanged.

6. **Rejected: wrong parent id.** The example mutates the delegate
   manifest so its `delegation.parent` is all zeros — a cookie id no
   real manifest could hash to — and calls `issue_delegate` again.
   `fc_issuer` returns `IssuerError::DelegationParentMismatch` and the
   demo prints "rejected as expected".

## Expected output

```text
delegated-cookie — an FC-0007 parent + delegate demo
=====================================================

## 1. Build parent manifest
  issuer         = DidWeb("parent.example.com")
  components     = 1
  cookie_id      = 1f466657182ee935b687cc6851fc5a4ecaf52454cdea85d802264e4b40d70206

## 2. Sign parent envelope
  parent signer  = DidWeb("signer.parent.example.com")
  envelope bytes = 407

## 3. Build delegate manifest
  issuer                = DidWeb("delegate.example.com")
  cookie_id             = 2106f7ecec310c57b5e63c326519fcc98629edc18aa95bccd782d5f3a2fd07ed
  delegation.parent     = 1f466657182ee935b687cc6851fc5a4ecaf52454cdea85d802264e4b40d70206
  delegation.depth      = Some(1)

## 4. Sign delegate envelope with issue_delegate
  delegate signer = DidWeb("signer.delegate.example.com")
  envelope bytes  = 480

## 5. Parse delegate envelope round-trip
  fc.signer               = DidWeb("signer.delegate.example.com")
  delegation.parent (hex) = 1f466657182ee935b687cc6851fc5a4ecaf52454cdea85d802264e4b40d70206
  delegation.depth        = Some(1)

## 6. issue_delegate with wrong parent id (must fail)
  rejected as expected: DelegationParentMismatch

All steps completed — delegated-cookie demo done.
```

Every hex-encoded id and every `envelope bytes` value is
byte-deterministic given the fixed Ed25519 seeds and the fixed
placeholder component bytes checked into `src/main.rs`; the transcript
above will reproduce on any host with the same `fc-*` crate versions.

## Caveats

- **This example issues, but does not verify, the delegation chain.**
  `fc_issuer::issue_delegate` produces a well-formed signed delegate
  envelope and enforces the *structural* FC-0007 invariants
  (delegation record present, `parent` matches, `depth >= 1`). It does
  NOT verify the parent's signatures, and it does NOT enforce
  attenuation — the FC-0007 requirement that a delegate's grants be a
  strict subset of the parent's. Both are `fc-verify`'s territory.
  Today `fc-verify` treats the `delegation` field as opaque metadata
  (see `runtime/crates/fc-verify/src/lib.rs`); a future revision will
  walk the ancestry, re-verify every parent signature, and enforce
  attenuation.

- **The `narrow-verify` bytes are a placeholder.** In a real
  deployment the delegate's `verify` component would express strictly
  fewer grants than the parent's `wide-verify` component. Here both
  are short placeholder byte strings — enough to give the delegate
  a distinct cookie id, not enough to constitute an actual policy.

- **The example is outside the runtime workspace on purpose.** It has
  its own `Cargo.toml` and pulls the `fc-*` crates in by `path`. Do
  not add it to `runtime/Cargo.toml`'s `members`; the `crates/*` glob
  is reserved for reference-runtime crates.
