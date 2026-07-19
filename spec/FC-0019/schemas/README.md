# FC-0019 machine-readable JSON Schema artefacts

This directory contains JSON Schema (Draft 2020-12) artefacts for the two
FortuneCookie CLI manifest surfaces pinned by FC-0019:

- `fc-issue-manifest.schema.json` — schema for the `--manifest` input of
  `fc issue`, matching FC-0019 § Root schema.
- `fc-delegate-manifest.schema.json` — schema for the `--manifest` input
  of `fc delegate`, matching FC-0019 § Delegation schema.
- `definitions.schema.json` — shared sub-schemas (issuer, attribute,
  component, constraint, delegation-constraints, etc.) referenced by the
  two top-level files via `$ref`. Matches FC-0019 § Shared sub-schemas.

## Normative status

FC-0019 prose is the authoritative source of the manifest wire shape.
These files are a **best-effort machine-readable mirror** of that prose,
intended to be normative in the sense that they MUST match FC-0019
prose. If the schemas diverge from FC-0019 prose, **FC-0019 prose wins**
and the schema files should be updated to match. Third-party tooling
that pins to these files SHOULD track FC-0019's change log.

Some rejection rules are enforced at the CLI boundary rather than by
the JSON Schema — e.g. duplicate attribute keys, duplicate interfaces
within `delegation_constraints[]`, `inline-hex` id / SHA-256 mismatch,
and the `delegation_constraints[]` intersection / widening test on
`fc delegate`. A producer that only validates against these schemas
gets the JSON-shape guarantees but still needs to run `fc issue` or
`fc delegate` (or a conformant substitute) to catch the Framing-class
rejections FC-0019 § Exit-code semantics enumerates.

## How to consume

### ajv (JavaScript / TypeScript)

```bash
npm install --save-dev ajv
```

```js
import Ajv from "ajv";
import definitions from "./definitions.schema.json" assert { type: "json" };
import root from "./fc-issue-manifest.schema.json" assert { type: "json" };
import delegate from "./fc-delegate-manifest.schema.json" assert { type: "json" };

const ajv = new Ajv({ allErrors: true, strict: false });
ajv.addSchema(definitions);
const validateRoot = ajv.compile(root);
const validateDelegate = ajv.compile(delegate);
```

Ajv resolves `definitions.schema.json#/$defs/…` `$ref`s against the
`$id` on each file, so registering `definitions.schema.json` under its
canonical `$id` (as `addSchema` does) is sufficient.

### jsonschema (Python)

```bash
pip install jsonschema referencing
```

```python
import json
from pathlib import Path
from jsonschema import Draft202012Validator
from referencing import Registry, Resource

here = Path(__file__).parent
definitions = json.loads((here / "definitions.schema.json").read_text())
root = json.loads((here / "fc-issue-manifest.schema.json").read_text())

registry = Registry().with_resource(
    "definitions.schema.json",
    Resource.from_contents(definitions),
)
Draft202012Validator(root, registry=registry).validate(manifest)
```

### cue

```bash
cue import jsonschema:./definitions.schema.json -p fc0019
cue import jsonschema:./fc-issue-manifest.schema.json -p fc0019
cue import jsonschema:./fc-delegate-manifest.schema.json -p fc0019
```

CUE reads the Draft 2020-12 `$id` / `$ref` graph and produces one CUE
package covering the whole schema graph.

### Rust (`jsonschema` crate)

```rust
use jsonschema::JSONSchema;
use serde_json::Value;

let definitions: Value = serde_json::from_str(include_str!("definitions.schema.json"))?;
let root: Value = serde_json::from_str(include_str!("fc-issue-manifest.schema.json"))?;
let compiled = JSONSchema::options()
    .with_document("definitions.schema.json".into(), definitions)
    .compile(&root)?;
compiled.validate(&manifest)?;
```

## Layout of `$defs`

Sub-schemas live in `definitions.schema.json#/$defs/…`:

| Name                    | Purpose                                                        |
| ----------------------- | -------------------------------------------------------------- |
| `issuer`                | Signer identity (FC-0006 principal); `kind` accepts any scheme string admitted by the FC-0019 v0.2 scheme-shape pattern (see § Scheme-shape pattern on `issuer.kind` below). |
| `attribute-value`       | Typed value on an attributes[] entry.                          |
| `attribute`             | One (key, value) attribute entry.                              |
| `interface-id`          | Canonical `namespace:package/interface@version` string.        |
| `constraint-value`      | Typed value on a constraint (same five kinds as attributes).   |
| `constraint`            | One (key, value) narrowing constraint.                         |
| `interface-constraints` | Per-interface bundle of narrowing constraints.                 |
| `delegation-constraints`| Top-level delegation_constraints[] vector.                     |
| `component-source`      | Discriminator-style oneOf on `kind` (inline-hex \| oci).       |
| `component`             | One entry in components[].                                     |

Every typed sub-schema uses `additionalProperties: false` so unknown
fields fail closed, matching FC-0019 § Forward compatibility.

