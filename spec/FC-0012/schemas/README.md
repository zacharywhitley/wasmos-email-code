# FC-0012 machine-readable JSON Schema artefacts

This directory holds the JSON Schema (Draft 2020-12) mirror of the
`fc verify --trust-config <path>` TOML file consumed by `fc-cli` per
FC-0012 § `fc verify`:

- `trust-config.schema.json` — describes the top-level `[[trusted_signer]]`
  / `[[principal_resolver]]` / `[[signer]]` array shapes shipped in
  waves 22–25. Cross-references FC-0021 § Extension model (the
  arbitrary-scheme surface on the principal side) and FC-0022 §
  Inline-key deprecation timeline (the `key_ref` migration target and
  the `pkcs11-x509` cert-fetcher shape).

## What this file is for

Operators write `--trust-config` TOML by hand or via automation. The
file feeds two loaders in the shipped runtime:

1. `fc-trust-store` (`runtime/crates/fc-trust-store/`) parses the
   `[[signer]]` array into `(Principal, PublicKey)` entries handed to
   `fc_verify::VerifierBuilder::trusted_signer_key`.
2. `fc-cli::trust_config_resolver` (`runtime/crates/fc-cli/src/
   trust_config_resolver.rs`) parses the `[[principal_resolver]]` array
   into a `PrincipalResolverRegistry` threaded through
   `VerifierBuilder::with_principal_resolver_registry`.

Both loaders live in Rust. A JSON Schema artefact lets IDE plugins,
CI validators, and third-party trust-config builders check syntax
without depending on `fc-cli`'s TOML parser — the same reason FC-0019
ships JSON Schemas for the `fc issue` / `fc delegate` manifest
surfaces.

## TOML-as-JSON convention

The schema is written against the **JSON** projection of a TOML file.
Operators (and their tooling) convert TOML to JSON first — via
`toml2json`, `taplo`, `dasel`, an editor extension, or an in-process
helper — and then validate the resulting JSON against
`trust-config.schema.json`. TOML's `[[array_of_tables]]` blocks
project to JSON arrays of objects; TOML's inline `{ key = value, ... }`
tables project to JSON objects. The scheme string patterns and the
`additionalProperties: false` guards apply identically to both
projections.

TOML-native linting (`taplo check`, `taplo lsp`) is complementary — it
catches syntactic errors (unterminated strings, trailing commas) that
JSON Schema cannot see. Operators SHOULD run both when authoring
trust-config files: `taplo` for TOML surface issues, JSON Schema for
semantic shape issues.

## Normative status

FC-0012 § `fc verify` (the `--trust-config` flag), FC-0021 § Extension
model (arbitrary scheme strings), and FC-0022 § Inline-key deprecation
timeline (the `key_ref` migration target) are the authoritative
sources for the trust-config wire shape. This file is a **best-effort
machine-readable mirror** of that prose plus the shipped
`fc-trust-store` / `fc-cli::trust_config_resolver` Rust loaders. If
the schema diverges from the RFC prose or the shipped loaders, the
RFC prose plus the loaders win and the schema is updated to match.
Third-party tooling that pins to this file SHOULD track the
`trust-config.schema.json`'s change log alongside the RFCs.

Some rejection rules live in the CLI or the Rust loader rather than
in the JSON Schema — the pkcs11-x509 trust-anchor PEM parse, the
per-algorithm public-key length check on `[[signer]]`, the RSA
modulus width floor at 3072 bits, and the `RegistryError::UnknownScheme`
diagnostic when a scheme names no registered resolver. A producer
that only validates against this schema gets the JSON-shape guarantees
but still needs to run `fc verify --trust-config` (or a conformant
substitute) to catch the load-time rejections.

## How to consume

### toml2json + `ajv` (JavaScript / TypeScript)

```bash
npm install --save-dev @iarna/toml ajv
```

