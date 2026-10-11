# Cognition Model Package (CMP) Format

Companion spec to `cognition-semantic-model-framework.md` §11-§12
(Model Package + Package Manifest). Formalizes the on-disk shape of a
`.cognition` archive so packaging, distribution, and verification
tools have a stable target — priority-queue item #1 (jointly with
`cog-language-bnf.md`) from the semantic-model framework §0.

## Status

**Shipped as of 2026-09-08; format-version 1.2 lands 2026-09-15.**
The packaging tool is `xet-wasm/crates/cognitionc/` with seven verbs:
`pack` / `verify` / `inspect` / `lock` / `unpack` / `import-hf` /
`explain`.  Each verb has structured JSON output (`--format json`)
with a committed JSON Schema + `.d.ts`.  Composition through
`wasmos-compose` (wasmos-normative `sys:compose/emit`) landed
2026-09; wasmtime-handoff continuity binary bundling landed via
`--continuity-server-binary`.  Format-version 1.2 retires wac
composition as the primary authoring form in favor of
`pipeline.plan.json` (wasmos-compose `sys:compose@1.0.0/plan-v1`);
`pipeline.wac` remains valid for load compatibility.

Sibling `cognition-cli` (also in xet-wasm) exposes the
manifest-side surface: `cognition inspect / plan / explain / lock
/ compat / canonicalize / verify / compose / pack / import
huggingface` for model manifests; `cognition pipeline validate /
graph / resolve / run --dry-run / lock` (2026-09-08 slice) +
`cognition component list / inspect / compat` (2026-09-08 slice)
for pipeline manifests + blessed component specs.

The Whisper vertical slice (§83) end-to-end shape — identifiable
directory layout, canonical manifest, deterministic content
addressing, single-file archive — is what the format targets and
what the tool builds against.

## Directory layout (unarchived)

```text
<name>.cognition/
├── cognition.toml           # canonical manifest (REQUIRED)
├── world.wit                # pipeline's WIT world (REQUIRED)
├── pipeline.plan.json       # wasmos-compose plan-v1 (REQUIRED)
│                            # (legacy CMPs may ship pipeline.wac instead)
├── pipelines/               # additional plan-v1 files (OPTIONAL)
│   ├── translate.plan.json
│   └── ...
├── components/              # vendored WASM components (OPTIONAL)
│   ├── whisper-features.wasm
│   ├── audio-decode.wasm
│   └── ...
├── models/                  # model artifact blobs (OPTIONAL)
│   ├── encoder.onnx
│   ├── decoder.onnx
│   └── config.json
├── tests/                   # test-vector fixtures (OPTIONAL)
│   ├── vectors/
│   │   ├── 001-hello-world.wav
│   │   └── 001-hello-world.expected.json
│   └── verify.toml
├── metadata/                # human-facing metadata (OPTIONAL)
│   ├── README.md
│   ├── LICENSE
│   ├── model-card.md
│   └── icon.svg
└── .cognition-lock          # resolved dep pins (OPTIONAL)
```

The composition source is a `pipeline.plan.json` file matching the
`sys:compose@1.0.0/plan-v1` shape (see wasmos'
`wit/deps/sys-compose/plan.wit`).  Components, import-bindings,
policy, and explicit exports all sit in that record.  The WIT world
declares the pipeline's public surface (imports + exports).  Wac
composition is **retired** as of format-version 1.2 (2026-09-15) —
`cognition import mediapipe extract` emits `pipeline.plan.json`
directly, and both `cognitionc plan` and `compose_pipeline_via_wasmos_with`
prefer it as the primary path.  Legacy CMPs that still ship
`pipeline.wac` load through the wac walker (see §Compatibility with
`pipeline.wac`).

**Load-bearing invariants:**

- `cognition.toml` at the archive root is REQUIRED. Its absence means
  "not a CMP" — tools that see the directory extension but no manifest
  MUST refuse to load it.
- `world.wit` is REQUIRED and MUST match `[package].world` in the
  manifest.
- Exactly one of `pipeline.plan.json` **or** `pipeline.wac` is
  REQUIRED and MUST match `[package].pipeline` in the manifest.
  New CMPs use `pipeline.plan.json`; the wac form is accepted for
  legacy consumers and is emitted by no shipping tool as of
  2026-09-16.
