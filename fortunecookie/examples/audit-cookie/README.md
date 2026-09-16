# audit-cookie

A companion to [`examples/hello-cookie`](../hello-cookie/) and
[`examples/delegated-cookie`](../delegated-cookie/) that closes the
FC-0010 § Audit loop: an `fc-runtime` execution produces a
`Materialised` event, that event travels through
`fc-audit-secure-log` into a `secure-log` hash-chain, and the demo
then reads the entry back, verifies the chain, and seals the run into
a Merkle-rooted segment.

```
ManifestBuilder ──► Ed25519Signer ──► fc_issuer::issue ──► .fc bytes
                                                                │
                                                                ▼
                            fc_verify::Verifier (trusted_signer_key)
                                                                │
                                                                ▼
            fc_runtime::Executor.with_audit_sink(SecureLogSink)
                                                                │
                                                                ▼
           secure_log::NativeSecureLog ──► SqliteSecureLogStore (:memory:)
                                                                │
                                                                ▼
        guard.head() → guard.read(seq) → guard.verify_chain(..) →
        guard.close_segment() → segment.merkle_root
```

The normative references for the pieces this example wires together
are:

- [FC-0006 — Signature & Evidence
  Model](../../spec/FC-0006-signature-and-evidence-model.md) —
  the real Ed25519 signature path.
- [FC-0010 — Runtime Capability
  Broker](../../spec/FC-0010-runtime-capability-broker.md) —
  the `Materialised` audit event fired for every granted
  `RequestedGrant`.
- The sibling
  [`secure-log`](../../../secure-log) crate — the tamper-evident
  hash-chain and Merkle-segment machinery this demo drives.

## Prerequisites

This example depends on the sibling `secure-log` repository. It must
be present at `../../../secure-log/` (i.e. the same layout that
`runtime/crates/fc-audit-secure-log` assumes). If `secure-log` is not
there this crate will not compile — the same posture as
`fc-audit-secure-log` itself.

## Run it

```sh
cd examples/audit-cookie
cargo run
```

The demo lives outside the `runtime/` workspace on purpose (so the
`crates/*` glob does not pick it up) and depends on the reference
crates by `path`. No network access; the SQLite store is opened
`":memory:"` so nothing hits disk.

## What each step does

Every step prints a heading. Numbers below match the console output.

1. **Build manifest with an Authorize component.**
   `fc_testing::ManifestBuilder` assembles a valid FC-0003 manifest
   with a `did:web` issuer, `issued = 0`, an `expires` in the year
   2100, and one embedded component with role `Authorize` named
   `grant-fs-read`. The bytes backing the component are a short
   placeholder — enough to give the component a stable
   content-addressed id, not a real WebAssembly binary.

2. **Sign with real Ed25519 crypto.**
   `fc_signer_software::Ed25519Signer::from_seed` builds a
   deterministic Ed25519 signer from the fixed seed `[0xCC; 32]`.
   `fc_issuer::issue` canonically encodes the manifest, packs the
   embedded component into the envelope's component bag, and emits
   the `.fc` bytes.

3. **Verify with real crypto.** `fc_verify::Verifier::builder`
   registers the signer's principal *with its public key*
   (`.trusted_signer_key(...)`) so the run enters cryptographic
   mode — `fc_verify` reconstructs the RFC 9052 §4.4
   `Sig_structure`, hands it to `fc-signature`, and rejects any
   entry whose 64-byte Ed25519 signature does not verify against
   the configured key. The demo asserts
   `verification.verified_signatures.len() == 1`.

4. **Wire up a secure-log-backed audit sink.**
   `secure_log_sqlite::SqliteSecureLogStore::open_in_memory` opens
   an in-memory SQLite store, `secure_log::NativeSecureLog::new`
   layers the CBOR canonical encoder on top, and
   `fc_audit_secure_log::SecureLogSink::new` turns the whole thing
   into an `fc_audit::AuditSink`. We keep a clone of the shared
   `Arc<Mutex<Box<dyn SecureLog>>>` handle (via `sink.log()`)
   *before* we wrap the sink in `Arc<dyn AuditSink>` so the demo
   can still read entries back after the runtime finishes.

5. **Execute the graph via `fc-runtime`.** A `ComponentRegistry`
   binds the authorizer's SHA-256 id to a Rust closure returning
   `AuthorizeOutput::Ok` with a single grant covering
   `wasi:filesystem/types@0.2.6`, resource `"descriptor"`,
   operations `["read", "stat"]`, and one `Constraint::StringValue`
   pinning the accessible root to
   `/srv/customers/acme/reports`. `Executor::execute` walks Kahn
   batches (FC-0005 Phase 6), aggregates decisions (Phase 7),
   returns `Decision::Allow` with the grant, and — because we
   called `.with_audit_sink(...)` — emits one
   `EventKind::Materialised` event into the secure log.