```js
import fs from "node:fs";
import TOML from "@iarna/toml";
import Ajv from "ajv";
import schema from "./trust-config.schema.json" assert { type: "json" };

const toml = fs.readFileSync("trust-config.toml", "utf8");
const doc = TOML.parse(toml);

const ajv = new Ajv({ allErrors: true, strict: false });
const validate = ajv.compile(schema);
if (!validate(doc)) {
  for (const err of validate.errors ?? []) {
    console.error(`${err.instancePath}: ${err.message}`);
  }
  process.exit(1);
}
```

### `tomllib` + `jsonschema` (Python)

Python 3.11+ ships `tomllib` in the standard library; earlier versions
use `pip install tomli`.

```bash
pip install jsonschema
```

```python
import json
import sys
import tomllib
from pathlib import Path
from jsonschema import Draft202012Validator

here = Path(__file__).parent
schema = json.loads((here / "trust-config.schema.json").read_text())
with open("trust-config.toml", "rb") as fh:
    doc = tomllib.load(fh)

validator = Draft202012Validator(schema)
errors = list(validator.iter_errors(doc))
if errors:
    for err in errors:
        print(f"{'/'.join(map(str, err.absolute_path))}: {err.message}")
    sys.exit(1)
```

### `toml2json` command-line pipeline

```bash
toml2json trust-config.toml \
  | ajv validate -s trust-config.schema.json -d /dev/stdin
```

or, if `dasel` is installed:

```bash
dasel -r toml -w json --file trust-config.toml \
  | jsonschema -i /dev/stdin trust-config.schema.json
```

### VS Code editor extensions

