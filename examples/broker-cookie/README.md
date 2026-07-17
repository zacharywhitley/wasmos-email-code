# broker-cookie

A companion to [`examples/hello-cookie`](../hello-cookie/),
[`examples/delegated-cookie`](../delegated-cookie/) and
[`examples/audit-cookie`](../audit-cookie/) that exercises
`fc-broker-fs`'s core surface: taking an
[`fc_broker::EffectiveGrant`] and materialising it into a
[`fc_broker_fs::RestrictedDirectory`] that wraps a real, attenuated
`std::fs` view of a directory. The demo walks through both authorised
and rejected file operations so the FC-0011 enforcement rules are
visible line-by-line.

```
ManifestBuilder ──► Ed25519Signer ──► fc_issuer::issue ──► .fc bytes
                                                                │
                                                                ▼
                            fc_verify::Verifier (trusted_signer_key)
                                                                │
                                                                ▼
                   EffectiveGrant { wasi:filesystem/types@0.2.3 }
                                                                │
                                                                ▼
                   RestrictedDirectory::materialise(&grant, NOW)
                                                                │
                                                                ▼
             rd.read_file("data.txt")          → Ok
             rd.read_file("../secret.txt")     → PathEscape
             rd.write_file("new.txt", ..)      → NotAuthorised(Write)
             RestrictedDirectory::materialise(bad_iface_grant, NOW)
                                                → WrongInterface
```

The normative references for what this example exercises are:

- [FC-0009 — Capability Grant Model](../../spec/FC-0009-capability-grant-model.md)
  — the `EffectiveGrant` record and its FC-0014 wire form.
- [FC-0010 — Runtime Capability Broker](../../spec/FC-0010-runtime-capability-broker.md)
  — the broker's role in materialising grants into host resources.
- [FC-0011 § `wasi:filesystem/types@0.2.3`](../../spec/FC-0011-standard-capability-vocabulary.md)
  — the operations subset (`read`, `write`, `stat`, `list`,
  `create`, `remove`), constraint keys (`root`, `follow-symlinks`,
  `max-open-descriptors`), and narrowing rules this broker enforces.

## Run it

```sh
cd examples/broker-cookie
cargo run
```

The demo lives outside the `runtime/` workspace on purpose (so the
`crates/*` glob does not pick it up) and depends on the reference
crates by `path`. No network access; the tempdir is created under
`std::env::temp_dir()` and dropped when `main` returns.

## What each step does

Every step prints a heading. Numbers below match the console output.

1. **Set up tempdir with fixture files.** `tempfile::tempdir()`
   allocates a fresh random directory under `std::env::temp_dir()`
   (i.e. the `std::env::temp_dir() / <uuid-ish suffix>` shape). The
   demo populates it with `allowed/data.txt` (which the grant *will*
   permit) and `secret.txt` (which the grant will *not*).

2. **Build manifest with an Authorize component.**
   `fc_testing::ManifestBuilder` assembles a valid FC-0003 manifest
   with a `did:web` issuer, `issued = 0`, an `expires` in the year
   2100, and one embedded component with role `Authorize` named
   `grant-fs-read`. The component bytes are a short placeholder —
   enough to give the component a stable content-addressed id, not a
   real WebAssembly binary.

3. **Sign with real Ed25519 crypto.**
   `fc_signer_software::Ed25519Signer::from_seed` builds a
   deterministic Ed25519 signer from the fixed seed `[42; 32]`.
   `fc_issuer::issue` canonically encodes the manifest, packs the
   embedded component into the envelope's component bag, and emits
   the `.fc` bytes.

4. **Verify with real Ed25519 crypto.** `fc_verify::Verifier::builder`
   registers the signer's principal *with its public key*
   (`.trusted_signer_key(...)`), which opts the run into cryptographic
   mode (FC-0006 / RFC 9052 §4.4). `fc-verify` reconstructs the
   `Sig_structure` and hands it to `fc-signature`; any entry whose
   64-byte Ed25519 signature does not verify is rejected. The demo
   asserts `verification.verified_signatures.len() == 1`.

