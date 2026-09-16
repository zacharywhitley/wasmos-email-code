# FC-0012 — Reference Runtime

- **Status:** Reference (see [spec/README.md § RFC status designations](README.md#reference))
- **Version:** 0.2
- **Depends on:** FC-0002, FC-0004, FC-0005, FC-0006, FC-0007, FC-0008,
  FC-0009, FC-0010, FC-0011
- **Enables:** —

## Scope

This document is a **Reference** RFC. It pins the crate layout, the `fc`
CLI surface, the configuration file format, the observability surface,
and the deterministic mode of the reference `runtime/`. The normative
FortuneCookie surface is the WIT interfaces (FC-0004) plus the semantics
pinned by FC-0005 / FC-0006 / FC-0007 / FC-0009 / FC-0010 / FC-0011. An
alternative runtime that preserves those semantics MAY choose a
different crate layout, ship a different CLI, or expose observability
differently and remain FortuneCookie-conformant. Cross-runtime
conformance is measured through the WIT interface against the FC-0023
fixture corpus.

## Change Log

- **0.2** — Removed the trust-config JSON Schema companion — the TOML
  input format is documented in prose only.
- **0.1** — Initial draft. Pinned the reference runtime crate layout,
  the `fc` CLI surface, the configuration file format, the
  observability surface, the deterministic mode, and the conformance
  statement every conformant runtime SHALL publish.

## Abstract

This document specifies the FortuneCookie **reference runtime**: the
Rust-on-wasmtime implementation maintained in `runtime/` and referred
to by name in the other RFCs. It defines the crate layout, the
external CLI, the configuration file format, the observability
surface, the deterministic mode, and the conformance statement every
runtime SHALL publish.

The reference runtime is normative in one direction only: what it
produces (an emitted `.fc`, an audit log, an observed decision) SHALL
match this specification. It is *not* normative on internal
implementation choices — a Go-on-`wazero` runtime that satisfies the
same conformance statement is equally conformant.

## Non-normative goals

- **Readability over performance.** The reference runtime prioritises
  clarity and spec correspondence; a faster proprietary runtime is
  welcome.
- **Small dependency surface.** Only crates whose licences,
  provenance, and threat model can be reasoned about locally.
- **Test-first invariants.** Every observable behaviour has a test
  that would fail if the behaviour changed.

## Language and toolchain

- **Language:** Rust, `edition = "2021"`.
- **MSRV:** 1.83 (aligned with wasmtime 46).
- **Runtime dependency:** `wasmtime = "=46.0.1"` (pinned in
  `runtime/Cargo.toml`).
- **Component tooling:** `cargo-component` and `wac` at versions
  compatible with wasmtime 46.

Toolchain bumps land as amendments to this RFC. Routine `wasmtime`
patch releases are propagated by explicit review, not by a lockfile
refresh.

## Crate layout

```
runtime/
  Cargo.toml               # virtual workspace
  crates/
    fc-artifact/           # .fc parser, canonical CBOR, envelope framing (FC-0002)
    fc-manifest/           # manifest schema, CDDL-derived types (FC-0003)
    fc-signature/          # COSE_Sign wrapping, verification (FC-0006)
    fc-graph/              # execution graph construction and scheduling (FC-0005)
    fc-context/            # ctx resource, attribute bag, capability wiring
    fc-broker/             # typed brokers (FC-0010): filesystem, http, pkcs11
    fc-verify/             # top-level verifier (Stage 1 admission + Stage 2 policy)
    fc-issuer/             # cookie construction and signing (FC-0007 issuance)
    fc-registry/           # oci://, cas://, https:// resolution + cache (FC-0008)
    fc-audit/              # audit event pipeline and sink adapters
    fc-audit-secure-log/   # secure-log tamper-evident sink adapter (FC-0010 § Sink implementations)
    fc-revocation/         # revocation-set parser, cache, freshness (FC-0013)
    fc-cli/                # `fc` binary
    fc-testing/            # conformance-suite test helpers, artefact fixtures
```

Each crate SHALL have a top-level `README.md` that maps its public API
to the RFC sections it implements. Crates that do not correspond to a
public surface (`fc-graph`, `fc-context`) are internal-only and their
API is not stable.

### Crate dependency direction

```
fc-cli
  ↓
fc-verify ── fc-issuer
  ↓                ↓
fc-signature   fc-broker
  ↓                ↓
fc-artifact ── fc-manifest ── fc-registry
                                   ↓
                               fc-graph ── fc-context
                                                ↓
                                            fc-audit
```

No cycles. Higher crates depend only on lower crates. Public API
crates are `fc-artifact`, `fc-verify`, `fc-issuer`, `fc-broker`, and
`fc-cli`; the rest are considered implementation detail even though
they are publishable.

## CLI

The `fc` binary is the entry point for humans and CI. Version `0.1`
defines the following subcommands. All accept `--config <path>` to
override the default configuration file (§Configuration).

See also: FC-0016 (guest-visible broker-registry reflection, wired
into the same runtime the CLI exercises) and FC-0017 (normative wire
shape for `fc audit tail` / `fc audit summarise`). Both are consulted
by shipping subcommands here; the sections below cross-reference them
where the CLI touches their surface.

### `fc verify <artifact> [--json] [--abstain-as <policy>] [--challenge-as <policy>] [--trust-config <path>] [--parent-envelope <path>...] [--max-delegation-depth <N>]`

Verify a `.fc` artifact against the configured trust policy. Routes
through `fc-verify` for the full FC-0005 Phases 1..5 pipeline:
envelope framing, COSE structural parse, strict canonical-CBOR
manifest decode, timing bounds, embedded-component hash checks, and
execution-graph construction.

- `--trust-config <path>` — replace the scaffold auto-trust posture
  with the entries in an `fc-trust-store` TOML file. Cryptographic
  signature verification is required in this mode. The TOML input
  format — the `[[trusted_signer]]`, `[[principal_resolver]]`, and
  `[[signer]]` array shapes — is documented in prose in this RFC and
  in FC-0021 § Extension model; the reference `fc verify` parser is
  the source of truth for the exact shape.
- `--parent-envelope <path>` — accumulate a parent envelope into the
  in-memory content-addressed pool used to resolve delegation
  chains. Repeatable. Ignored for non-delegate artifacts.
- `--max-delegation-depth <N>` — override
  `VerifierBuilder::max_delegation_depth`. `0` rejects every
  delegate (root cookies unaffected).

**Default exit codes.** Each decision outcome maps to a distinct exit
code so shell pipelines can act on them without parsing output. The
same table pins the codes surfaced by every other subcommand — `fc
revoke poll` reuses `66..=68`, `fc audit tail/summarise` reuses
`69..=70` (see FC-0017 §Exit codes for the normative audit surface):

| Code | Meaning                                                             |
| ---- | ------------------------------------------------------------------- |
| 0    | Decision `allow`.                                                   |
| 1    | Decision `deny`.                                                    |
| 2    | Decision `abstain` (inconclusive).                                  |
| 3    | Decision `challenge` (evidence requested).                          |
| 64   | Framing, signature, manifest, or resolution error (FC-0005).        |
| 65   | Configuration or trust-policy loading failed.                       |
| 66   | Revocation error (FC-0013 §Freshness modes).                        |
| 67   | Revocation HTTP transport error fetching a `.fcrev` envelope.       |
| 68   | Revocation cache I/O — on-disk cache could not be read or written.  |
| 69   | Audit source I/O — persistent audit source could not be opened.     |
| 70   | Audit event parse — at least one audit entry failed to decode.      |
| 71   | Issue output — `fc issue` failed to write its output envelope.      |
| 72   | Delegate output — `fc delegate` failed to write its output envelope. |

The numeric range `67..=68` is reserved for `fc revoke poll`'s
transport and cache surfaces and SHALL NOT be reused; the range
`69..=70` is reserved for `fc audit` per FC-0017 §Exit codes; slot
`71` is reserved for `fc issue`'s output-write failure; slot `72` is
reserved for `fc delegate`'s output-write failure. Every
[`ExitCode`](../runtime/crates/fc-cli/src/lib.rs) variant declared by
`fc-cli` corresponds to exactly one row above.

Reserving `2` and `3` for `abstain` and `challenge` makes the
"middle-ground" outcomes visible to callers. The Unix convention of
`if fc verify …; then` still works for the common case (allow is the
only zero), but scripts that treat abstain-as-allow or
challenge-as-deny can now do so without a subshell to parse the
result.

**Mapping flags.** For pipelines that want the older two-way
outcome, `fc verify` accepts:

- `--abstain-as <allow|deny|abstain>` — remap the `abstain`
  outcome. Default `abstain` (exit 2).
- `--challenge-as <allow|deny|challenge>` — remap the `challenge`
  outcome. Default `challenge` (exit 3).

The remapping affects only the exit code and (for JSON output) a
`--json` object's `mapped_decision` field. It does not affect the
`decision` field of the JSON output or the audit log — those always
report the underlying decision so operators can distinguish policy
outcomes from CLI ergonomics.

Examples:

```sh
# "Definitely allow" — abstain and challenge both fail.
fc verify --abstain-as=deny --challenge-as=deny cookie.fc

# "Allow anything not explicitly denied" — abstain succeeds.
fc verify --abstain-as=allow cookie.fc

# Challenge is a distinct outcome the caller wants to react to.
fc verify cookie.fc
case $? in
  0) echo "allowed" ;;
  1) echo "denied" ;;
  2) echo "abstained; treat as pending" ;;
  3) echo "challenge required" ;;
  64|65|66|67|68) echo "verifier error" ;;
  69|70) echo "audit-inspection error" ;;
  71) echo "issue-output error" ;;
esac
```

Output on `stdout` (JSON when `--json` is passed) is a single object:

```json
{
  "decision": "abstain",
  "mapped_decision": "deny",
  "cookie_id": "<hex>",
  "issuer": {"type": "did:web", "value": "auth.example.com"},
  "signers": [{"type": "did:web", "value": "…"}],
  "grants": [...],
  "explanation": {...}
}
```

> **DID spelling on the wire vs. the JSON input side.** The
> `type`/`value` shape above renders the on-wire CBOR principal (see
> FC-0006 §Signer identification for the normative wire spelling) and
> uses the W3C DID colon form — `"did:web"`, `"did:key"`. The JSON
> **input** side consumed by `fc issue` and `fc delegate` (below)
> currently uses a `"kind"`/`"value"` object with the kebab spelling
> — `"did-web"`, `"did-key"` — because the wave-16 `fc-cli` JSON
> parser accepts that form as a parser convenience. Whether the JSON
> input side migrates to the colon form (or accepts both) is tracked
> in FC-0021 §Open questions; until that decision lands, JSON input
> stays on kebab and CBOR-shaped wire output stays on colon.

`decision` is always the underlying outcome. `mapped_decision` is
present only when `--abstain-as` or `--challenge-as` remapped the
exit code; it names the outcome the exit code corresponds to.

### `fc inspect <artifact> [--json]`

Human-readable dump of the artifact: manifest, signer table, resolved
component ids, imports, expiry. Does **not** verify signatures or
the trust policy — that is what `fc verify` is for. `--json` swaps
the human-readable rendering for a structured JSON object on
stdout, so support tooling can `jq` over the same view.

Exit codes: `0` on success; `64` on any framing, signature-table, or
manifest decode failure.

### `fc conform`

Emit the reference runtime's machine-readable conformance statement
(§Conformance statement) on stdout as TOML. No arguments; no
side-effects. Exit code `0` on success; `64` on any I/O failure.
Callers who want a machine-friendly path can pipe through
`toml2json` or similar.

### `fc issue --manifest <path> [--algorithm <alg>] --signer <key-hex-or-file> --output <path> [--issued-at <unix-ts>]`

Assemble a signed `.fc` envelope from a JSON manifest description
plus a signing key. The bytes on disk round-trip through
`fc_artifact::Envelope::parse` and verify under `fc verify` when the
signer's public key is listed in the trust store — the CLI is a thin
driver over `fc-issuer::issue` and the algorithm-specific
`fc-signer-software::*Signer` constructors.

- `--manifest` — path to a JSON manifest description (schema below).
  A bare `-` reads the payload from stdin until EOF (8 MiB cap); see
  FC-0020 for the normative contract on the `-` sentinel, the payload
  cap, and the shared `ManifestReadError` surface. Example:
  `terraform show -json … | fc issue --manifest -`.
- `--algorithm` — FC-0006 registered algorithm to sign with. One of
  `eddsa` (the default), `es256`, `es384`, or `ps256`. Match is
  case-insensitive; the canonical form is lower-case. See FC-0006
  §Registered algorithms for the wire-level identifiers. An unknown
  value is rejected by clap's own argument parser (usage exit `2`);
  the error text enumerates the accepted set.
- `--signer` — algorithm-specific signing key material. Every form
  accepts either an inline hex literal on the command line or a
  filesystem path pointing at hex text or the raw bytes:
  - `eddsa` — a 32-byte Ed25519 seed (64 hex chars) per RFC 8032
    §5.1.5. A non-64-char command-line value is treated as a path,
    so a truncated hex string fails with a clean "path not found"
    error rather than a silent hex misparse.
  - `es256` — a PKCS#8 DER-encoded P-256 private key (validated with
    `p256::SecretKey::from_pkcs8_der`), or a 32-byte raw big-endian
    scalar as an alternative for symmetry with the Ed25519 raw-seed
    path.
  - `es384` — a PKCS#8 DER-encoded P-384 private key or a 48-byte
    raw big-endian scalar, same treatment as `es256`.
  - `ps256` — a PKCS#8 DER-encoded RSA private key (via
    `rsa::pkcs8::DecodePrivateKey`). The modulus width MUST be at
    least 3072 bits per FC-0006 §Registered algorithms; weaker keys
    are rejected up-front so an operator cannot silently mint
    envelopes below the specified minimum.