## Scheme-shape pattern on `issuer.kind`

FC-0019 v0.2 (matched here) opens `issuer.kind` to arbitrary scheme
strings admitted by

```text
^[a-z][a-z0-9+.-]*(?::[a-z0-9+.-]*)?$
```

This pattern mirrors the wave-24 `fc-trust-store` TOML surface pinned
by FC-0021 § Extension model. The four FC-0006 default kebab
spellings (`did-web`, `did-key`, `spiffe`, `opaque`) continue to
validate verbatim, so trust-configs authored against the FC-0019 v0.1
enum load unchanged. Third-party schemes registered against the
runtime's `PrincipalResolverRegistry` — for example
`corp:employee-id` from FC-0021 § Concrete examples § Registering
a custom scheme, or `pkcs11` from FC-0022 — validate on the JSON
path as well as the TOML path.

The JSON Schema pins the shape only; the CLI additionally rejects a
`kind` whose scheme no resolver in the registry owns per FC-0021
§ Conformance (`RegistryError::UnknownScheme`, Framing).

The same RFC 3986 scheme-shape pattern is reused by the sibling
operator-facing schema
[`spec/FC-0012/schemas/trust-config.schema.json`](../../FC-0012/schemas/trust-config.schema.json),
which formalises the `fc verify --trust-config <path>` TOML surface
(the `[[signer]].principal.type`, `[[trusted_signer]].type`,
`[[principal_resolver]].scheme`, and `key_ref.type` fields all share
the pattern under that schema's `#/$defs/scheme`). The FC-0019
manifest surface and the FC-0012 trust-config surface are
independent wire shapes; the shared pattern is the only coupling.
A third-party validator that covers both surfaces MAY reuse one
regex across them. FC-0019 does not depend on the sibling file at
wire level, but tooling that ships both surfaces SHOULD track the
FC-0012 schema change log alongside this one.

## CI smoke test

A Rust smoke test lives at
`runtime/crates/fc-cli/tests/json_schema_smoke.rs`. It compiles
`fc-issue-manifest.schema.json` and `fc-delegate-manifest.schema.json`
with the [`jsonschema`](https://crates.io/crates/jsonschema) crate
(pre-registering `definitions.schema.json` in a
`referencing::Registry` under its canonical `$id` so `$ref`s resolve
offline) and runs a handful of manifest fixtures through each
validator: a minimal well-formed case, a `delegation_constraints[]`-
populated case, a widening-style constraint case (shape-valid; the
semantic reject lives in `fc delegate`, not the JSON Schema), and a
malformed case with an unknown top-level field. The well-formed
cases MUST validate; the malformed one MUST fail. The minimal
well-formed case is **also** fed to `fc issue` / `fc delegate` via
subprocess on the `--manifest -` stdin path, and the resulting
envelope is asserted to round-trip through
`fc_artifact::Envelope::parse` — so both the JSON Schema and the
Rust CLI parser agree on the same fixture. A future edit that lets
either side drift trips the test.

When the JSON Schemas evolve, update the inline `ISSUE_*` /
`DELEGATE_*` fixtures at the top of the smoke test to match: the
minimal fixture should stay minimal (one attribute, no components),
the `delegation_constraints` fixture should reflect the current
canonical interface-id + constraint shape, and the malformed fixture
should still trip whichever rule the schema pins (today: `additional
Properties: false` on the root). Ownership rules for the fc-cli test
tree are documented under `runtime/crates/fc-cli/tests/`.

## Smoke fixture

The following JSON validates against `fc-issue-manifest.schema.json`
(matches the FC-0019 § Root schema example):

```json
{
  "issuer":  { "kind": "did-web", "value": "auth.example.com" },
  "issued":  1789430400,
  "expires": 1789516800,
  "attributes": [
    { "key":   "fc.audience",
      "value": { "kind": "string", "value": "internal-docs" } }
  ],
  "components": [
    { "id":     "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20",
      "name":   "policy",
      "role":   "verify",
      "source": { "kind": "oci", "ref": "oci://registry/example:1.0" } }
  ],
  "delegation": null,
  "constraints": [],
  "delegation_constraints": [
    {
      "interface": "wasi:filesystem/types@0.2.3",
      "constraints": [
        { "key":   "root",
          "value": { "kind": "string", "value": "/allowed" } }
      ]
    }
  ]
}
```

The following JSON validates against `fc-delegate-manifest.schema.json`
(matches the FC-0019 § Delegation schema example):

```json
{
  "issuer":  { "kind": "did-web", "value": "delegate.example.com" },
  "issued":  1789430400,
  "expires": 1789516800,
  "attributes": [
    { "key":   "fc.audience",
      "value": { "kind": "string", "value": "internal-docs" } }
  ],
  "components": [],
  "depth": 1,
  "delegation_constraints": [
    {
      "interface": "wasi:filesystem/types@0.2.3",
      "constraints": [
        { "key":   "operations",
          "value": { "kind": "list-string", "value": ["read"] } }
      ]
    }
  ]
}
```
