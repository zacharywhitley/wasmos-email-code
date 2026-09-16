# FC-0017 — CLI Audit Subcommands

- **Status:** Draft, pending real-user validation (see [spec/README.md § RFC status designations](README.md#rfc-status-designations))
- **Version:** 0.1
- **Depends on:** FC-0006, FC-0012, FC-0013
- **Enables:** —

## Abstract

This document specifies the two operator-facing subcommands the
FortuneCookie reference CLI exposes for inspecting an on-disk audit
log:

- `fc audit tail` — stream one line per event out of a persistent
  audit-log source, mirroring the ergonomics of `tail -f`.
- `fc audit summarise` — print a per-segment summary of the same
  source, including the Merkle root that pins each closed segment.

Both subcommands operate against the persistent secure-log store the
FC-0012 § Audit sinks `"secure-log"` sink writes to. They do not
verify signatures, they do not evaluate policy, and they do not
mutate the store — they are read-only diagnostic tools intended for
operators who are already looking at a runtime that has emitted
events.

The wire shapes defined here are normative for the reference CLI:
scripts and dashboards SHALL be able to parse the output using only
the rules in § Tail output and § Summarise output, and successive
releases of `fc-cli` SHALL keep those shapes stable within the 0.1
version.

## Motivation

FC-0010 § Audit and FC-0012 § Audit sinks between them specify the
event model and the durability tier that ships with the reference
runtime; FC-0013 supplies the event kinds a revocation-aware runtime
emits. What they do not specify is how an operator, sitting at a
shell, actually looks at what a running runtime wrote. Every
production deployment of the reference runtime is going to face this
question at least once — during triage, during a compliance review,
during a customer-support ticket — and answering it with `sqlite3` on
the raw store is a poor experience: the payloads are canonical CBOR,
the segment boundaries are structural, and the Merkle roots that
matter live in a separate table from the events.

`fc audit tail` and `fc audit summarise` fill that gap. They are
narrow on purpose — no filtering DSL, no output-format switch beyond
the stable text shapes below — because the audit sink is meant to be
piped through the operator's existing tools once the shape is
predictable.

## Source discovery

Both subcommands take `--source <PATH>`. The path is interpreted as
follows:

- **If `PATH` is a directory**, the CLI opens `PATH/audit.db` as a
  SQLite secure-log store. This matches the layout `fc-audit-secure-log`
  writes when the runtime's `[observability.secure_log]` store URL is
  `sqlite:<dir>/audit.db` and the operator points `--source` at the
  containing directory rather than the file.
- **Otherwise** the CLI opens `PATH` as a SQLite file directly. This
  matches operators who point `--source` straight at
  `./audit.db` (or a copy pulled out of a container for offline
  inspection).

A missing file materialises as an empty log rather than an error — a
tail against an empty source prints nothing and exits `0`, and a
summarise against an empty source prints only its trailing "0
segment(s) observed" line. A store that exists but fails to open
(permission denied, unreadable directory, corrupted SQLite header)
surfaces as § Exit code 69.

FC-0017 does not define a `--format` flag: both subcommands emit a
single stable text shape. Future revisions MAY add machine-readable
output (JSON Lines, CBOR) under a new flag without changing the
default shape.

## Tail output

`fc audit tail` iterates the source's globally-sequenced audit
entries in ascending `seqno` order and prints exactly one line per
event to stdout. The line format is:

```text
[<segment>.<seq>] <kind> cookie=<12-hex> iface=<canonical> \
    instance=<instance> details=<truncated>
```

with fields defined as follows:

- **`<segment>`** — the closed Merkle-sealed segment id the entry
  belongs to, rendered as a decimal integer. Entries that have not
  yet been Merkle-sealed (they still live in the open segment) print
  as the literal string `open`, so an operator can immediately
  distinguish tail events that have been checkpointed from ones that
  have not.
- **`<seq>`** — the event's global sequence number in the store,
  rendered as a decimal integer. Combined with the segment id it
  uniquely identifies the entry.
- **`<kind>`** — the audit event kind, rendered via
  `fc_audit_secure_log::event_kind_wire`. Kinds are cross-referenced
  from FC-0013 § Audit-event kinds (revocation-related kinds) and
  FC-0010 § Audit (materialisation, denial, request kinds).
- **`cookie=<12-hex>`** — the first twelve lowercase hex nibbles
  (six bytes) of the event's `cookie_id`, i.e. the FC-0006 cookie
  identifier truncated at the standard log-friendly prefix. The full
  32-byte identity remains in the underlying event payload; the
  prefix is enough to correlate across a single audit stream without
  bloating each line.
- **`iface=<canonical>`** — the interface-id rendered in canonical
  `namespace:package/interface@version` form (per FC-0009 § Interface
  identity). Example: `wasi:filesystem/types@0.2.6`.
- **`instance=<instance>`** — the runtime-visible instance
  identifier the event refers to, verbatim from the payload.
- **`details=<truncated>`** — the event's `details` string,
  truncated. Truncation policy is fixed:
  - The details field is at most 60 characters (not bytes) wide.
  - If the raw value would exceed 60 characters, the CLI keeps the
    first 60 characters and appends a single U+2026 HORIZONTAL
    ELLIPSIS (`…`).
  - Any embedded `\r`, `\n`, or `\t` in the raw value is replaced
    with a single space **before** the length check, so a hostile
    payload cannot line-wrap the terminal or inject ANSI escapes via
    a naked newline.

An entry whose payload fails to decode into an `AuditEvent` prints
as:

```text
[<segment>.<seq>] <parse-error> stream=<stream> details=<truncated>
```

Tail continues past parse failures so operators still see healthy
entries after the broken one; the parse failure is reflected in the
exit code (see § Exit codes).

### `--follow` semantics

When `--follow` is passed, the CLI catches up to the current head of
the log, then polls the source every `--follow-interval-ms`
milliseconds for new events. Any events that appear are printed in
the same shape as above.

`--follow-interval-ms` defaults to 500 milliseconds. Values below 1
are clamped to 1 to prevent a busy loop. The follow loop runs until
the process is signalled — it has no timeout of its own.

Parse errors observed inside the follow loop are noted internally but
do not terminate the loop; a follow-mode invocation only returns via
signal, so the exit-code contract is unchanged by follow events
observed after the initial catch-up.

### `--from-segment` and `--to-segment` semantics

Both flags take a decimal integer and bound the printed range by
closed segment id:

- **`--from-segment <N>`** — print only entries whose closed segment
  id is `>= N`. Entries still in the open (not-yet-sealed) segment
  are treated as segment id `u64::MAX` for range purposes: they
  always pass the lower bound.
- **`--to-segment <N>`** — print only entries whose closed segment
  id is `<= N`. Open-segment entries fail this bound (since no finite
  `N` covers `u64::MAX`) and are therefore excluded.
- Neither flag set — every entry passes the filter, including open
  and closed.

The asymmetric treatment of open-segment entries is deliberate: an
operator who sets `--to-segment` is usually pinning a historical
window and does not want unsealed tail events; an operator who sets
`--from-segment` is usually resuming from a known checkpoint and
still wants to see everything past it.

## Summarise output

`fc audit summarise` walks the same source and prints one line per
`(stream_id, segment_id)` pair. The output begins with a single
header line:

```text
audit-source: <N> segment(s) observed
```

followed by one row per bucket, sorted by `(stream_id, segment_id)`
in ascending BTreeMap order for stable diffs:

```text
  stream=<name>  segment=<id>  seq=[<start>..<end>]  merkle-root=<hex>  kinds=[<kind>=<count>,...]
```

with fields defined as follows:

- **`stream=<name>`** — the secure-log stream id the segment belongs
  to (per FC-0012 `[observability.secure_log].stream_id`).
- **`segment=<id>`** — the closed segment id rendered as a decimal
  integer, or the literal `open` for entries still living in the
  open (not-yet-sealed) segment.
- **`seq=[<start>..<end>]`** — the inclusive global-sequence range
  covered by the segment: the lowest and highest `seqno` in the
  bucket, rendered as decimal integers.
- **`merkle-root=<hex>`** — the Merkle root that pins the segment,
  rendered as lowercase hex. For the open segment (which has no
  Merkle root yet) the field renders as `-`.
- **`kinds=[<kind>=<count>,...]`** — a per-kind count of the
  entries in the segment, rendered as a comma-separated list inside
  square brackets, with kinds emitted in ascending lex order.
  Entries whose payload failed to parse contribute to a
  `<parse-error>` kind so the row is still self-descriptive.

The overall summary shape is intended to be `grep`-friendly and
diffable: two runs against an unchanged source produce byte-identical
output.

## Flags

Both subcommands share `--source <PATH>` (see § Source discovery).
`fc audit tail` additionally accepts:

| Flag                       | Semantics                                                          |
| -------------------------- | ------------------------------------------------------------------ |
| `--follow`                 | After catching up, poll the source and print new events.           |
| `--follow-interval-ms <MS>` | Poll interval in milliseconds. Default `500`, minimum `1`.        |
| `--from-segment <N>`       | Only print entries whose closed segment id is `>= N`.              |
| `--to-segment <N>`         | Only print entries whose closed segment id is `<= N`.              |

`fc audit summarise` has no additional flags — the summariser walks
the entire source unconditionally.

## Exit codes

Both subcommands surface a subset of the FC-0012 § CLI exit-code
table:

| Code | Meaning                                                     |
| ---- | ----------------------------------------------------------- |
| 0    | Success — every observed entry parsed cleanly.              |
| 69   | Audit source I/O error — the source could not be opened,    |
|      | iterated, or read (`AuditSourceIo`).                        |
| 70   | Audit event parse error — at least one entry payload failed |
|      | to decode into an `AuditEvent` (`AuditParse`).              |

Exit code `69` short-circuits the run: the subcommand prints an
error to stderr and exits without further output. Exit code `70` is
reported only after the run has printed every healthy entry (tail)
or every reachable segment row (summarise), so a corrupted audit
shape does not silently drop the surrounding evidence.

`70` is only raised at the natural end of the run — a `--follow`
invocation cannot return `70` because it does not return during
normal operation; parse errors observed inside the follow loop are
noted but the process only ever exits via `69` (source vanished) or
signal.

The exit codes are pinned in the FC-0012 § CLI exit-code table; the
numeric range `69..=70` is reserved for audit inspection subcommands
by that RFC and SHALL NOT be reused for unrelated diagnostics.

## Interaction with FC-0012 § Audit sinks

`fc audit tail` and `fc audit summarise` are dual to the FC-0012
`"secure-log"` audit sink: the sink writes the entries the CLI reads.
Together they close the loop between the runtime and the operator.

Concretely:

- The runtime writes each event via
  `fc_audit_secure_log::SecureLogSink`, which serialises with
  `fc_audit::SinkFormat::Cbor` and enqueues the entry into the
  configured `secure-log` store.
- `fc audit tail` and `fc audit summarise` open the same store as a
  read path and decode each entry back through
  `fc_audit::decode_event`.

The CLI does not depend on any private detail of the sink: it uses
only the `SecureLogStore` traits (`secure_log_global_head`,
`secure_log_get`, `secure_log_segment_for_seqno`,
`secure_log_segment_get`) plus the encoded payload format. A future
runtime that writes to the same store with the same encoding will be
inspectable by the same CLI.

## Interaction with FC-0013 event kinds

The `<kind>` field surfaced by `fc audit tail` and the
`kinds=[…]` column surfaced by `fc audit summarise` both come from
`fc_audit_secure_log::event_kind_wire` applied to the decoded
`AuditEvent::kind`. The set of kinds a healthy source can produce is
therefore the union of:

- Materialisation and denial kinds emitted by the FC-0010 broker
  paths (`materialised`, `denied`, `not-authorized`, etc.).
- Revocation kinds emitted per FC-0013 § Enforcement (revocation
  hit, revocation-set expired, revocation-set fetch failure, etc.).

FC-0017 does not enumerate the kinds itself: adding a new event kind
is a runtime-crate change, and the CLI adopts new kinds automatically
via `event_kind_wire`. What FC-0017 does pin is that the wire
rendering is stable for the kinds each of those RFCs already ships
— an operator's grep for `denied` today SHALL keep matching the same
events tomorrow.

## Security considerations

- **Read-only tool.** Both subcommands open the secure-log store
  read-only and never write. An operator can safely point them at a
  live store while the runtime writes to it; the summariser's
  Merkle-root readout reflects whichever segments were closed at the
  moment of the walk.
- **Truncated `details`.** The 60-character cap plus newline/CR/tab
  scrubbing prevents a hostile payload from wrapping an operator's
  terminal or injecting ANSI escapes. Operators who need the full
  details field for forensic work SHOULD read the store directly
  with a tool that does not truncate; FC-0017 does not attempt to be
  a forensic export path.
- **Cookie-id prefix, not identity.** The 12-nibble cookie prefix is
  intended for cross-line correlation inside a single audit stream.
  It is not a cryptographic identifier — an attacker who controls a
  cookie factory can produce cookies whose first six bytes collide
  with a target cookie's prefix. Downstream tooling that needs the
  full identity SHALL read the raw event payload rather than the
  tail line.
- **Merkle roots are not verified.** `fc audit summarise` prints the
  Merkle root the store recorded for each closed segment; it does
  not re-verify the segment's contents against that root. A
  separate `fc audit verify`-shaped subcommand is anticipated in a
  future RFC.

## Open questions

- **JSON-lines output.** A `--json` (or `--format json-lines`) flag
  would let the tail feed structured pipelines directly. Deferred
  to keep the initial contract narrow; the text shape here is
  stable and diffable, which covers the operator use case FC-0017
  targets.
- **Cross-store aggregation.** Operators running many runtimes may
  want to point `fc audit summarise` at a collection of stores and
  see a single summary. Left out of 0.1: aggregation policy has to
  answer how to reconcile stream ids across sources, which is
  deployment-shaped, not spec-shaped.
- **Segment verification.** A subcommand that recomputes each
  segment's Merkle root from the persisted entries and diffs it
  against the recorded root would harden the tamper-evident tier's
  operator story. Deferred to a follow-on RFC once the reference
  runtime ships a Merkle-recomputation helper.
- **Follow-mode integrity signalling.** `--follow` currently reports
  parse errors observed after catch-up only through stderr; there
  is no exit-code channel because the loop does not exit. A future
  revision may add a `--fail-on-parse-error` flag that terminates
  the follow loop with exit `70` on the first bad payload.

## References

- FC-0006 — Signature and Evidence Model (cookie-id identity).
- FC-0010 — Runtime Capability Broker (audit event pipeline).
- FC-0012 — Reference Runtime (CLI, audit sinks, exit codes).
- FC-0013 — Revocation Transport (revocation-related event kinds).
- Reference implementation: `runtime/crates/fc-cli/src/audit.rs`.
- Audit sink adapter: `runtime/crates/fc-audit-secure-log/`.