- `--output` — path to write the `.fc` envelope bytes.
- `--issued-at` — optional POSIX timestamp to stamp onto the
  manifest's `issued` field, overriding any JSON default.
- `--dry-run` — validate the JSON manifest and preview what would be
  signed without producing a `.fc` envelope. Useful for CI validation,
  previewing changes, and JSON-schema drift detection.

**Dry run.** With `--dry-run`, `fc issue` reads and parses the manifest
exactly as the shipping path does (same schema, same field-level
validation), loads the `--signer` material, computes the resulting
`cookie_id` (SHA-256 of the canonical manifest — see
`fc_manifest::Manifest::cookie_id`), prints a human-readable summary
to stdout — one line per manifest field, plus the derived
`cookie_id`, the signer principal, and any warnings — and exits `0`.
No envelope is assembled and no bytes are written to disk. Signer
material is still validated: an unreadable or malformed `--signer`
still surfaces as `65` (Config) up-front, so a broken key is caught
at CI time rather than deferred to a later production `fc issue`
run. `--output` is ignored when `--dry-run` is set; a stderr
diagnostic naming the ignored path is printed (not an error), so a
CI job wiring the two flags together learns which flag it can drop.
The exit codes match the non-dry-run path: `0` on success, `65`
(Config) for a signer parse failure, `64` (Framing) for a JSON parse
or schema failure.

