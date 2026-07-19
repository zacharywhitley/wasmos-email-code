# FC-0020 — CLI Stream Ergonomics for `fc issue` and `fc delegate`

- **Status:** Draft, pending real-user validation (see [spec/README.md § RFC status designations](README.md#rfc-status-designations))
- **Version:** 0.2
- **Depends on:** FC-0012 (Reference Runtime), FC-0019 (CLI JSON Schemas)
- **Enables:** —

## Change Log

- **0.2** — Close two of v0.1's open questions:
  - Add `--manifest-cap <BYTES>` on `fc issue` and `fc delegate` to
    override the 8 MiB default stdin cap. Valid range `(0, 1 GiB]`;
    out-of-range values project onto `ExitCode::Config` (`65`). See
    § The 8 MiB payload cap.
  - Add `seen: usize` to `ManifestReadError::TooLarge` so the cap
    diagnostic names both the effective limit and the byte count the
    reader observed before bailing. See § The `ManifestReadError`
    enum.
- **0.1** — Initial draft.

## Abstract

This document formalises two operator conventions the FortuneCookie
reference CLI ships on the `--manifest` input of its producer
subcommands (`fc issue`, `fc delegate`):

- **The `-` sentinel path.** A bare `-` passed to `--manifest` reads
  the JSON payload from stdin until EOF instead of opening a file
  path. This is the standard UNIX convention every ergonomic CLI
  reaches for eventually; codifying it here means a third-party
  producer can rely on it not being renamed to `--stdin` or
  `--manifest-stdin` in a later `fc-cli` point release.
- **The 8 MiB stdin payload cap (with a `--manifest-cap` override).**
  The stdin path buffers the whole payload in memory before handing
  it to the JSON parser and refuses a payload larger than the
  effective cap. The default cap is `8 * 1024 * 1024` bytes; both
  producer subcommands accept a `--manifest-cap <BYTES>` flag that
  overrides the default within the range `(0, 1 GiB]`. The cap keeps
  a runaway producer from OOM-ing the CLI while still accommodating
  every realistic manifest the reference runtime has fixtures for.

A single `ManifestReadError` enum captures the failure modes of the
shared read step, and every variant projects onto
`ExitCode::Framing` (`64`) per the FC-0012 § CLI exit-code table.
FC-0020 introduces **no new exit codes**: the failures documented
here are all input-shape failures, which the Framing slot already
covers.

FC-0020 does not change the JSON wire shape. The schemas at
FC-0019 § Root schema and § Delegation schema are read from
whichever source (`-` or a filesystem path) `--manifest` selects;
what varies is the byte source, not the byte grammar.

## Motivation

FC-0019 fixed the JSON grammar that `fc issue` and `fc delegate`
accept. What it did not fix was **where those bytes come from**.
Today's `fc-cli` supports both a filesystem path and stdin; a
third-party runtime that intends to substitute for `fc-cli` (a
Terraform provider, a CI runner that ships its own producer binary,
an alternate-language CLI conformant to FC-0012 § Conformance
statement) needs a normative reference for the source-side
conventions so it stays interoperable with hand-authored pipelines
written for the reference CLI.

Two audiences drive the conventions:

- **Pipeline authors** are the natural constituency for stdin. A CI
  template that generates a manifest from environment variables, a
  container entrypoint that pipes `terraform show -json` into an
  issuer, and a policy compiler that emits JSON on stdout all benefit
  from a source that avoids writing a temporary file. The stdin path
  removes a class of "which tmpdir does the container have write
  access to?" bugs from the operator's workflow.
- **Operators writing manifests by hand** are best served by the
  filesystem path — an editor session survives, `--manifest ./m.json`
  is discoverable in shell history, and re-running the same command
  is deterministic. FC-0020 preserves the file path as the primary
  convention; `-` is the stream sibling, not the replacement.

The 8 MiB cap exists so that stdin's ergonomic upside does not come
with an unbounded-memory footgun. A manifest is a small document —
every field in FC-0019 is either a short string, a tagged JSON
value, or a component list bounded by the producer's own dependency
graph. The largest fixture in the reference-runtime test suite
weighs in below 64 KiB, so 8 MiB provides two orders of magnitude
of headroom for fixture-heavy or bytes-inlined manifests without
letting a stuck `cat /dev/urandom | fc issue --manifest -` pipeline
exhaust the CLI's address space.

## The `-` sentinel

The FortuneCookie CLI recognises a bare hyphen (`-`) as a sentinel
path meaning "read from stdin until EOF" on the `--manifest`
argument of both producer subcommands:

- `fc issue --manifest -` reads the JSON manifest from stdin until
  EOF. The bytes are then handed to the FC-0019 § Root schema
  parser exactly as they would be if read from a file.
- `fc delegate --manifest -` reads the JSON delegation spec from
  stdin until EOF. The bytes are then handed to the FC-0019
  § Delegation schema parser exactly as they would be if read from
  a file.

The sentinel is the literal single character `-`. It is not
`stdin`, not `/dev/stdin`, not `--stdin`; a conforming runtime
SHALL recognise `-` and MAY additionally recognise
platform-specific spellings such as `/dev/stdin` as ordinary file
paths (they will hit the filesystem read path and work by accident
on platforms that expose the fd there, but this is neither promised
nor prohibited by FC-0020).

The empty string is **not** a synonym for the sentinel: a producer
that assembles `--manifest ''` on the command line gets a
Framing-class rejection from the filesystem read, not the stdin
path. Only the bare hyphen selects stdin.

### Semantics at the argument parser

The `--manifest` argument is parsed by clap as a `PathBuf`. clap's
argument parser accepts the last occurrence when a repeated `--long`
flag is passed, so `fc issue --manifest first.json --manifest -`
will read from stdin (the second occurrence wins). A conforming
runtime MAY choose to reject a repeated `--manifest` flag as a
usage error (`ExitCode::UsageError`, `2`) instead; the reference CLI
does not, but a stricter runtime is not out of compliance for
tightening this. Producers SHOULD NOT rely on either behaviour and
SHOULD pass `--manifest` at most once.

### Non-JSON payload

The bytes read from stdin are handed to the same `serde_json` parser
that consumes the filesystem-read path. Non-JSON content — a binary
blob, a truncated fragment, a shell prompt, a UTF-16 BOM — surfaces
as `ExitCode::Framing` (`64`) with a diagnostic that names the
parser's line and column so the producer can be traced. FC-0020 does
not introduce a schema for detecting "this stream was never meant to
be a manifest"; the JSON parser's own error surface suffices.

### Example

```text
$ jq -c '.delegate' spec.json | fc delegate \
    --parent parent.fc \
    --manifest - \
    --algorithm eddsa \
    --signer ./ed25519.key \
    --output child.fc
```

## The 8 MiB payload cap

The stdin path in the reference CLI buffers the whole payload in
memory before invoking the JSON parser. Manifests are small enough
that there is no need for incremental parsing, but a memory-resident
buffer needs an upper bound so a stuck producer cannot consume an
unbounded amount of the CLI's address space.

The **default** cap is **8 MiB (`8 * 1024 * 1024` bytes)**, overridable
per invocation via the `--manifest-cap <BYTES>` flag. Rationale:

- **Manifests are small.** Every FC-0019 field is either a short
  string, a tagged JSON scalar, an interface-id string, or a
  component list bounded by the producer's dependency graph. The
  largest fixture in the reference test suite weighs in below 64
  KiB; 8 MiB is two orders of magnitude of headroom for edge cases
  (many inline-hex components, verbose attributes, large
  `delegation_constraints` sets) without letting a runaway pipeline
  exhaust address space.
- **Framing failures are cheap.** A payload that crosses the cap
  raises a diagnostic that names the cap and points at the offending
  pipeline; the operator learns why the pipeline was refused
  without spelunking through the source.
- **A tighter cap is compliant; a laxer one is not automatic.** A
  conforming runtime SHALL default the stdin payload cap to 8 MiB
  or higher. A stricter default MAY be enforced (a resource-
  constrained embedded build might sensibly refuse anything over 1
  MiB) but MUST be documented in the runtime's own help text so
  operators are not surprised.

### Behaviour when the cap is exceeded

When more than the effective cap is read from stdin the CLI surfaces
`ManifestReadError::TooLarge { limit, seen }` (see § The
`ManifestReadError` enum) which projects onto `ExitCode::Framing`
(`64`). The diagnostic names both the effective cap (`limit`) and the
byte count the reader observed before bailing (`seen`) so an operator
learns both the limit and how far past it their producer got from a
single glance at stderr.

`seen` is a **lower bound** on the producer's actual payload size,
not an exact count. The reference reader uses a `Read::take(limit +
1)` sentinel and stops as soon as the extra byte materialises, so
`seen == limit + 1` on the typical stdin path; an implementation that
consumes a larger chunk before noticing the take-limit MAY report a
higher `seen`. A conforming runtime SHALL emit a `seen` value that
is at least `limit + 1` and at most the total number of bytes the
reader actually buffered.

### Runtime-configurable cap

Both producer subcommands accept a `--manifest-cap <BYTES>` flag that
overrides the default cap for the duration of a single invocation.

- The flag accepts a plain integer number of bytes (no `K` / `Ki`
  suffix; the reference clap parse is `usize`).
- The flag applies **only** when `--manifest` is the `-` sentinel.
  When `--manifest` names a filesystem path the flag is ignored (the
  operating system already caps the file read and the downstream
  JSON parser gates the payload).
- Valid range is the half-open interval `(0, 1 GiB]`. `0` and any
  value above `1 * 1024 * 1024 * 1024` bytes are rejected as
  `ExitCode::Config` (`65`) with a diagnostic that names both the
  offending value and the accepted range. The range check runs
  up-front — before any manifest read — so an out-of-range flag
  surfaces even when the invocation happens to use a filesystem
  path, keeping the diagnostic close to the flag rather than
  deferring it to a later `-` invocation.
- A conforming runtime SHALL implement a `--manifest-cap` flag with
  the same semantics. Runtimes MAY additionally accept an
  environment-variable form (e.g. `FC_STDIN_CAP`) but MUST document
  it in `--help`; the reference CLI ships only the flag.
- A conforming runtime SHALL NOT expose a cap below the 8 MiB
  default without loud documentation in `--help`. The ceiling
  (`1 GiB`) is a sanity guardrail against typos rather than a policy
  control; runtimes needing genuine memory-limit isolation SHOULD
  wrap the CLI in a container with a memory cgroup, not tighten this
  ceiling.

## The `ManifestReadError` enum

The shared read step surfaces its failure modes through a single
enum. Each variant projects onto `ExitCode::Framing` (`64`); the
variants exist so each subcommand's error prefix can splice the
right diagnostic in with a single `writeln!`.

```text
enum ManifestReadError {
    Io          { path: String, source: io::Error },
    Stdin       (String),
    TooLarge    { limit: usize, seen: usize },
    EmptyStdin,
}
```

Semantic categories:

- **`Io { path, source }` — filesystem read failure.** The
  operator-supplied `path` value could not be read off disk (file
  not found, permission denied, mid-read I/O error). The diagnostic
  names the path verbatim so it points at exactly what the operator
  typed on the command line. Corresponds to the "PathIo" category
  in the task's original description.
- **`Stdin(msg)` — stdin read failure.** The stdin read returned an
  I/O error before EOF. Rare in practice because a closed writer
  surfaces as EOF, not as an error, but a broken pipe on the reader
  half of a `dup2()`d fd can still arrive here. Corresponds to the
  "StdinIo" category.
- **`TooLarge { limit, seen }` — payload cap exceeded.** More than
  `limit` bytes were read from stdin. The variant carries both the
  effective cap (`limit` — the default `8 * 1024 * 1024`, or the
  operator-supplied `--manifest-cap` override) and a `seen`
  byte-count estimate — the number of bytes the reader buffered
  before bailing. `seen` is a lower bound on the producer's actual
  payload size: the reference reader uses a `Read::take(limit + 1)`
  sentinel and stops as soon as the extra byte materialises, so
  `seen == limit + 1` on the typical stdin path; a reader that
  consumed a larger chunk before noticing the take-limit MAY report
  a higher value. Corresponds to the "OverCap" category.
- **`EmptyStdin` — stdin closed without producing any bytes.** The
  writer end of the pipe closed without sending anything (a broken
  producer, a `: | fc issue --manifest -` typo). Zero-byte JSON is
  not a valid manifest, so this is distinguished from the "malformed
  JSON" case both for the diagnostic (the operator sees "empty
  stdin", not a bewildering "unexpected EOF at column 0") and for
  the enum shape (a distinct variant, not a `Stdin` I/O error).
  Corresponds to the "Empty" category.

Every variant projects onto `ExitCode::Framing` (`64`). FC-0020
does not add any new exit codes; the Framing slot already covers
every input-shape failure of the read step.

A conforming runtime SHALL surface each of these four semantic
categories with distinct diagnostics — an operator SHALL be able
to tell a filesystem miss from an empty pipe from an over-cap
payload from a mid-read I/O error by reading the CLI's stderr.
The exact variant names in a conforming runtime's source code are
implementation-defined; the reference CLI's names are given
above for third-party tooling that pattern-matches on the
Rust-level enum.

## The shared `read_manifest_bytes` contract

Both producer subcommands funnel their `--manifest` read through a
single helper. Its contract is normative for a conforming runtime;
implementations MAY factor differently but MUST expose the same
observable behaviour.

Signature (reference implementation):

```text
fn read_manifest_bytes(source: &Path, cap: usize) -> Result<Vec<u8>, ManifestReadError>
```

Semantics:

1. **Stdin selection.** If `source == Path::new("-")`, the function
   reads from stdin until EOF and returns the buffered bytes,
   subject to the `cap` argument. The caller resolves `cap` from
   the `--manifest-cap` flag (or the default 8 MiB) per § The 8 MiB
   payload cap.
2. **Filesystem read.** Otherwise, the function reads the file at
   `source` and returns the file bytes verbatim. Read failures
   surface as `ManifestReadError::Io { path, source }` with `path`
   set to the display form of the operator-supplied argument. The
   `cap` argument is ignored on this branch (the OS's own file-size
   limits and the downstream JSON parser gate the payload).
3. **Byte-only return.** The function returns the raw bytes; JSON
   parsing is the caller's concern. This keeps `read_manifest_bytes`
   free of FC-0019 schema coupling and lets the same reader serve
   both subcommands (root schema on `fc issue`, delegation schema
   on `fc delegate`) without a schema-parameterised generic.
4. **Empty-stdin projection.** A stdin path that closes without
   producing any bytes surfaces as `ManifestReadError::EmptyStdin`
   — **not** `Ok(Vec::new())`. The distinction matters because a
   downstream `serde_json` call over an empty slice returns a
   parse error that does not mention stdin; the enum variant
   preserves the "the pipe was empty" signal so the caller's
   diagnostic can point at the producer half.
5. **Cap projection.** A stdin payload that exceeds the effective
   cap surfaces as `ManifestReadError::TooLarge { limit: cap, seen }`
   with `seen` being a lower bound on the observed byte count. The
   reader MAY implement the cap check with a `Read::take(cap + 1)`
   sentinel (as the reference CLI does), or with an incremental
   `read_to_end` that bails on the first byte past the cap; the
   observable behaviour is identical modulo the exact `seen` value
   (which the reader chooses per its buffering strategy).

Third-party runtimes replacing `fc-cli` SHALL provide a
semantically equivalent read step. Concretely a conforming
alternate implementation:

- MUST recognise `-` as the stdin sentinel.
- MUST cap the stdin path at 8 MiB or higher.
- MUST project the four failure modes above (`Io`, `Stdin`,
  `TooLarge`, `EmptyStdin`) onto `ExitCode::Framing` (`64`).
- MUST produce distinct operator-facing diagnostics for each
  failure mode.
- MAY factor the reader differently and MAY expose additional
  variants (e.g. a platform-specific timeout on the stdin read) so
  long as every added variant also projects onto Framing (`64`) —
  the exit-code contract is the invariant, the enum shape is not.

## Interaction with FC-0019 schemas

FC-0020 does not change the JSON wire shape validated by FC-0019.
The JSON parser sees the same bytes regardless of whether they
arrived from a filesystem path or from stdin; the FC-0019
`deny_unknown_fields` semantics, the shared sub-schemas, and the
Framing-class rejections all apply identically.

Concretely:

- FC-0019 § Root schema is what `fc issue` parses on the bytes
  returned by `read_manifest_bytes`.
- FC-0019 § Delegation schema is what `fc delegate` parses on the
  bytes returned by `read_manifest_bytes`.
- FC-0019 § Exit-code semantics — Framing (`64`) for JSON
  shape failures — is unchanged by FC-0020.

FC-0020 § The `-` sentinel and § The 8 MiB payload cap fire
**before** the JSON parser sees the bytes. An operator whose
pipeline both exceeds the cap and would have produced malformed
JSON gets the cap diagnostic (the cap check runs earlier); this is
deliberate so the more actionable failure mode wins.

## Interaction with the FC-0012 exit-code table

FC-0020 introduces no new exit codes. Every failure mode of the
read step projects onto `ExitCode::Framing` (`64`) per the FC-0012
§ CLI exit-code table. Rationale: these are input-shape failures,
which the Framing slot already covers; introducing a distinct
"stdin failure" code would fragment the operator-facing surface
without changing what a shell wrapper does about it (the wrapper
either fails fast or retries with a different input).

The distinct exit codes on the producer subcommands —
`IssueOutput` (`71`) on `fc issue`, `DelegateOutput` (`72`) on
`fc delegate`, `Config` (`65`) on signer-key loading — are
unchanged by FC-0020: they cover write and key-load failures,
not manifest-read failures.

## Conformance

A conforming runtime SHALL implement the following:

- **`-` sentinel.** SHALL recognise a bare `-` on `--manifest` as
  meaning "read from stdin until EOF" for both `fc issue` and
  `fc delegate`. SHALL NOT treat `stdin`, `/dev/stdin`, or the
  empty string as synonyms unless documented as extensions in
  `--help`.
- **8 MiB default cap.** SHALL default the stdin path cap to 8 MiB
  or higher. A stricter default MAY be enforced but MUST be
  documented in the runtime's own help text so operators are not
  surprised.
- **`--manifest-cap` override.** SHALL accept a `--manifest-cap
  <BYTES>` flag on `fc issue` and `fc delegate` that overrides the
  default cap within the range `(0, 1 GiB]`. Out-of-range values
  SHALL surface as `ExitCode::Config` (`65`) with a diagnostic that
  names both the offending value and the accepted range. The flag
  SHALL be ignored on filesystem-sourced manifests.
- **Failure projection.** SHALL project every failure of the read
  step onto `ExitCode::Framing` (`64`) with a distinct diagnostic
  for each of the four semantic categories (filesystem I/O, stdin
  I/O, cap exceeded, empty stdin).
- **JSON parity.** SHALL run the FC-0019 § Root schema and
  § Delegation schema parsers over the returned bytes without
  reference to the source (`-` or a file path).

A conforming producer (a third-party tool that constructs the
byte stream) SHALL:

- Emit UTF-8 JSON matching the FC-0019 schemas.
- Ensure the stream terminates (close the writer end of the pipe)
  once the payload is complete — an unterminated stream will hang
  the reader until the operator kills it.
- Assume 8 MiB of headroom. A producer that generates larger
  payloads SHOULD write to a temporary file and pass `--manifest
  <path>` instead of the sentinel.

FC-0020 is an **operator-convention RFC**: an alternate-language
CLI or a wrapping runtime that honours the two conventions and
the four-way error surface is conformant to FC-0020 whether or
not it also implements the FC-0012 reference-runtime CLI in
full.

## Security considerations

- **The 8 MiB cap is a resource guard, not a policy control.** It
  keeps a runaway or malicious producer from exhausting the CLI's
  address space; it does not vet the payload's contents. A payload
  that fits under the cap can still be malformed, semantically
  invalid, or forged, and the FC-0019 schema layer and the
  downstream `fc_issuer::issue` / `issue_delegate` invariants are
  the actual gatekeepers for those failure modes.
- **`-` does not authenticate the producer.** Reading from stdin
  ties the CLI's manifest source to whatever process is on the
  other end of the pipe. FC-0020 does not add any authentication
  of the producer; the signing key channel (`--signer`, see FC-0006
  § Signing and FC-0012 § `fc issue`) remains the only path that
  requires cryptographic material. An operator running a container
  entrypoint that pipes an untrusted process into `fc issue` SHOULD
  understand that they are trusting that process to author the
  manifest, exactly as they would trust an on-disk manifest file
  they had written by hand.
- **A stricter cap is not a hardening upgrade.** A conforming
  runtime that lowers the cap below 8 MiB is refusing payloads the
  reference CLI would accept — it is a compatibility narrowing, not
  a hardening measure. Runtimes that need genuine memory-limit
  isolation SHOULD wrap the CLI in a container with a memory
  cgroup, not rely on a lower `TooLarge` threshold.
- **Empty stdin is a diagnostic, not a signal.** The `EmptyStdin`
  variant exists so operators can tell an empty pipe from a
  malformed JSON payload. It is not a covert channel: a runtime
  that shells out to `fc issue` and inspects the exit code sees
  `ExitCode::Framing` (`64`) either way, and can inspect stderr for
  the specific diagnostic.

## Open questions

- **Structured stdin format.** Some operators would prefer to pipe a
  self-describing envelope (e.g. `{ "manifest": …, "signer_ref":
  … }`) rather than a bare JSON manifest. Deferred: it would couple
  FC-0020 to a key-material vocabulary that FC-0006 does not yet
  fix, and to a schema wrapper that FC-0019 explicitly excluded (see
  FC-0019 § Security considerations).
- **Additional source sentinels.** A `file:` / `stdin:` /
  `pipe:` URI-style vocabulary was considered and rejected: `-`
  is the standard UNIX convention and the cost of an extra
  spelling is a permanent parser branch and an operator-facing
  documentation burden.

## References

- FC-0006 — Signature and Evidence Model (signer key channel; the
  authenticated path that FC-0020 explicitly does not extend).
- FC-0012 — Reference Runtime (§ CLI exit-code table; § `fc issue`;
  § `fc delegate`).
- FC-0019 — CLI JSON Schemas (§ Root schema; § Delegation schema;
  § Exit-code semantics for JSON parse failures; § Forward
  compatibility).
- Reference implementation: `runtime/crates/fc-cli/src/signing_common.rs`
  (`read_manifest_bytes`, `ManifestReadError`, `STDIN_MANIFEST_CAP`,
  `STDIN_SENTINEL`); `runtime/crates/fc-cli/src/issue.rs` (`fc issue`
  read path); `runtime/crates/fc-cli/src/delegate.rs` (`fc delegate`
  read path).