5. **Construct the `EffectiveGrant` directly.** In a real deployment
   the runtime routes the aggregated `authorize` output through the
   broker, which attaches a `GrantProvenance` and returns an
   `EffectiveGrant`. This demo skips FC-0005 Phase 6 execution and
   hand-constructs the grant so the focus stays on the broker's
   materialisation and enforcement rules. The constructed grant
   covers `wasi:filesystem/types@0.2.3`, resource `"descriptor"`,
   operations `["read", "stat", "list"]`, and a single
   `Constraint::StringValue("root", "<tempdir>/allowed")`. Provenance
   reuses the verified `cookie_id` so the audit link back to the
   envelope is real.

6. **Materialise a `RestrictedDirectory`.**
   `RestrictedDirectory::materialise(&grant, NOW)` runs FC-0011's
   checks: interface identity (`wasi:filesystem/types@0.2.3`),
   resource class (`"descriptor"`), operations subset, presence of
   the `root` constraint, and expiry. It `std::fs::canonicalize`s the
   root, so per-call path resolution reduces to a prefix check
   against the canonical root. The demo prints the resolved root,
   the authorised op set, the `follow_symlinks` flag (`false` — no
   `follow-symlinks = true` constraint on this grant), and the
   in-flight descriptor count (`0`).

7. **Read the authorised file `data.txt`.** `rd.read_file` runs the
   op check (`read` is in `{read, stat, list}`), the RAII descriptor
   guard, the lexical-escape check (`data.txt` has no `..`), the
   canonical resolution, and finally the underlying `std::fs::read`.
   The demo prints the byte count and the UTF-8 contents.

8. **Reject a path escape.** `rd.read_file("../secret.txt")` triggers
   the lexical-escape check *before* touching the filesystem:
   `reject_lexical_escape` walks the path components and refuses as
   soon as `depth < 0`. The error is `FsBrokerError::PathEscape(p)`,
   with `p` echoing the caller's `rel_path`. No descriptor slot is
   consumed.

9. **Reject an unauthorised operation.** `rd.write_file` runs
   `check_op(FsOp::Write)` first, which fails because `write` is not
   in the grant's authorised set. `FsBrokerError::NotAuthorised(Write)`
   is returned before any I/O runs.

10. **Reject a grant with the wrong interface.** A fresh
    `EffectiveGrant` tagged `wasi:http/types@0.2.3` (everything else
    identical) is handed to `RestrictedDirectory::materialise`. The
    very first gate — interface identity — refuses with
    `FsBrokerError::WrongInterface("wasi:http/types@0.2.3")`.

## Expected output

The shape of the transcript is fixed and byte-stable across runs
**except** for the tempdir path (which contains a random suffix and,
after canonicalization on macOS, is prefixed with `/private`). A
representative run looks like:

```text
broker-cookie — an fc-broker-fs materialisation demo
=====================================================

## 1. Set up tempdir with fixture files
  tempdir        = <TEMPDIR>
  allowed root   = <TEMPDIR>/allowed
  fixtures       = allowed/data.txt (inside), secret.txt (outside)

## 2. Build manifest with an Authorize component
  issuer         = DidWeb("broker.example.com")
  components     = 1
  cookie_id      = 279a0a5df61153ca8df20dc451b0d0bbb5846cfbe4a985ba0d9362ff4c8e3657

## 3. Sign envelope with real Ed25519 crypto
  signer         = DidWeb("signer.example.com")
  envelope bytes = 383

## 4. Verify with real Ed25519 crypto
  verified signatures = 1

## 5. Construct EffectiveGrant (skipping Phase 6 execution)
  interface      = wasi:filesystem/types@0.2.3
  resource       = Some("descriptor")
  operations     = ["read", "stat", "list"]
  constraint     = root = <TEMPDIR>/allowed

## 6. Materialise RestrictedDirectory
  root                 = <CANONICAL_TEMPDIR>/allowed
  allowed_ops          = {read, stat, list}
  follow_symlinks      = false
  currently_open       = 0

## 7. Read authorised file `data.txt`
  bytes read           = 24
  contents             = "hello from broker-cookie"

## 8. Attempt to read `../secret.txt` (must fail)
  rejected as expected: PathEscape(../secret.txt)

## 9. Attempt to write `new.txt` (must fail — write not authorised)
  rejected as expected: NotAuthorised(Write)

## 10. Materialise with wrong interface (must fail)
  rejected as expected: WrongInterface(wasi:http/types@0.2.3)

All steps completed — broker-cookie demo done.
```