Example:

```text
$ fc issue --dry-run --manifest manifest.json --signer 0101…0101
fc issue: --dry-run: manifest validated
  cookie_id         : 3f8a…c19d
```

(The full summary is one line per manifest field — issuer, issued,
expires, attributes, components, embedded bytes, delegation info,
constraint sets, cookie id, signer — plus one warning line per
`oci://` or `https://` component source that will need to resolve at
verification time.)

**JSON manifest schema.** Every field maps directly to
`fc_manifest::Manifest`. Missing required fields surface as
`ExitCode::Framing` with a diagnostic naming the offending field.
See also: FC-0019 § Root schema for the wire-level formalisation
consumed by third-party tooling.

```json
{
  "issuer":     { "kind": "did-web", "value": "auth.example.com" },
  "issued":     1789430400,
  "expires":    1789516800,
  "attributes": [
    { "key":   "fc.audience",
      "value": { "kind": "string", "value": "internal-docs" } }
  ],
  "components": [
    { "id":     "0102…20",
      "name":   "policy",
      "role":   "verify",
      "source": { "kind": "oci", "ref": "oci://registry/example:1.0" } }
  ],
  "delegation": { "parent": "…hex…", "depth": 1 },
  "constraints": [],
  "delegation_constraints": [
    {
      "interface": "wasi:filesystem/types@0.2.6",
      "constraints": [
        { "key": "root", "value": { "kind": "string", "value": "/allowed" } }
      ]
    }
  ]
}
```