- `components/`, `models/`, `tests/`, `metadata/`, `pipelines/` are
  OPTIONAL and MAY be absent when unused. A pure-composition package
  (pipeline that references only registry-hosted components with no
  bundled artifacts) has just `cognition.toml` + `world.wit` +
  `pipeline.plan.json`.
- Every file referenced from `cognition.toml` MUST exist at the
  declared path. Tools MUST verify this on load and reject packages
  with dangling paths.

## Canonical manifest — `cognition.toml`

Concrete TOML schema. Sections marked REQUIRED must be present;
OPTIONAL sections MAY be absent (their fields default per the
description).

### `[package]` — REQUIRED

```toml
[package]
format = "cognition-model-package"     # REQUIRED. Literal.
format-version = "1"                    # REQUIRED. Integer major version of THIS spec.
name = "whisper-small"                  # REQUIRED. slug: [a-z0-9]([a-z0-9-]*[a-z0-9])?
namespace = "openai"                    # REQUIRED. Same slug shape as name.
version = "1.0.0"                       # REQUIRED. semver 2.0.0.
digest = "sha256:abcd…"                 # OPTIONAL on-disk; REQUIRED post-packaging.
world = "world.wit"                     # OPTIONAL. Defaults to "world.wit".
pipeline = "pipeline.plan.json"         # OPTIONAL. Defaults to "pipeline.plan.json"
                                        # for format-version >= "1.2" (retiring the
                                        # historical "pipeline.wac" default).
                                        # Tools accept either extension on load.
description = "OpenAI Whisper small."   # OPTIONAL. Free-text.
```

The `digest` field is computed AT PACKAGING TIME. It is the
sha256 of the canonical manifest TOML with the `digest` field
itself set to `None` (a content fingerprint, NOT a self-referential
hash of the archive bytes — see §Content addressing rules). It
MUST NOT be present on-disk during authoring; the packaging tool
writes it into the archived manifest before signing. Downstream
verification is a re-serialize + re-hash pass with `digest = None`.

### `[model]` — OPTIONAL

Family / variant tags for discoverability. Advisory only — no
tooling reads these for dispatch (dispatch uses the `[[capability]]`
interface TRI).

```toml
[model]
family = "whisper"          # e.g. "whisper" / "llama" / "vit"
variant = "small"            # e.g. "small" / "7b" / "base-patch16"
architecture = "encoder-decoder"  # OPTIONAL free-text
parameters = 244_000_000     # OPTIONAL integer param count
license = "MIT"              # OPTIONAL SPDX identifier
```

### `[[capability]]` — REQUIRED (at least one)

Every CMP claims to implement one or more capability interfaces.
Runtime resolution (`cognition_resolver::CapabilityResolver`) matches
requests against this list.

```toml
[[capability]]
interface = "tegmentum:cognition-audio/transcription@0.1.0"
implementation = "pipeline:transcribe"

[[capability]]
interface = "tegmentum:cognition-audio/translation@0.1.0"
implementation = "pipeline:translate"
```