The `cookie_id`, `envelope bytes`, and every other numeric printed
line are byte-deterministic given the inputs in `src/main.rs`; they
will be identical on every run and on every host with the same `fc-*`
crate versions checked in. Only the two path lines vary — the raw
`<TEMPDIR>` (steps 1, 5) and the canonicalized form `<CANONICAL_TEMPDIR>`
(step 6, where `RestrictedDirectory::materialise` runs
`std::fs::canonicalize` on the root).

### Regression comparisons

For byte-level regression checks (e.g. golden-file comparisons), pipe
the transcript through `sed` and collapse the two tempdir shapes:

```sh
cargo run 2>&1 |
  sed -E \
    -e 's|/private/var/folders/[^/]+/[^/]+/T/\.tmp[A-Za-z0-9]+|<CANONICAL_TEMPDIR>|g' \
    -e 's|/var/folders/[^/]+/[^/]+/T/\.tmp[A-Za-z0-9]+|<TEMPDIR>|g'
```

The macOS-specific `/private/` prefix appears only after
canonicalization; on Linux the two shapes coincide (both look like
`/tmp/.tmpXXXXXX`) so a single substitution suffices there.

## Caveats

- **The Authorize component is not actually invoked.** `fc-runtime`'s
  Phase 6 executor would drive the embedded `authorize` component to
  emit a `RequestedGrant`, then route that request through the broker
  (attenuating against the session's grant set and attaching
  provenance) to produce the `EffectiveGrant`. This demo skips both
  pieces and hand-constructs the grant so the walk-through stays
  focused on `fc-broker-fs`. A real deployment threads
  `fc_runtime::Executor` → typed broker → `RestrictedDirectory`.

- **Wasmtime binding is a separate story.** `fc-broker-fs` is
  deliberately runtime-agnostic — it takes a plain
  `fc_broker::EffectiveGrant` and produces a `std::fs`-backed handle.
  Wiring the resulting `RestrictedDirectory` into a wasmtime
  component's `wasi:filesystem` descriptor is a follow-on crate
  (`fc-broker-fs-wasmtime`) and is out of scope here.

- **The tempdir path contains a random suffix.**
  `tempfile::tempdir()` names the directory with a random UUID-like
  suffix, and on macOS `std::fs::canonicalize` resolves
  `/var/folders/...` to `/private/var/folders/...`. Both variations
  are captured under `sed` normalisation above; if you want a
  byte-stable transcript for CI, pipe through the two substitutions.

- **The authorizer bytes are a placeholder.** In a real deployment
  the embedded `authorize` component would be a compiled WebAssembly
  Component that implements `fortunecookie:authorization/authorizer`.
  Here `AUTHORIZER_BYTES` is just a short byte-string so the manifest
  has a stable content-addressed id.

- **The example is outside the runtime workspace on purpose.** It has
  its own `Cargo.toml` and pulls the `fc-*` crates in by `path`. Do
  not add it to `runtime/Cargo.toml`'s `members`; the `crates/*` glob
  is reserved for reference-runtime crates.