- `issuer.kind` is one of `did-web`, `did-key`, `spiffe`, `opaque`.
- `attributes[]` populates the manifest's `metadata` bag. Value kinds
  are `string`, `integer`, `boolean`, `bytes-hex`, `list-string`.
- `components[].role` is one of `verify`, `produce`, `explain`,
  `delegate`, `authorize`.
- `components[].source` is either `{ "kind": "inline-hex", "data": … }`
  (bytes ride in the envelope's component bag; the `id` MUST equal the
  SHA-256 of `data`) or `{ "kind": "oci", "ref": … }`.
- `components[].id` and `delegation.parent` are 64-hex-char strings.
- `constraints[]` is accepted for forward compatibility. The runtime
  does not yet consume this field; a non-empty array is rejected.
- `delegation_constraints[]` attaches per-interface FC-0009 §Narrowing
  constraints to a **root** cookie so operators can ship pre-narrowed.
  The shape is identical to the `delegation_constraints[]` field
  documented under §`fc delegate` below (canonical
  `namespace:package/interface@version` interface id plus a list of
  typed `(key, value)` constraints, value kinds `string`, `integer`,
  `boolean`, `bytes-hex`, `list-string`). Root cookies have no parent
  to narrow from, so `fc issue` only enforces schema shape — a
  malformed interface id, duplicate interface, or duplicate key within
  an interface is `ExitCode::Framing`; a well-formed set survives the
  canonical CBOR round-trip and is intersected downstream by a
  subsequent `fc delegate` run per FC-0009 §Narrowing constraints.

Exit codes surfaced by `fc issue`:

- `0` on success.
- `64` for malformed JSON, unknown `issuer.kind` / `role` /
  `source.kind`, or an issuer refusal (bag-integrity mismatch,
  missing embedded bytes, etc.).
- `65` when the signing key cannot be loaded (path not found, wrong
  length or unrecognised encoding for the selected algorithm, RSA
  modulus below 3072 bits for `ps256`, or non-hex characters in an
  inline value).
- `71` when writing the output envelope fails (e.g. permission denied,
  disk full).

### `fc delegate --parent <PATH> --manifest <PATH> --algorithm <ALG> --signer <KEY_OR_PATH> --output <PATH> [--issued-at <UNIX_TS>]`

Assemble a signed **delegate** `.fc` envelope from a parent envelope
plus a JSON delegation-spec description plus a signing key. Mirrors
`fc issue` flag-for-flag — the same `--algorithm` / `--signer`
handling covers Ed25519 (the default) and the ES256, ES384, and PS256
FC-0006 registered algorithms — with one additional `--parent` flag
that points at the parent `.fc` envelope whose cookie id the child
attenuates. Routes through `fc_issuer::issue_delegate`, which enforces
the FC-0007 parent-cookie-id and depth invariants.

- `--parent` — path to the parent `.fc` envelope. Parsed with
  `fc_artifact::Envelope::parse`; a framing or canonical-decode failure
  surfaces as `ExitCode::Framing` before the JSON delegation spec is
  consulted.
- `--manifest` — path to a JSON delegation-spec description (schema
  below). A bare `-` reads the payload from stdin until EOF (8 MiB
  cap); see FC-0020 for the normative contract on the `-` sentinel,
  the payload cap, and the shared `ManifestReadError` surface.
  Example: `jq -c '.delegate' spec.json | fc delegate --manifest -`.
- `--algorithm` — identical to `fc issue --algorithm`. One of `eddsa`
  (the default), `es256`, `es384`, or `ps256`; case-insensitive. An
  unknown value is rejected by clap's own argument parser (usage exit
  `2`); the error text enumerates the accepted set.
- `--signer` — algorithm-specific signing key material. The encoding
  rules and disambiguation between "inline hex" and "file path" are
  identical to `fc issue --signer` — see §`fc issue` for the per-
  algorithm table. A single shared loader (`fc-cli/src/signing_common.rs`)
  drives both subcommands so an operator learning one learns the other.
- `--output` — path to write the delegate `.fc` envelope bytes.
- `--issued-at` — optional POSIX timestamp to stamp onto the child
  manifest's `issued` field, overriding any JSON default.
- `--dry-run` — validate the parent envelope and JSON delegation spec,
  preview the FC-0009 §Narrowing intersection of parent + child
  `delegation_constraints[]`, and print what the resulting child
  `cookie_id` and delegation depth would be, without producing a
  signed delegate envelope. Useful for CI validation, previewing
  changes, and JSON-schema drift detection.