- `interface` — WIT contract TRI + semver. Required.
- `implementation` — locator into the package:
  - `pipeline:<name>` — the plan-v1 composition's root component id,
    defined in `pipeline.plan.json` (primary; matches the record's
    `root` field) or in `pipelines/<name>.plan.json` (matches that
    file's `root`).  Legacy CMPs shipping `pipeline.wac` use the
    `export … as <name>;` clause of the wac source instead.
  - `component:<name>` — a component-model export (for packages that
    ship a prelinked `.wasm` per §43 rather than a source pipeline).
  - `alias:<other>` — points at another `[[capability]]` in the same
    manifest for cases where one pipeline satisfies multiple
    interfaces.

### `[dependencies]` — OPTIONAL

Registry-hosted components the pipeline references but doesn't
vendor. Empty when every referenced component sits under
`components/`.

```toml
[dependencies]
audio-decode        = "teg:preprocessor/tegmentum/audio-decode@^1"
whisper-processor   = "teg:processor/tegmentum/whisper-processor@2.1.0"
autoregressive      = "teg:processor/tegmentum/autoregressive@^1"
whisper-tokenizer   = "teg:postprocessor/openai/whisper-tokenizer@2"
```

Keys match component package names referenced from
`pipeline.plan.json` (`ComponentSpec.source = "package:<key>:<name>"`
per the plan-v1 shape).  Legacy `pipeline.wac`-shipping CMPs use
the wac `new <key>:<name> { … }` invocations for the same
matching.  Values are TRIs with version-range constraints per
`cognition-tri.md` §11 (semver caret, tilde, exact,
comma-separated ranges).

### `[[artifact]]` — OPTIONAL (repeated)

Content-addressed model / data blobs the package references by name.

The `name` is the token pipelines / components reference this artifact
by (e.g. `model["cognition:model/encoder"](features: …)` in the
wac source resolves to the `encoder` artifact plus the
`[dependencies]`-declared implementation component).

Every artifact declares its **digest** (sha256 of the raw file bytes)
and its **media-type** (IANA / vendor MIME). Where the bytes actually
live is controlled by one of two mutually-exclusive **location
schemes**:

- **path-scheme** — the bytes ride inside the `.cognition` archive at
  a relative path. Simple, self-contained; unpacking the archive
  gives you everything.
- **xet-scheme** — the bytes live in an external content-addressed
  store keyed by the artifact's sha256. The archive carries only the
  pointer; a consumer resolves it at load time. Keeps archives small
  for large models — a Llama-70B CMP is a few KB of manifest +
  tokenizer glue + pointers, not 140 GB of weights.

Exactly one of `path` or `xet` MUST be set on each entry. A CMP MAY
mix schemes across entries: ship the tiny config.json in-archive and
the multi-GB weights via xet, for example.

```toml
# path-scheme: bytes archived under models/encoder.onnx
[[artifact]]
name = "encoder"
digest = "sha256:…"                     # REQUIRED. sha256 of the raw file bytes.
media-type = "application/vnd.onnx"     # REQUIRED. IANA / vendor MIME.
path = "models/encoder.onnx"            # Location scheme: path.
size = 244_000_000                      # OPTIONAL. Bytes. Advisory.

# xet-scheme: bytes live in a CAS, referenced by pointer
[[artifact]]
name = "llama-70b-weights"
digest = "sha256:5efe09e6…"
media-type = "application/octet-stream"
xet = "xet://sha256:5efe09e6…"          # Location scheme: xet. Hex MUST match digest.
size = 140_000_000_000
```

**Xet pointer form.** The current spec understands one pointer shape:

    xet://sha256:<64 lowercase hex chars>

The hex is the same sha256 the entry's `digest` field records — it is
the artifact's identity, not a separate URL. Consumers use the
pointer to look up bytes in a Xet-compatible CAS (see
`~/git/xet-wasm/crates/cognition-store/`, `cognition-xet-cas/`). Other
digest algorithms (`blake3`, `md5`) or non-Xet schemes (`git-lfs://`,
`ipfs://`, `oras://`) would be additive extensions in a future format
version — none are supported today.

**Verification.** A packaging tool checks both schemes at pack time:

- path-scheme: read the bytes at the declared path, sha256, match
  against `digest`. Mismatch fails the pack.
- xet-scheme: parse the pointer, verify its hex matches `digest`.
  A packaging tool MAY additionally verify the pointer resolves in a
  local Xet store — this is opt-in (via
  `cognitionc pack --xet-store <path>`) so a repo without a store
  wired can still pack + ship a CMP that consumers will resolve at
  load time. If enabled and the pointer's bytes are missing from the
  store, the pack fails.

**Consumer resolution.** A consumer reading a xet-scheme artifact
implements the `ArtifactResolver` trait (see
`cognitionc::artifact::ArtifactResolver`) — one method that takes a
digest and returns bytes. Implementations bridge to whatever CAS the
runtime has (local filesystem, remote Xet hub, or a test in-memory
map).

### `[verification]` — OPTIONAL

Test-vector coverage manifest per framework spec §26-§28. Points at
the on-disk fixtures under `tests/`.

```toml
[verification]
suite = "tests/verify.toml"     # REQUIRED when [verification] present
receipts = "tests/receipts/"     # OPTIONAL. Directory for signed receipts.
```

The verification suite file itself is a TOML with `[[vector]]`
entries; that's a separately-scoped spec (semantic-model framework
§26).