The [Even Better TOML](https://marketplace.visualstudio.com/items?itemName=tamasfe.even-better-toml)
extension supports JSON Schema validation over TOML files via a
`schemas` mapping in the user's settings, keyed on file glob:

```jsonc
{
  "evenBetterToml.schema.associations": {
    "trust-config.toml": "file:///path/to/spec/FC-0012/schemas/trust-config.schema.json"
  }
}
```

The extension applies the schema in-place so operator edits surface
warnings as they type. Any editor with a JSON Schema client
(IntelliJ, Neovim + `taplo` LSP, Zed) accepts a similar configuration.

### `taplo` (TOML-native)

`taplo` reads Draft 2020-12 JSON Schemas natively — no `toml2json`
step needed:

```bash
taplo check --schema file://$PWD/spec/FC-0012/schemas/trust-config.schema.json \
  trust-config.toml
```

`taplo lsp` picks up the schema for editors wired through its LSP.
This is the recommended workflow for operators who already run
`taplo` for TOML linting.

### Rust (`jsonschema` crate)

```rust
use jsonschema::JSONSchema;
use serde_json::Value;

let schema: Value = serde_json::from_str(include_str!("trust-config.schema.json"))?;
let compiled = JSONSchema::options().compile(&schema)?;

let toml_text = std::fs::read_to_string("trust-config.toml")?;
let doc: Value = toml::from_str::<toml::Value>(&toml_text)?
    .try_into()?;
compiled.validate(&doc).map_err(|errs| {
    for err in errs {
        eprintln!("{err}");
    }
    "trust-config failed JSON Schema"
})?;
```

## Layout of `$defs`

Sub-schemas live in `trust-config.schema.json#/$defs/…`:

| Name                 | Purpose                                                          |
| -------------------- | ---------------------------------------------------------------- |
| `scheme`             | Scheme string pattern (same as FC-0019 v0.2 § `issuer.kind`).    |
| `hex-string`         | Lower-case hex character-set guard.                              |
| `algorithm`          | Four FC-0006 registered spellings (`EdDSA` / `ES256` / `ES384` / `PS256`). |
| `key-ref`            | Resolver-backed public-key reference (FC-0022 § Inline-key deprecation timeline). |
| `trusted-signer`     | FC-0022 § migration-guidance flat `type` / `value` shape.        |
| `principal-resolver` | Wave-23/24 `[[principal_resolver]]` block with `type` discriminator. |
| `cert-fetcher`       | `pkcs11-x509` cert-fetcher variants (`stub` / `process` / `wasm-component`). |
| `did-web-transport`  | `did-web` transport variants (`stub` / `blocking-https`).        |
| `signer`             | Wave-22/23 `[[signer]]` block with `principal` sub-table.        |

Every typed sub-schema uses `additionalProperties: false` so unknown
fields fail closed — matching the shipped Rust loaders'
`#[serde(deny_unknown_fields)]`-equivalent posture.

## Scheme-shape pattern

The `#/$defs/scheme` pattern

```text
^[a-z][a-z0-9+.-]*(?::[a-z0-9+.-]*)?$
```

is the same one FC-0019 v0.2 pins on `issuer.kind` (see FC-0019 §
Scheme-shape pattern on `issuer.kind`). It admits the four FC-0006
default kebab spellings (`did-web`, `did-key`, `spiffe`, `opaque`) as
well as their canonical FC-0021 colon spellings (`did:web`,
`did:key`), the wave-23 `pkcs11` scheme (FC-0022 § pkcs11: scheme
conventions), and third-party schemes an embedder registers against
its `PrincipalResolverRegistry` (`corp:employee-id`, `url`, etc.). It
rejects uppercase, whitespace, and other unstructured input.

The pattern pins the shape only. The runtime additionally rejects a
scheme no resolver in the `PrincipalResolverRegistry` owns as
`RegistryError::UnknownScheme` (FC-0021 § Conformance) — a validator
that pins to this schema still needs to run `fc verify` for the
end-to-end admission check.

## Smoke fixtures

### Positive: FC-0022 § Inline-key deprecation timeline

The two migration-guidance blocks in FC-0022 § Inline-key deprecation
timeline convert to JSON that validates. The inline-key form:

```json
{
  "trusted_signer": [
    {
      "type": "did:web",
      "value": "auth.example.com",
      "key": "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
    }
  ]
}
```

The pkcs11 form (no inline key material — the resolver fetches the
cert):

```json
{
  "trusted_signer": [
    { "type": "pkcs11", "value": "pkcs11:object=my-signer-cert" }
  ]
}
```

### Positive: wave-24 `[[principal_resolver]]` fixtures

Each of the wave-24 test fixtures in `runtime/crates/fc-cli/tests/
trust_config_resolver.rs` converts to JSON that validates. A minimal
`pkcs11-x509` block with a stub fetcher:

```json
{
  "principal_resolver": [
    {
      "scheme": "pkcs11",
      "type": "pkcs11-x509",
      "trust_anchors": ["/etc/fc/root-ca.pem"],
      "cert_fetcher": { "type": "stub" }
    }
  ]
}
```

A `did:web` resolver with the `blocking-https` transport:

```json
{
  "principal_resolver": [
    {
      "scheme": "did:web",
      "type": "did-web",
      "transport": {
        "type": "blocking-https",
        "user_agent": "fc/0.1",
        "timeout_ms": 5000
      }
    }
  ]
}
```

The `did:key` and `spiffe` fixtures carry no additional fields and
validate on the two-key `{ scheme, type }` shape.

### Positive: wave-24 `[[signer]]` fixtures

The wave-22/23 `fc-trust-store` shape with the kebab-alias `did-web`
principal and an inline EdDSA key:

```json
{
  "signer": [
    {
      "principal": { "type": "did-web", "value": "auth.example.com" },
      "algorithm": "EdDSA",
      "key": "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
    }
  ]
}
```

The wave-23 `key_ref` migration target:

```json
{
  "signer": [
    {
      "label": "hsm.example.com",
      "principal": { "type": "did-web", "value": "hsm.example.com" },
      "algorithm": "ES256",
      "key_ref": { "type": "pkcs11", "value": "pkcs11:object=hsm-signer-1;type=public" }
    }
  ]
}
```

### Negative: rejected shapes

The schema rejects (one negative per typed sub-schema, matching
FC-0019's smoke-suite convention):

- An uppercase `type` on `[[trusted_signer]]` (bad scheme pattern).
- A `[[principal_resolver]]` `type = "not-a-real-kind"` (unknown
  discriminator; the `oneOf` on `principal-resolver` narrows to the
  four supported kinds).
- A `pkcs11-x509` `[[principal_resolver]]` block with no
  `trust_anchors` (required field missing — matches the wave-24
  loader's `Pkcs11MissingTrustAnchors` diagnostic).
- A `[[signer]]` row that mixes `key` and `key_ref` (mutual-exclusion
  guard on the `signer` `oneOf`).
- A `did-web` `[[principal_resolver]]` block with no `transport`
  sub-table (required field missing).
- An unknown top-level field (`additionalProperties: false` on the
  root object).

## Smoke test in the reference workspace

A Rust smoke test lives at
`runtime/crates/fc-cli/tests/trust_config_schema_smoke.rs`. It loads
`trust-config.schema.json` from this directory, compiles it once with
the [`jsonschema`](https://crates.io/crates/jsonschema) crate under
Draft 2020-12 (FC-0012's schema is self-contained, so no
`referencing::Registry` is needed), and drives a handful of
trust-config TOML fixtures through the validator. Each fixture is
parsed with the `toml` crate and projected to a `serde_json::Value`
via `serde_json::to_value(&toml::Value)` — the TOML-as-JSON
projection this README documents — before validation.

The positive fixtures mirror the wave-24 `[[principal_resolver]]`
shapes exercised by `tests/trust_config_resolver.rs` (one for each of
the four resolver kinds — `pkcs11-x509`, `did-web`, `did-key`,
`spiffe`) plus two `[[trusted_signer]]` migration shapes from FC-0022
(an inline-`key` block and a `key_ref` block). Every positive fixture
MUST validate.

The negative fixtures mirror the "Negative: rejected shapes" list
above one-for-one: an uppercase `type` on `[[trusted_signer]]`, an
unknown `[[principal_resolver]]` `type`, a `pkcs11-x509` block with no
`trust_anchors`, a `[[trusted_signer]]` row that mixes `key` and
`key_ref`, and a `did-web` `[[principal_resolver]]` with no
`transport`. Every negative fixture MUST fail. A future edit that
weakens the schema — deleting a `required`, loosening `oneOf`,
dropping the scheme pattern, etc. — trips one of the negative asserts;
an edit that lets the shipped `fc-cli` parser accept a shape the
schema rejects (or vice versa) trips this suite alongside the parser
tests in `runtime/crates/fc-cli/tests/trust_config_resolver.rs`.

Follows the wave-18 FC-0019 `json_schema_smoke.rs` / FC-0002
`cddl_smoke.rs` pattern. When the trust-config schema evolves, update
the inline positive / negative TOML constants at the top of the smoke
test to match — the positive ones should still mirror
`tests/trust_config_resolver.rs` so parser and schema drift show up as
paired failures rather than one silently drifting away from the other.

## Cross-references

- **FC-0012 § `fc verify`** — the CLI flag that consumes this file.
- **FC-0021 § Extension model** — the RFC that pins the
  `PrincipalResolverRegistry` interface `[[principal_resolver]]`
  entries populate and the arbitrary-scheme surface on the
  `principal.type` / `trusted_signer.type` fields.
- **FC-0021 § Trust configuration** — the two invariants pinned at the
  RFC level: per-scheme selector on every trust-store row, and the
  `key_ref` shape for resolver-backed rows.
- **FC-0022 § pkcs11: URI syntax** — the RFC-7512 subset the
  `pkcs11` scheme accepts.
- **FC-0022 § Inline-key deprecation timeline** — the migration
  guidance from inline `key = "<hex>"` to `key_ref = { type = "pkcs11",
  value = "pkcs11:object=..." }` this schema mirrors on the JSON path.
- **FC-0019 § Scheme-shape pattern on `issuer.kind`** — the shared
  pattern the `scheme` sub-schema reuses so a scheme string that
  validates against `fc issue` / `fc delegate` also validates against
  `fc verify --trust-config`.