**Dry run.** With `--dry-run`, `fc delegate` runs every check the
shipping path runs — framing, manifest schema, `--issued-at` overlay,
the FC-0007 §Delegation timing `expires` attenuation guard, and the
FC-0009 §Narrowing intersection over `delegation_constraints[]` —
then prints a human-readable summary to stdout: the parent envelope's
`cookie_id`, the child's computed `cookie_id`, the resulting
delegation depth of the envelope that would be signed, the signer
principal, the outcome of the constraint-intersection check
(whether it would succeed and whether any child entry would widen),
and any warnings. Signer material is still validated: a bad
`--signer` yields `65` (Config) even in dry-run. `--output` is
ignored when `--dry-run` is set; a stderr diagnostic naming the
ignored path is printed (not an error). The exit codes match the
non-dry-run path: `0` on success, `65` (Config) for a signer parse
failure, `64` (Framing) for a parent-envelope parse failure, a JSON
parse or schema failure, or a widening rejection (a
`delegation_constraints[]` entry that widens the parent's for the
same `(interface_id, key)` or changes the constraint kind on that
key surfaces the same Framing exit as the shipping path — the
diagnostic on stderr names the offending `(interface, key)` pair
and the widening detail).

Example:

```text
$ fc delegate --dry-run --parent parent.fc \
    --manifest delegate.json --signer 0101…0101
fc delegate: --dry-run: manifest validated
  child cookie_id        : b7c2…5a91
  delegation depth       : 2
  constraint intersection: OK — 1 interface(s), 2 key(s) total
```

**JSON delegation-spec schema.** Every field maps directly to
`fc_manifest::Manifest`, with `delegation.parent` and `delegation.depth`
supplied by the CLI from the `--parent` envelope and the JSON `depth`
field respectively. See also: FC-0019 § Delegation schema for the
wire-level formalisation consumed by third-party tooling.

```json
{
  "issuer":     { "kind": "did-web", "value": "delegate.example.com" },
  "issued":     1789430400,
  "expires":    1789516800,
  "attributes": [
    { "key":   "fc.audience",
      "value": { "kind": "string", "value": "internal-docs" } }
  ],
  "components": [],
  "depth": 1,
  "delegation_constraints": []
}
```

- `issuer.kind` is one of `did-web`, `did-key`, `spiffe`, `opaque` —
  same enumeration as `fc issue`.
- `issued` is an optional POSIX timestamp; when omitted, the process
  wall clock is used unless `--issued-at` overrides.
- `expires` is optional. When set, it is clamped against the parent
  envelope's `expires` per FC-0007 §Delegation timing — if the
  requested value is **greater than** the parent's, the CLI errors
  out with `ExitCode::Framing` rather than silently narrowing. Equal
  values are accepted (the boundary case is not widening).
- `attributes[]` populate the child manifest's `metadata` bag with the
  same value-kind vocabulary (`string`, `integer`, `boolean`,
  `bytes-hex`, `list-string`) `fc issue` uses.
- `components[]` follow the same schema as `fc issue` — `inline-hex`
  (bytes ride in the envelope's component bag; the `id` MUST equal the
  SHA-256 of `data`) or `oci` (referenced by URL).
- `depth` (required, `u32`) is the delegation depth for the child.
  Root's depth is `0`; a direct delegate of a root is `1`; each
  additional hop `+ 1`. See FC-0007 §Delegation encoding.
  `fc_issuer::issue_delegate` rejects `depth == 0` at sign time so a
  spec that stamps zero surfaces as an issuer failure (Framing).
- `delegation_constraints[]` is accepted. A non-empty set is
  intersected with the parent envelope's existing
  `delegation_constraints` map by `fc_issuer::issue_delegate` via the
  FC-0011 per-kind narrowing predicates, and any child entry that
  widens the parent's for the same `(interface_id, key)` — or that
  changes the constraint kind on that key — is rejected as
  `ExitCode::Framing` rather than silently narrowing or accepted. The
  wire shape is identical to the root `delegation_constraints[]` field
  documented under §`fc issue` (canonical
  `namespace:package/interface@version` interface id plus a list of
  typed `(key, value)` constraints, value kinds `string`, `integer`,
  `boolean`, `bytes-hex`, `list-string`). See FC-0009 §Narrowing
  constraints for the intersection algorithm, FC-0019 §Delegation
  schema for the wire-level formalisation, and FC-0019 §Layer
  semantics for the normative statement of the intersection.

Exit codes surfaced by `fc delegate`:

- `0` on success.
- `64` (Framing) when the parent envelope fails to parse, the JSON
  delegation spec is malformed, the requested `expires` exceeds the
  parent's, a `delegation_constraints[]` entry widens the parent's for
  the same `(interface_id, key)` or changes the constraint kind on
  that key (FC-0009 §Narrowing constraints; FC-0019 §Layer semantics),
  or the issuer refuses to sign (parent-cookie-id / depth invariants,
  bag-integrity, embedded-component checks).
- `65` (Config) when the signing key cannot be loaded (path not
  found, wrong length or unrecognised encoding for the selected
  algorithm, RSA modulus below 3072 bits for `ps256`, or non-hex
  characters in an inline value).
- `72` (DelegateOutput) when writing the output envelope fails (e.g.
  permission denied, disk full). Kept distinct from `71` so a shell
  wrapper can tell the two producer subcommands apart when they fail
  on the same class of transient disk error.