## Single-file archive form — `.cognition`

For transport, the whole directory MAY be packed into a single-file
archive with the `.cognition` extension.

**Wire format:** deterministic ZIP (ZIP64 when payload > 2 GiB) with
these constraints:

1. **Deterministic ordering.** Entries sorted lexicographically by
   name. Directory entries are omitted (implied by nested paths).
2. **Fixed timestamps.** Every entry's mtime is `1980-01-01T00:00:00Z`.
   The ZIP epoch minimum; deterministic across authors + tools.
3. **No extra fields.** Extra headers, ZIP comments, and Unicode
   flag variations are stripped.
4. **Store compression only.** No DEFLATE. `.cognition` archives are
   expected to be transported over content-addressed stores (Xet,
   OCI) that do their own compression at the transport layer;
   double-compressing costs CPU without saving bytes.
5. **Archive digest** — sha256 of the whole ZIP file. Returned
   externally by the packaging tool, NOT stored inside the archive
   (that would be self-referential — the manifest can't hash bytes
   that contain itself). Consumers pin this digest via the
   lockfile (`.cognition-lock`) for content-addressed distribution
   lookups. The IN-manifest `[package].digest` is a separate
   identity — the manifest's own content digest per
   §Content addressing rules.

The `unarchived directory layout` and the `single-file archive form`
MUST round-trip: unpacking a `.cognition` archive with a
spec-compliant tool produces a directory whose repackaging (via the
same tool, same manifest) produces a byte-identical archive.

## Content addressing rules

Three distinct digests for three distinct identities. Each is
independently verifiable; conflating them was the temptation the
2026-09-01 pivot corrected.

- **`[package].digest` — manifest content digest.** sha256 of the
  canonical manifest TOML with the `digest` field itself set to
  `None` (i.e. omitted from the encoded output). Records the
  identity of the MANIFEST CONTENT — every field except the digest
  itself. Verifiable by parsing the archived manifest, zeroing
  `digest`, re-serializing with the same TOML writer, and hashing.
  NOT the archive's own hash — that would be self-referential
  (the archive contains the manifest that claims to hash it).
- **Archive digest — external.** sha256 of the whole `.cognition`
  ZIP file. Used for content-addressed distribution lookups.
  Returned by the packaging tool alongside the archive bytes;
  NOT stored inside the archive. Consumers who need the archive
  identity pin it in their lockfile via `.cognition-lock`, not
  via `[package].digest`.
- **Artifact digests** — sha256 of the raw file bytes as they sit
  on disk (no gzip/tar wrapping). Recorded per `[[artifact]]`.
  Storage-layer compression is transparent; the digest tracks the
  payload, not the encoding.
- **Pipeline digest** (informative, not on the manifest) — sha256
  of the pipeline source's UTF-8 bytes after normalization (strip
  trailing whitespace on lines; single `\n` line endings).  For
  `pipeline.plan.json` this is the raw JSON as written; for legacy
  `pipeline.wac` it's the wac source with the same normalization.
  Used by the packaging tool for content-addressed composition
  caching.  A stronger content-addressed identity for the
  composition itself is the canonical-CBOR plan digest
  `wasmos_compose::PlanV1::compute_digest`, which the compose seam
  emits alongside the composed .wasm.

## Package identity (TRI)

Every published CMP has a TRI of the form:

```text
teg:package/{namespace}/{name}@sha256:{archive-digest}
```

Or with a resolved version alias:

```text
teg:package/{namespace}/{name}@{semver}   (unresolved)
teg:package/{namespace}/{name}@sha256:…    (resolved / digest-pinned)
```

Distribution registries MUST accept both forms and MUST return the
digest-pinned form on lookup. Lockfiles record the digest-pinned
form.

## Interoperability with existing crates

