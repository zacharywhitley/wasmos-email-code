# FC-0012 — Reference Runtime

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** FC-0002, FC-0004, FC-0005, FC-0006, FC-0007, FC-0008,
  FC-0009, FC-0010, FC-0011
- **Enables:** —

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

### `fc verify <artifact> [--audience <name>] [--json] [--abstain-as <policy>] [--challenge-as <policy>]`

Verify a `.fc` artifact against the configured trust policy.

**Default exit codes.** Each decision outcome maps to a distinct exit
code so shell pipelines can act on them without parsing output:

| Code | Meaning                                                        |
| ---- | -------------------------------------------------------------- |
| 0    | Decision `allow`.                                              |
| 1    | Decision `deny`.                                               |
| 2    | Decision `abstain` (inconclusive).                             |
| 3    | Decision `challenge` (evidence requested).                     |
| 64   | Framing, signature, manifest, or resolution error (FC-0005).   |
| 65   | Configuration or trust-policy loading failed.                  |
| 66   | Revocation error (FC-0013 §Freshness modes).                   |
| 69   | audit-source-io — audit source file/directory could not be opened. |
| 70   | audit-parse — audit event failed to parse.                     |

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
  64|65|66) echo "verifier error" ;;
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

`decision` is always the underlying outcome. `mapped_decision` is
present only when `--abstain-as` or `--challenge-as` remapped the
exit code; it names the outcome the exit code corresponds to.

### `fc inspect <artifact>`

Human-readable dump of the artifact: manifest, signer table, resolved
component ids, imports, expiry. Does **not** verify. Useful for
debugging.

### `fc issue --manifest <path> --key <key-ref> [--out <path>]`

Assemble a fresh `.fc` artifact from a manifest description
(JSON/TOML) plus a signing-key reference. Emits the canonical CBOR
envelope on stdout or the specified path.

### `fc delegate <parent.fc> --descriptor <descriptor.json> --key <key-ref>`

Issue a delegate cookie against `parent.fc`, following the pipeline
in FC-0007 §Component-driven issuance. Emits the child envelope.

### `fc revoke <cookie-id> [--reason <text>] [--registry <registry-ref>]`

Append a revocation entry for `<cookie-id>` to a fresh revocation set
per FC-0013 and publish it to the configured revocation registry. The
CLI signs the set with the configured revocation-authority key.

### `fc revocation <subcommand>`

Manage the local revocation cache and revocation-set files (FC-0013).

- `fc revocation fetch [--issuer <principal>]` — pull the current
  revocation set for one or every configured revocation authority
  and update the local cache. Exits 66 if a fetch fails in
  strict-revocation mode, 0 otherwise.
- `fc revocation list [--issuer <principal>] [--json]` — dump the
  current revocation cache. Useful in support tooling.
- `fc revocation inspect <path>.fcrev` — human-readable dump of a
  revocation-set file, including signer(s), epoch, expiry, and
  entries.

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
"wasi:clocks/wall-clock"      = "0.2.3"
"wasi:clocks/monotonic-clock" = "0.2.3"
"wasi:random/random"          = "0.2.3"
"wasi:filesystem/types"       = "0.2.3"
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
- wasmtime — <https://docs.wasmtime.dev/>.