### `fc cache` (deferred)

The `fc cache gc / warm / stats` subcommands are aspirational and not
yet implemented. Their design is pinned below (§`fc cache`) so a
future wave can land them under a stable operator-facing surface.

### `fc revoke <subcommand>`

Operator-facing driver for the FC-0013 revocation transport. Two
subcommands ship in `fc-cli` today; they are deliberately split so
`show` is safe to run in an audit context without any risk of
touching the network or writing the cache.

#### `fc revoke poll --url <URL> --trust-store <PATH> --cache <PATH> [--timeout-secs <SECS>]`

Fetch a `.fcrev` revocation-set envelope via HTTP GET, verify it
against the configured trust store (one COSE signature from a
trusted `(Principal, PublicKey)` pair), and merge the accepted
payload into the on-disk `RevocationCache` at `--cache`. The cache
file is created if it does not exist; a first-run poll against a
fresh path is the bootstrap case.

- `--url` — the exact URL to fetch. HTTP GET is issued once per
  invocation; there is no retry loop in the CLI, so an operator
  wraps `fc revoke poll` in whatever supervision they already use.
- `--trust-store` — path to an `fc-trust-store` TOML file (see
  §Configuration `[trust]`). Every signer listed there authenticates
  the fetched envelope.
- `--cache` — path to the on-disk cache file. Format is normative
  in FC-0013 §Cache-file format: 5-byte header (`0x00 'c' 'f' 'c'
  <version>`) followed by canonical CBOR. `fc revoke poll` uses
  `RevocationCache::parse_from_bytes` / `write_to_bytes`, so a
  cache written by the CLI is byte-identical to one warm-started by
  the reference runtime.
- `--timeout-secs` — per-request HTTP timeout in seconds, default
  `10`.

Exit codes surfaced by `poll`, per the table above:

- `0` on any successful outcome (merged or no-change).
- `65` when the trust-store TOML fails to load.
- `64` for envelope framing or signature-verification failure.
- `66` for an untrusted-issuer or expired-set rejection (FC-0013
  §Freshness modes).
- `67` for HTTP transport failure or a non-2xx status.
- `68` when the on-disk cache cannot be read, parsed, or written.

#### `fc revoke show --cache <PATH>`

Read the on-disk cache at `--cache` and print a human-readable
table: one header line per issuer with `epoch`, `issued`, `expires`,
`entries=<N>`, followed by one indented row per revocation entry.
Purely local — no HTTP, no cryptographic verification (the cache is
already an authenticated artefact of the runtime that populated it,
per FC-0013 §Cache is NOT signed).

Exit codes: `0` on success; `68` when the cache file cannot be read
or parsed.

### `fc audit <subcommand>`

Read-only diagnostic driver over the persistent audit-log store
written by the `"secure-log"` sink (§Audit sinks). Both subcommands
open the store read-only, do not verify signatures, and do not
mutate anything. FC-0017 §Tail output and §Summarise output are the
normative source for the output shapes; the summary here is for
readers who land on FC-0012 first.

- `fc audit tail --source <PATH> [--follow] [--follow-interval-ms
  <MS>] [--from-segment <N>] [--to-segment <N>]` — iterate the
  source's globally-sequenced entries in ascending `seqno` order and
  print one line per event to stdout in the shape

  ```text
  [<segment>.<seq>] <kind> cookie=<12-hex> iface=<canonical>
      instance=<instance> details=<truncated>
  ```

  Entries still in the open (unsealed) segment print with a literal
  `open` segment id. `--follow` polls at `--follow-interval-ms`
  (default `500`, minimum `1`) until signalled. `--from-segment` /
  `--to-segment` bound the printed range by closed-segment id;
  open-segment entries always pass the lower bound but fail any
  finite `--to-segment`.

- `fc audit summarise --source <PATH>` — walk the same source and
  print one row per `(stream_id, segment_id)` pair in ascending
  `BTreeMap` order, each row carrying the inclusive `seq=[start..end]`
  range, the Merkle root that pins the segment, and per-kind entry
  counts. Two runs against an unchanged source produce
  byte-identical output.

`--source` is a directory-or-file path: a directory `DIR` is
interpreted as `DIR/audit.db` (matching the `sqlite:<dir>/audit.db`
layout `[observability.secure_log]` writes by default), otherwise
the path opens directly as a SQLite secure-log store. A missing
source materialises as an empty log — tail exits `0` with no output;
summarise emits only its trailing "0 segment(s) observed" line.

Exit codes:

- `0` on success — every observed entry parsed cleanly.
- `69` when the source cannot be opened, iterated, or read.
- `70` when at least one entry payload failed to decode into an
  `AuditEvent`; the run still emits every healthy entry (tail) or
  reachable segment row (summarise) before returning `70`.

The wire shapes and every detail of the output rendering are pinned
in FC-0017 §Tail output and §Summarise output. Downstream scripts and
dashboards SHALL parse FC-0017's rules, not this summary.

### `fc cache <subcommand>`

- `fc cache gc` — evict old entries.
- `fc cache warm <manifest>` — resolve and cache every reference in
  a manifest without executing verification.
- `fc cache stats` — report size, hit rate, entry count.

## Configuration

The default configuration file lives at `$XDG_CONFIG_HOME/
fortunecookie/config.toml` on Unix and the equivalent on other
platforms.