| Existing crate | Role in CMP flow |
|---|---|
| `cognition-manifest` | Shipped — provides the TOML/CBOR round-trip for `cognition.toml`. `[[capability]]` / `[dependencies]` / `[[artifact]]` land on `cognition_manifest::Manifest`; `PipelineManifest` for pipeline-shaped manifests with per-edge config (§21) + stage-hints (§27). |
| `cognition-lockfile` | Shipped — `.cognition-lock` files inside a CMP use the existing lockfile format. `cognition lock` (model manifests) + `cognition pipeline lock` (pipeline manifests, 2026-09-09) exercise it. |
| `cognition-store` | Shipped — content-addressed storage of artifacts + archives. Digests match end-to-end. |
| `cognition-resolver` | Shipped — reads `[[capability]]` entries at package-load time; the `cognition explain <manifest> <capability>` CLI verb (also `--winner`) drives it. |
| `cognition-pipeline` | Shipped — pipeline compilation drives the wasmos-compose plan-v1 emit + composition path (`compose_pipeline_via_wasmos_with`, 2026-09-15 wac retirement).  `.cog` DSL retired 2026-09-01; wac composition retired 2026-09-15 in favor of `pipeline.plan.json` (see §Compatibility with `pipeline.wac`).  `cognition pipeline validate|graph|resolve|run --dry-run|lock` verbs drive the resulting `cognition_pipeline::Pipeline`. Blessed pre/post + LLM StageSpecs at `cognition_pipeline::blessed::{with_cognition_processors, with_cognition_llm_specs, with_cognition_processors_and_llm}`. |
| `cognition-cli` | Shipped — `cognition inspect / plan / explain / lock / compat / canonicalize / verify / compose / pack / import huggingface` for model manifests; `cognition pipeline *` + `cognition component *` for pipeline manifests + blessed component specs. `--json` output on every reporting verb for CI wrappers. Complementary packaging tool is `cognitionc` (pack / verify / inspect / lock / unpack / import-hf / explain — same seven verbs the §11 CMP row of the semantic-model framework spec advertises). |

## Change control

Format changes go through the same discipline as `cog-language-bnf.md`
§Change Control:

1. Additive fields (new OPTIONAL `[section]` or field) — minor bump
   on `format-version`.
2. Breaking changes (removed field, changed default, restructured
   layout) — major bump. Tools MUST accept old major versions for
   read + convert; write is at the tool's current major.
3. Wording-only changes to this spec — no format-version bump.

Tools SHALL refuse to load a CMP whose `format-version` MAJOR is
newer than what the tool implements, and SHOULD emit a diagnostic
suggesting an upgrade. Older-major CMPs load through a compatibility
converter; the converter's output is a fresh CMP at the tool's
current major with a `[migration]` metadata section noting the
source.

### Version history

- **1.2** (2026-09-15) — the primary composition source is now
  `pipeline.plan.json` (wasmos-compose `sys:compose@1.0.0/plan-v1`).
  `[package].pipeline` defaults to `"pipeline.plan.json"`.
  Wac composition is retired for new authoring; both
  `cognitionc plan <src>` and `compose_pipeline_via_wasmos_with`
  prefer `pipeline.plan.json` and only fall back to `pipeline.wac`
  when the plan.json is absent (see §Compatibility with
  `pipeline.wac`).  Format-version major stays at 1 — this is an
  additive shape change, and consumers of a 1.0/1.1 CMP that
  shipped `pipeline.wac` still load through the wac walker.
- **1.1** (2026-09-01) — `[[artifact]]` gained the `xet` location
  scheme. `path` became mutually exclusive with `xet` (previously
  it was required unconditionally). Additive change; format-version
  major stays at 1. Consumers reading a 1.0 CMP transparently
  handle 1.1 xet-scheme artifacts by resolving pointers through an
  `ArtifactResolver`. Consumers older than the change treat the
  unfamiliar `xet` field as unknown-optional and fall back to
  looking up bytes by `path`, which fails cleanly — no silent
  corruption.
- **1.0** (2026-08-30) — initial format. Path-scheme artifacts
  only, `[components]` map for wac composition, deterministic-ZIP
  archive wire form.

## Compatibility with `pipeline.wac`

CMPs authored before format-version 1.2 shipped `pipeline.wac` as
their composition source.  Both are still valid for load — the
distinction is authoring intent:

