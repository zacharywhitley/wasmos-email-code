# wasmos-credentials-pkcs11

PKCS#11 hardware-backed `CredentialProvider` for wasmos-credentials.
Slice C.a of the IAM consolidation arc.

Loads any PKCS#11 v3.0 module at runtime via [`cryptoki`], opens a
session, and routes `CredentialHandle::sign` calls through the token.
The private key never leaves the token — this adapter only ever asks
the module to sign, never to extract material.

## Design coverage

- **§11 credential-as-handle** — signing goes through the token; no
  raw private material crosses this boundary.
- **§12 provider-scheme dispatch** — reference scheme is `pkcs11:`.
- **§13 hardware below the credential layer** — this crate sits
  between wasmos-credentials and a vendor's PKCS#11 library.
- **§29 S7 non-exportability** — the module owns the private key.

## Algorithm support

Slice C.a ships **Ed25519** (`CKM_EDDSA`, plain per RFC 8032 §5.1)
because it matches Slice C's `SoftwareProvider`. ES256 and RS256 slot
in behind the same handle when `SignatureAlgorithm` grows those
variants across the wasmos-credentials trait surface.

## Quick-start with SoftHSM2 (macOS)

```
# Install SoftHSM2:
brew install softhsm

# Initialize a slot with a test PIN:
softhsm2-util --init-token --slot 0 --label wasmos-test --pin 1234 --so-pin 1234

# Generate an Ed25519 keypair with CKA_LABEL=test-key:
pkcs11-tool --module /opt/homebrew/lib/softhsm/libsofthsm2.so \
  --login --pin 1234 --keypairgen --key-type EC:edwards25519 \
  --label test-key

# Run the integration tests:
export WASMOS_PKCS11_MODULE=/opt/homebrew/lib/softhsm/libsofthsm2.so
cargo test -p wasmos-credentials-pkcs11
```

Linux is the same recipe with the module path substituted (e.g.
`/usr/lib/softhsm/libsofthsm2.so` on Debian).

## Optional env knobs

- `WASMOS_PKCS11_MODULE` — path to the module `.so` / `.dylib`
  (required; missing means integration tests soft-skip).
- `WASMOS_PKCS11_SLOT` — slot ID (default `0`).
- `WASMOS_PKCS11_PIN` — user PIN (default `1234`).
- `WASMOS_PKCS11_LABEL` — CKA_LABEL of the target key (default
  `test-key`).

## Real HSM deployment

The same call path works against any conformant PKCS#11 v3.0 library.
Point `Pkcs11Config::module_path` at the vendor's shared library
(YubiHSM PKCS#11 module, AWS CloudHSM client, Thales Luna, Entrust,
nShield, …), set the slot ID and PIN, and provision Ed25519 keys with
the vendor's tooling. This crate's code path is identical.

## Not shipped in Slice C.a

- **Key generation.** Provision externally with `pkcs11-tool` or
  vendor tooling.
- **Session pooling.** Each `open()` opens one session and keeps it
  for the returned handle. Optimizations are a follow-on.
- **Attestation.** PKCS#11 has no standardized remote-attestation
  API; `attest()` returns `CredentialError::Unsupported`. TPM
  attestation lives in `wasmos-credentials-tpm` (Slice C.b).