```toml
# ── Trust policy (FC-0006 § Bootstrap trust policy) ────────────────
[trust]
default_algorithm = "EdDSA"
require_signatures = 1                     # minimum count that must verify
allow_signers = [
    "did:web:auth.example.com",
    "did:web:sre.example.com",
]
signer_policies = { "did:web:sre.example.com" = "delegator" }

[trust.bootstrap]
mode = "allowlist"                         # "allowlist" or "no-admission"
allowlist_source = "file://./trust-roots.toml"

# ── Broker policy (FC-0010) ────────────────────────────────────────
[broker]
allow_dynamic_acquisition = true
max_grants_per_verification = 32

[broker.filesystem]
enabled = true
root = "/srv/fortunecookie/scratch"

[broker.http]
enabled = true
default_authority_allowlist = []
max_body_bytes = 4194304

[broker.pkcs11]
enabled = false                            # opt-in

# ── Registry (FC-0008) ─────────────────────────────────────────────
[registry]
offline_mode = false
fetch_timeout_seconds = 10
resolution_budget_seconds = 30
cache_root = "~/.cache/fortunecookie"
cache_max_bytes = 1073741824               # 1 GiB

[[registry.mirrors]]
scheme = "oci"
match = "registry.internal/*"
replace = "internal-registry.svc/*"

# ── Revocation (FC-0013) ───────────────────────────────────────────
[revocation]
mode = "strict"                            # "strict" or "permissive"
refresh_interval_seconds = 300
max_set_bytes = 33554432                   # 32 MiB
max_entries = 100000

[[revocation.authorities]]
principal = "did:web:revocations.example.com"
endpoint  = "oci://registry.example.com/fc/revocations/example.com@sha256:latest"
policy    = "trusted"                      # "trusted" or "advisory"

[[revocation.authorities]]
principal = "did:web:auth.example.com"
endpoint  = "https://revocations.example.com/latest.fcrev"
policy    = "trusted"

# ── Execution model (FC-0005) ──────────────────────────────────────
[execution]
memory_limit_bytes = 33554432              # 32 MiB per instance
invocation_cpu_ms = 100
verification_cpu_ms = 1000
concurrency = 8
failure_mode = "strict"                    # "strict" or "fail-closed"
deterministic = false

# ── Observability ──────────────────────────────────────────────────
[observability]
audit_sink = "stdout"                      # see § Audit sinks below
audit_format = "json"                      # "json", "cbor", or "json-lines"
trace_provider = "otlp"                    # or "none"

# The tamper-evident sink writes each audit event as one entry in a
# secure-log stream (see FC-0010 § Sink implementations). Only read
# when audit_sink = "secure-log".
[observability.secure_log]
store           = "sqlite:./audit.db"       # sqlite: file: or remote:URL
stream_id       = "prod-api"                # per-audience segregation
producer        = "fc-runtime@hostname"     # stamped on every entry
segment_seconds = 300                       # close a segment every N seconds
keystore        = "software"                # "software" or "pkcs11"
```

Every field has a documented default. A missing field is not an error;
the default applies. Unknown fields at the top level or within a
recognised table are errors — configurations SHALL NOT silently
ignore misspellings.

## Deterministic mode

Setting `execution.deterministic = true`:

- Fixes `ctx.now()` for the verification (already required by FC-0005
  §Phase 5) and additionally fixes the wall-clock capability's
  return value.
- Seeds `wasi:random/random` from a broker-configured seed rather
  than the system RNG.
- Rejects any grant that would materialise a capability the runtime
  cannot deterministically drive (`wasi:http` outgoing, `wasi:sockets`
  entirely).
- Serialises component execution in graph-topological order rather
  than running eligible nodes concurrently.

The mode is intended for audit replay, formal verification, and
regression testing. A production verifier SHOULD NOT enable
deterministic mode.

## Audit sinks

`observability.audit_sink` accepts:

| Value           | Backing implementation                                 | Tier            |
| --------------- | ------------------------------------------------------ | --------------- |
| `"stdout"`      | `fc_audit::StdoutSink`                                 | Ephemeral       |
| `"file"`        | `fc_audit::FileSink` (append + fsync on close)         | Durable         |
| `"secure-log"`  | `fc_audit_secure_log::SecureLogSink`                   | Tamper-evident  |
| `"discard"`     | No-op sink (development / benchmarking)                | Ephemeral       |
| `"otlp"`        | Reserved — planned OTLP exporter                       | Ephemeral       |
| `"syslog"`      | Reserved — planned syslog sink                         | Ephemeral       |