| Trait | `pipeline.plan.json` (1.2+) | `pipeline.wac` (1.0-1.1, legacy) |
|:---|:---|:---|
| Shape | `sys:compose@1.0.0/plan-v1` JSON | wac composition language |
| Default `[package].pipeline` | ✅ (as of 1.2) | ✅ (in 1.0-1.1) |
| Emitted by shipping tools | Yes — `cognition import mediapipe extract`, hand-authoring | No shipping tool emits it as of 2026-09-16 |
| Consumed by | `cognitionc plan` (passthrough) + `compose_pipeline_via_wasmos_with` (deserialize + digest resolve + spread expand) | `plan_v1::build_plan_v1_with` (`#[deprecated]` since cognitionc 0.16.0) |
| Composition seam | wasmos-compose native | wac walker → wasmos-compose |
| Removal timeline | Preferred going forward | Fallback path retained for legacy CMPs; removal is a follow-on after downstream consumers migrate |

The two forms MUST NOT coexist in a single CMP — a package ships
exactly one composition file.  A CMP that carries both is
ill-formed; tools SHOULD prefer `pipeline.plan.json` and emit a
diagnostic naming the ignored `pipeline.wac`.

## Minimal example — a pure-composition package

Smallest possible CMP: no bundled components, no bundled artifacts,
one pipeline referencing registry-hosted parts.

```text
tiny-classify.cognition/
├── cognition.toml
├── world.wit
└── pipeline.plan.json
```

`cognition.toml`:

```toml
[package]
format = "cognition-model-package"
format-version = "1"
name = "tiny-classify"
namespace = "tegmentum"
version = "0.1.0"

[[capability]]
interface = "tegmentum:cognition-vision/classify@1.0.0"
implementation = "pipeline:classify"

[dependencies]
image-decode = "teg:preprocessor/tegmentum/image-decode@^1"
resnet50     = "teg:model/microsoft/resnet-50@1.0.0"
softmax      = "teg:postprocessor/tegmentum/softmax@^1"
```

`world.wit`:

```wit
package tegmentum:tiny-classify@0.1.0;

world tiny-classify {
    import host:onnx-runtime/runtime@0.1.0;
    export cognition:classify/classify@1.0.0;
}
```

`pipeline.plan.json`:

```json
{
    "version": "1",
    "root": "classify",
    "components": [
        {
            "id": "image-decode",
            "digest": "",
            "source": "package:tegmentum:image-decode"
        },
        {
            "id": "resnet",
            "digest": "",
            "source": "package:microsoft:resnet-50"
        },
        {
            "id": "classify",
            "digest": "",
            "source": "package:tegmentum:softmax"
        }
    ],
    "bindings": [
        {
            "consumer-id": "resnet",
            "import-name": "cognition:image/decoded",
            "provider-id": "image-decode",
            "export-name": "cognition:image/decoded"
        },
        {
            "consumer-id": "classify",
            "import-name": "cognition:tensor/logits",
            "provider-id": "resnet",
            "export-name": "cognition:tensor/logits"
        }
    ],
    "secrets": [],
    "policy": {
        "determinism": "strict",
        "capabilities": [],
        "limits": {}
    },
    "linkage": "static",
    "explicit-exports": [],
    "$schema": "sys:compose@1.0.0/plan-v1"
}
```

Everything else is optional. This is the minimum shape a CMP can
take and still be a valid, resolvable, verifiable Cognition
package.  Digests are empty at authoring time; `cognitionc pack`
resolves them against the `[dependencies]` map + local `components/`
paths and re-emits the plan into the archive.  Composition
semantics per `docs/spec/cognition-package-composition.md`.

### Legacy example — same pipeline as `pipeline.wac`

For reference, the equivalent legacy CMP shipping `pipeline.wac`:

```wac
package tegmentum:tiny-classify@0.1.0;

let image_decode = new tegmentum:image-decode { };
let resnet       = new microsoft:resnet-50 {
    image: image_decode["cognition:image/decoded"],
};
let classify     = new tegmentum:softmax {
    logits: resnet["cognition:tensor/logits"],
};

export classify as cognition:classify/classify@1.0.0;
```

New CMPs SHOULD NOT ship this form; the wac walker is
`#[deprecated]` and retained for legacy compatibility only.
