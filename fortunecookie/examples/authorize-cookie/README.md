# authorize-cookie

End-to-end demo of the FC-0009 wave-11 authorize dispatch flow. A Verify
guest and an Authorize guest travel through a single signed `.fc`
envelope; the runtime executes both, and the requested grant the
authorize guest emitted materialises into a real
`fc_broker_fs::RestrictedDirectory` that reads a fixture file off disk.
Then the same envelope shape is rerun with an `authorize_deny` guest to
show the advisory-failure branch.

The demo threads the wave-11 widening end-to-end:

- The authorize export takes `borrow<ctx>` — same shape every other
  role export uses. The `Phase6GuestBuilder::authorize_ok` /
  `authorize_deny` helpers emit core WAT that drops the borrowed handle
  via `[resource-drop]ctx` before returning.
- The `requested-grant` record leads with `component-id`, naming which
  component instance in the executing manifest the grant applies to.
  The runtime's `component_id_from_wit(_, "authorize.component-id")`
  guard enforces the FC-0002 32-byte length invariant on lift.

## Layout

The example is a single `src/main.rs` walking through seven steps.
Every step prints its inputs and outputs, so the transcript stays
self-describing when run:

1. **Prepare a tempdir.** Create `<tempdir>/allowed/hello.txt` with a
   fixed ASCII sentinel. This is what step 6's `RestrictedDirectory`
   reads through.
2. **Build both guest components** via `Phase6GuestBuilder`. One
   Verify guest (`verify_only_allow`), one Authorize guest
   (`authorize_ok(&[grant_spec])`). The grant spec names the Verify
   component as the target (`component_id` = SHA-256 of the Verify
   component bytes), tags the WIT interface as FC-0011's canonical
   `wasi:filesystem/types@0.2.3`, and lists the tempdir subpath as its
   `root` constraint.
3. **Build the manifest** via `ManifestBuilder`, embedding both
   components and declaring a verify order that includes both.
4. **Sign, verify, and execute** through the FC-0005 Phase 1..7
   pipeline. Real Ed25519 crypto — the signer's public key is threaded
   into the verifier's trust list via `trusted_signer_key`, so the
   verify path exercises actual signature verification (not the
   `fc_testing::StubSigner` determinism shortcut).
5. **Inspect `RuntimeResult.grants`.** The wave-11 `component-id`
   field round-trips verbatim through the WIT boundary, so the grant
   the runtime observed names exactly the Verify component the
   authorize guest asked to authorise. Interface, operations,
   resource, constraints, and `expires_at` all lift 1:1.
6. **Attach provenance and materialise a `RestrictedDirectory`.** The
   `RuntimeResult.grants` surface hands out `RequestedGrant` records
   (no provenance yet — that is the runtime's job on the
   admit-and-materialise path). This step builds the paired
   `EffectiveGrant` by attaching a plausible `GrantProvenance`
   (cookie id from verification, one `SignerRef` for the envelope's
   signer, no delegation chain) and materialises the FC-0010 fs broker
   over the tempdir. Reading `hello.txt` succeeds, closing the loop
   from "guest-emitted grant" to "concrete capability".
7. **Rebuild with `authorize_deny`** and re-run. The `Decision` stays
   `Allow` (FC-0009 § Authorize dispatch treats `deny` as advisory —
   the verify guest still succeeded), `RuntimeResult.grants` is empty,
   and the deny explanation lands on `RuntimeResult.explanations`.

## What it proves

- `fc_testing::Phase6GuestBuilder::authorize_ok` and `authorize_deny`
  emit components that round-trip cleanly through
  `WasmtimeExecutor::execute` — not just the low-level
  `execute_authorize` envelope-level API, but the full pipeline that
  wires the authorize output into `RuntimeResult`.
- The wave-11 `component-id` field is not vestigial: the emitted grant
  in `RuntimeResult.grants` carries the exact 32 bytes the guest
  encoded, and a downstream broker admits + materialises against that
  identity.
- The advisory-failure contract holds: an `authorize_deny` guest does
  not disturb the verify decision, does not contribute grants, and
  routes its explanation to the `RuntimeResult.explanations` sink
  alongside `produce` / `explain` / `delegate` errors.

## Why not just re-use `wasm-fs-cookie`?

`wasm-fs-cookie` fuses `verify` + `broker-fs/fs` in a single hand-authored
guest — the guest imports the fs broker directly and drives the
capability from inside the sandbox. That is the "grant is already
available" flow.

`authorize-cookie` demonstrates the complementary side: a guest that
does not consume any capability itself but *requests* one through the
FC-0009 authorize output. The grant travels through
`RuntimeResult.grants`, gets provenance attached host-side (this demo
does that by hand — a real runtime does it on the admit path), and only
then materialises as a `RestrictedDirectory`. That is the shape the
FC-0010 broker's admit + materialise pipeline was designed around.

## Normative references

- **FC-0009** — Capability Grant Model. § Authorize dispatch names the
  advisory-failure contract this demo checks in step 7.
- **FC-0010** — Runtime Capability Broker. The `RestrictedDirectory`
  materialised in step 6 is the FC-0010 fs broker's concrete surface.
- **FC-0011** § `wasi:filesystem/types@0.2.3` — the constraint keys
  (`root`, `follow-symlinks`) the guest bakes into its emitted
  `RequestedGrant`.

## Determinism

The Ed25519 seed, manifest timestamps, and fixture bytes are all fixed.
Given a fixed `wit-component` + `wat` version pair, the component bytes
and envelope bytes are byte-stable across runs; only the tempdir path
(which surfaces in one string constraint and one `RestrictedDirectory`
root print) varies between runs.