The `"secure-log"` sink is the reference implementation of the
tamper-evident tier defined in FC-0010 § Sink implementations. It
depends on the [`secure-log`](https://github.com/zacharywhitley/secure-log)
crate for the hash-chained + Merkle-sealed log, the
[`fc-audit-secure-log`](../runtime/crates/fc-audit-secure-log/) adapter
crate for the `AuditSink` binding, and the runtime's configured
keystore for checkpoint signing. Compliance-sensitive deployments
SHOULD select this sink; ephemeral tiers are appropriate for
development, tests, and low-stakes single-tenant deployments.

The `secure-log` store URL takes one of the following forms:

- `sqlite:<path>` — SQLite database file backed by `secure-log-sqlite`.
- `file:<path>` — append-only JSON-lines file (test/dev only).
- `remote:<url>` — RPC-over-HTTP to a `secure-log-rpc-server`
  endpoint (see the secure-log README for the wire contract).

`segment_seconds` bounds how much data is at risk between checkpoints;
lower values produce more checkpoint signatures but tighter forensic
windows. Runtimes SHOULD also expose `segment_max_entries` for
deployments that prefer count-based closure.

## Observability

The reference runtime emits observability data through three
channels:

- **Audit events** — the FC-0010 audit sink. Every materialised
  grant, denial, revocation, and rejection.
- **Traces** — OpenTelemetry spans for each verification phase (per
  FC-0005). Component execution appears as a child span.
- **Structured logs** — via `tracing` at `INFO` and above by default.
  Debug logs opt-in.

Audit output is authoritative: everything relevant to explaining a
decision goes there. Traces are for operational debugging.

Observability output SHALL NOT include the contents of secrets read
via `fortunecookie:secrets/read@0.1.0` or PKCS#11 key material.

## Conformance statement

Every conformant runtime SHALL publish a machine-readable **conformance
statement** describing what it supports. The reference runtime's
statement lives at `runtime/conformance.toml`:

```toml
runtime = "fortunecookie-reference"
runtime_version = "0.1.0"
target_specs = ["FC-0001", "FC-0002", "FC-0003", "FC-0004", "FC-0005",
                "FC-0006", "FC-0007", "FC-0008", "FC-0009", "FC-0010",
                "FC-0011", "FC-0012"]

[wit_pins]
"wasi:clocks/wall-clock"      = "0.2.6"
"wasi:clocks/monotonic-clock" = "0.2.6"
"wasi:random/random"          = "0.2.6"
"wasi:filesystem/types"       = "0.2.6"
"wasi:http/types"             = "0.2.0"
"wasi:http/outgoing-handler"  = "0.2.0"

[capabilities.supported]
wasi_clocks     = true
wasi_random     = true
wasi_filesystem = true
wasi_http       = true
wasi_sockets    = false
fortunecookie_pkcs11 = false
fortunecookie_oidc   = false
fortunecookie_tpm    = false

[modes]
static_instantiation  = true
dynamic_acquisition   = true
deterministic         = true
offline_registry      = true

[algorithms]
signature = ["EdDSA", "ES256"]
```

The statement is discoverable at `fc conform` from the CLI.

## Conformance test suite

`runtime/crates/fc-testing` hosts an executable conformance suite:
`fc-conformance run --against <runtime-endpoint>`. The suite ships a
corpus of `.fc` fixtures with expected outcomes and drives each
verifier through them.

Categories:

- **Framing** — malformed envelopes, invalid magic, non-canonical
  CBOR, oversized fields.
- **Signature** — invalid signature, unknown algorithm, wrong
  `external_aad`, wrong `kid`.
- **Manifest** — schema violations, cycles, unknown fields, mutable
  references.
- **Resolution** — cache miss without network, integrity failures,
  budget overruns.
- **Execution** — attribute conflicts, cycle detection, timeout,
  trap propagation.
- **Aggregation** — strict conjunction, deny short-circuit,
  challenge propagation, all-abstain.
- **Delegation** — chain verification, ancestry hash, depth limits,
  revocation cascade.
- **Grants** — attenuation monotonicity, constraint narrowing per
  interface, effective-vs-requested divergence.

A conformant runtime SHALL pass every test whose fixture is tagged
with a capability the runtime advertises. Untagged tests are
foundational and SHALL pass unconditionally.

## Security considerations

- The reference runtime is the code that will be embedded by real
  applications. Its security posture matters as much as the specs
  it implements.
- Dependency changes to `wasmtime`, `cargo-component`, or `wac` are
  reviewed as part of RFC changes (this RFC), not as routine version
  bumps.
- The `fc-cli` binary reads local trust configuration; runtimes
  SHALL restrict the permissions of the trust configuration file
  (0600 recommended).
- Deterministic mode's random-number seed material is treated as
  audit-critical.

## Open questions

- Should the CLI grow a `fc replay` subcommand that re-verifies a
  historical audit log entry in deterministic mode?
- Should the conformance suite ship as an OCI artifact so remote
  verifiers can be tested from CI?
- Is `cargo install fortunecookie-cli` or `nix run` the preferred
  distribution channel for the CLI?
- Should the reference runtime expose an in-process API for embedding
  (a `verify()` Rust function) or only a subprocess API?

## References

- FC-0001 — Architecture Overview.
- FC-0002 — Artifact Format.
- FC-0003 — Manifest Schema.
- FC-0004 — Standard WIT Interfaces.
- FC-0005 — Execution Model.
- FC-0006 — Signature and Evidence Model.
- FC-0007 — Delegation Semantics.
- FC-0008 — Component Distribution.
- FC-0009 — Capability Grant Model.
- FC-0010 — Runtime Capability Broker.
- FC-0011 — Standard Capability Vocabulary.
- FC-0013 — Revocation Transport (cache-file format consumed by `fc
  revoke poll` / `fc revoke show`).
- FC-0016 — Broker Registry Reflection (guest-visible surface over
  the same registry the reference runtime wires at start-up).
- FC-0017 — CLI Audit Subcommands (normative wire shape for `fc
  audit tail` and `fc audit summarise`).
- wasmtime — <https://docs.wasmtime.dev/>.