6. **Inspect the audit trail.** We reacquire the shared log handle,
   ask `guard.head(STREAM_ID)` for the highest sequence number, and
   walk `1..=head`, calling `guard.read(seqno)` per entry.  Each
   line prints the entry's `event_type`, `severity`, `producer`,
   and payload byte length. The demo asserts exactly one entry
   whose `event_type` is `"materialised"`.

7. **Verify the hash chain.**
   `guard.verify_chain(STREAM_ID, 1, head)` walks every entry in the
   stream and confirms each one's `prev_entry_hash` matches
   `SHA-256(canonical(previous entry))`. `Ok(())` means no tamper
   has been introduced.

8. **Close a segment and print the Merkle root.**
   `guard.close_segment(STREAM_ID)` returns a `SegmentInfo` whose
   `merkle_root` is the tamper-evident anchor for the current run
   of entries. The demo prints the segment id, the `seq_start..seq_end`
   window, and the hex-encoded root.

## Expected output

The shape of the transcript is fixed, but the *bytes* of
`payload_bytes` and any timestamp-adjacent field are not — see the
caveats below. A representative run looks like:

```text
audit-cookie — an FC-0010 audit-trail demo
===========================================

## 1. Build manifest with an Authorize component
  issuer         = DidWeb("auth.example.com")
  components     = 1
  cookie_id      = <32-byte hex, deterministic given the manifest bytes>

## 2. Sign envelope with real Ed25519 crypto
  signer         = DidWeb("signer.example.com")
  envelope bytes = <deterministic given the manifest + seed>

## 3. Verify with real Ed25519 crypto
  verified signatures = 1

## 4. Wire up secure-log-backed audit sink
  audit sink wired: secure-log/sqlite (:memory:)

## 5. Execute the graph via fc-runtime
  decision       = Allow
  grants         = 1
  attributes     = 2
  explanation    = (none)

## 6. Inspect the audit trail
  head seqno     = 1
  seq  1: event_type=    materialised severity=   info producer=runtime@example.com payload_bytes=<varies>

## 7. Verify the hash chain
  chain verified: entries 1..1

## 8. Close a segment and print the Merkle root
  segment_id     = 1
  seq_start..end = 1..1
  merkle_root    = <32-byte hex, varies run-to-run>

All steps completed — audit-cookie demo done.
```

## Caveats

- **The transcript is NOT byte-deterministic.** `secure-log` stamps
  every entry with a wall-clock `timestamp_rfc3339` field that ends
  up inside the canonical CBOR payload. That means the `payload_bytes`
  counter, the `entry_hash`, and hence the `merkle_root` all shift
  run-to-run even with fixed Ed25519 seeds. Everything the demo
  *asserts* on (Materialised-event count, head seqno, chain
  verification, segment bounds) is stable. If you want a
  byte-deterministic secure-log run, override
  `NativeSecureLog::with_session_id` / `with_boot_id` and inject
  a fixed clock — none of that is wired here.

- **The audit log is in-memory.** `SqliteSecureLogStore::open_in_memory`
  disposes of every entry when the process exits. A production
  deployment would call `SqliteSecureLogStore::open(path)` with a
  persistent SQLite file (or plug in a different `SecureLogStore`
  backend such as `secure-log-store-file`).

- **Checkpoint signing is NOT wired.** This demo closes a segment and
  prints its Merkle root but does not invoke
  `NativeSecureLog::sign_segment` (Phase 3 checkpoint signing) or
  ship the checkpoint to an external witness (Phase 4). Both are
  follow-ups. The FC-0010 audit-event surface, the hash-chain
  verification, and the Merkle-segment sealing that this example
  drives are the *tamper-evident* half of the story; the
  *non-repudiation* half comes from the signed checkpoint chain
  that a later demo will layer on top.

- **The authorizer bytes are a placeholder.** In a real deployment
  the embedded `authorize` component would be a compiled
  WebAssembly Component that implements
  `fortunecookie:authorization/authorizer`. Here `AUTHORIZER_BYTES`
  is a short byte-string just so the manifest has a stable
  content-addressed id — the Rust closure registered under that id
  via `ComponentBehaviour::Authorize` is what actually decides.

- **The example is outside the runtime workspace on purpose.** It
  has its own `Cargo.toml` and pulls the `fc-*` and `secure-log-*`
  crates in by `path`. Do not add it to `runtime/Cargo.toml`'s
  `members`; the `crates/*` glob is reserved for reference-runtime
  crates.
