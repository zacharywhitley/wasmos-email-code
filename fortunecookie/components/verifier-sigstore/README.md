# verifier-sigstore

Reference **Stage-2 verifier component** for sigstore-signed FortuneCookie
artifacts. Consumes the `x5chain` + `rekor-inclusion` evidence attached by
[`fc-sign-sigstore`](../../runtime/crates/fc-sign-sigstore/) and refines the
runtime's admission decision under FC-0006 § Stage 2 semantics — **deny-only**;
this component cannot rehabilitate a Stage-1 rejection.

Design context: [`spec/notes/sigstore-integration.md`](../../spec/notes/sigstore-integration.md)
§4.3 (item 3 in that note's work list).

## Component surface

- **Target world:** `fc:verifier-sigstore/verifier-sigstore`
  (see [`wit/world.wit`](./wit/world.wit)).
- **Export:** `fortunecookie:core/verify@0.1.0` — the FC-0004 verify role.
- **Imports:** `fortunecookie:evidence/signatures@0.1.0` plus the FC-0004
  types/context baseline.
- **Build target:** `wasm32-unknown-unknown` via `cargo component build`.

## What this component enforces

Every check runs against every signature whose `evidence-entry.kind` is
`x5chain`. Signatures without sigstore evidence are ignored (this verifier
does not apply to them).

| Check                                                | Status      | Notes |
| ---------------------------------------------------- | ----------- | ----- |
| CBOR-decode `x5chain` array of DER certs             | Full        | via `ciborium` |
| CBOR-decode `rekor-inclusion` map                    | Full        | via `ciborium` |
| Extract OIDC issuer from Fulcio v1/v2 extension      | Full        | OIDs `1.3.6.1.4.1.57264.1.1` / `1.3.6.1.4.1.57264.1.8` |
| Extract OIDC subject from SAN (email / URI)          | Full        | via `x509-cert`; `OtherName` shapes are not covered |
| `(issuer, subject)` matches compile-time allowlist   | Full        | exact-string equality |
| Presented chain root's SHA-256 matches configured Fulcio root fingerprint | **Stub — TODO** | MVP fingerprints the last cert only; a follow-up must reach for `x509-path` and do full leaf→root signature-chain validation |
| Rekor `logID` matches compile-time allowlist         | Full        | case-insensitive |
| Rekor Merkle inclusion-proof cryptographic verify    | Full        | RFC 6962 §2.1.1 audit-path walk from leaf body → root, matched against the log-signed `rootHash`. Signed `checkpoint` witness verification is still TODO |
| Full X.509 path validation (leaf → intermediates → root)          | Full        | via `p256::ecdsa` for signature verify; enforces name chaining, per-hop validity against Rekor `integratedTime` (or skipped in `--no-rekor` mode), `basicConstraints.cA=true` on intermediates, and terminal root-fingerprint match |
| Leaf cert `codeSigning` EKU present                  | Full        | via `x509_cert::ext::pkix::ExtendedKeyUsage` |
| Per-hop validity vs Rekor `integratedTime`           | Full        | folded into the path walker; skew tolerance configurable via `FC_SIGSTORE_CLOCK_SKEW_SECS` |
| Non-ECDSA-P256 signature algorithms (ECDSA-P384, RSA-PSS)          | **Rejected** | Fulcio issues P-256 universally today; other algorithms surface as a distinct deny code rather than falling back to a weaker check |
| Rekor `checkpoint` witness signature verification    | **Stub — TODO** | reconstructed root is currently anchored via the `log_id` allowlist, not a signed checkpoint |
| Fulcio-specific EKU / path-length constraint (~10-min leaf lifetime, `pathLenConstraint`) | **Stub — TODO** | requires Fulcio-deployment-specific policy |

**Every stub is fail-closed in its own dimension:** a mis-matched Fulcio-root
fingerprint denies, an unrecognised Rekor log-ID denies, a missing OIDC
extension denies. The stubs mean the *positive* signal these checks would
provide is weaker than a full implementation — they do not open a bypass.

## Configuration

FC-0004 gives Stage-2 constraint components no ambient config surface, so this
component's trust roots are **compiled in** by [`build.rs`](./build.rs). A
deployer configures the verifier by:

1. Setting one or more of the environment variables below.
2. Running `cargo component build --release`.
3. Shipping the resulting `verifier_sigstore.wasm`.

Rebuilding with different config yields a different content-addressed
digest, so FC-0002 integrity checks catch any manifest still referencing the
old digest — the same pattern
[`runtime/crates/fc-opa-bridge/`](../../runtime/crates/fc-opa-bridge/) uses
for its embedded Rego policy.

### Environment variables

| Variable                           | Meaning                                                                                              | Default when unset          |
| ---------------------------------- | ---------------------------------------------------------------------------------------------------- | --------------------------- |
| `FC_SIGSTORE_FULCIO_ROOT_PEM_PATH` | Path to a PEM file containing one `CERTIFICATE` block — the Fulcio root the verifier will accept.    | Fingerprint check disabled  |
| `FC_SIGSTORE_REKOR_LOG_IDS`        | Comma-separated hex log IDs the verifier will accept in `rekor-inclusion` evidence.                  | Empty (all Rekor logs deny) |
| `FC_SIGSTORE_OIDC_ALLOWLIST_PATH`  | Path to a text file, one `<issuer>|<subject>` pair per line. Lines starting with `#` are ignored.    | Empty (all identities deny) |
| `FC_SIGSTORE_CLOCK_SKEW_SECS`      | Seconds of clock skew tolerated on either edge of the Fulcio cert's `NotBefore` / `NotAfter` window when checking Rekor's `integratedTime`. Set to `30`–`300` if signer/Rekor clocks drift. | `0` (strict) |

### Unconfigured-build behaviour

If **all three** env vars are unset, the component compiles cleanly for
convenience (native `cargo test` and one-liner wasm builds work out of the
box) but at runtime it applies a strict fail-closed policy:

- No sigstore-evidenced signatures on the artifact → **abstain** (this
  verifier does not apply).
- **Any** signature carrying `x5chain` evidence → **deny** with error code
  `fc.verifier-sigstore.unconfigured`.

This lets you catch misconfiguration in production: if a sigstore-signed
artifact reaches an unconfigured verifier, the verifier refuses rather than
silently allowing it.

### Example: bake a real Sigstore public-good deployment

```bash
# Fetch the public-good Fulcio root PEM.
curl -sSLo fulcio-root.pem \
  https://raw.githubusercontent.com/sigstore/root-signing/main/repository/repository/targets/fulcio.crt.pem

# Allowlist file — one identity per line.
cat > allow.txt <<'EOF'
# Google-hosted OIDC accounts:
https://accounts.google.com|alice@example.com

# GitHub Actions workflows:
https://token.actions.githubusercontent.com|https://github.com/tegmentum/fortunecookie/.github/workflows/ci.yml@refs/heads/main
EOF

# Public-good Rekor log ID (SHA-256 of the log's public key).
export FC_SIGSTORE_REKOR_LOG_IDS=c0d23d6ad406973f9559f3ba2d1ca01f84147d8ffc5b8445c224f98b9591801d

export FC_SIGSTORE_FULCIO_ROOT_PEM_PATH="$PWD/fulcio-root.pem"
export FC_SIGSTORE_OIDC_ALLOWLIST_PATH="$PWD/allow.txt"

cargo component build --release
# → target/wasm32-unknown-unknown/release/verifier_sigstore.wasm
```

## Building

```bash
cd components/verifier-sigstore
cargo component build --release
```

The output component lands at
`target/wasm32-unknown-unknown/release/verifier_sigstore.wasm`. It is a
standalone WebAssembly component — reference it from a FortuneCookie manifest
by `sha256` digest.

## Testing

The pure-Rust helpers (CBOR decoders, OIDC identity extraction, allowlist
checks, Fulcio-root fingerprint) are unit-tested against the same evidence
byte shapes
[`runtime/crates/fc-sign-sigstore/tests/roundtrip.rs`](../../runtime/crates/fc-sign-sigstore/tests/roundtrip.rs)
produces. Because `.cargo/config.toml` pins the default build target to
`wasm32-unknown-unknown`, native tests need an explicit target override:

```bash
cd components/verifier-sigstore
cargo test --target "$(rustc -vV | grep host | cut -d' ' -f2)"
```

Full end-to-end WASM integration testing (`fc_sign_sigstore` → `fc_issuer` →
this component under a wasmtime host) is out of scope for the MVP; the shape
of such a test would resemble `runtime/crates/fc-admission-component-tests/`.

## Repository conventions

- Follows the [`components/README.md`](../README.md) layout —
  `<name>/src/`, `<name>/wit/`, `<name>/README.md`, one `.wasm` output.
- Deliberately outside the runtime workspace — this crate builds only for
  `wasm32-unknown-unknown`, and `runtime/Cargo.toml`'s `[workspace] exclude`
  list already excludes the sibling `fc-admission-component` and
  `fc-opa-bridge` for the same reason. No workspace change is required
  because `components/` is not under `runtime/`.
- Same `getrandom` fail-closed pattern the sibling wasm-guest crates use —
  the RNG is never invoked during verification, so `UNSUPPORTED` is safe.

## Follow-up work

Called out in-code with `TODO` markers; summarised here:

1. **Rekor `checkpoint` witness verification**: the reconstructed root
   is currently trusted via the `log_id` allowlist (transport trust
   over a configured operator identity). A hardened check would
   verify the signed `checkpoint` note against a configured Rekor
   log-root public key, anchoring the reconstructed root to a
   cryptographic witness signature rather than a name.
2. **Wider signature-algorithm support**: only ECDSA-P256 today. A
   Fulcio deployment issuing ECDSA-P384 or RSA-PSS leaves currently
   fails with a distinct "unsupported signature algorithm" deny;
   adding coverage means a dispatch table in `path.rs` and one
   additional crypto crate per algorithm (`p384`, `rsa`).
3. **Wider SAN shapes**: support `OtherName` SANs carrying Sigstore-registered
   type OIDs (uncommon in practice today, but part of the Fulcio surface).
4. **`sigstore-oidc` principal scheme** (Shape 2 from the design note,
   registered in FC-0021 v0.6): a `SigstoreOidcResolver` in the runtime
   would let Stage 1 do identity binding natively, narrowing this
   component's job to Rekor witness verification + revocation.
