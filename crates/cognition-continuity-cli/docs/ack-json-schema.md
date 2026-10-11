# `cognition-continuity` — HandoffAck JSON schema

Both `cognition-continuity handoff` (source side) and
`cognition-continuity serve` (destination smoke) print a JSON
object describing the destination's HandoffAck. The shape is
identical between the two verbs — handoff prints what the
destination told it, serve prints what it just sent back — so
downstream tooling that consumes either uses the same parser.

Output is pretty-printed (multi-line) via
`serde_json::to_string_pretty`. Consumers should parse it with
a JSON parser rather than grepping.

## Activated shape

```json
{
  "ack": "activated",
  "activated_generation": 42
}
```

The destination accepted the envelope and activated at
`activated_generation` — the successor `wasm_continuity::
Generation` value the source fenced against. `handoff` exits
0; `serve` exits 0 after printing.

## Rejected shape

```json
{
  "ack": "rejected",
  "reason": "smoke-mode: no engine registered"
}
```

The destination refused the envelope. `reason` is free-text
diagnostic surface from the destination; consumers show it to
operators but MUST NOT branch on its content (the string is
not stable across releases). `handoff` exits 1; `serve` exits
0 (it printed the ack it sent, which is a normal outcome).

## Field reference

| Field                  | Type    | Presence                                                              |
|------------------------|---------|-----------------------------------------------------------------------|
| `ack`                  | string  | Always. One of `"activated"` or `"rejected"`. Discriminant.           |
| `activated_generation` | integer | When `ack = "activated"`. `u64` successor generation.                 |
| `reason`               | string  | When `ack = "rejected"`. Human-readable diagnostic.                   |

## Exit codes

`handoff`:

| Exit | Meaning                                                                        |
|------|--------------------------------------------------------------------------------|
| 0    | Ack was `activated`.                                                           |
| 1    | Ack was `rejected`; the reason is in the JSON.                                 |
| 2+   | Argv / network / envelope-parse error. No ack JSON emitted; message to stderr. |

`serve`:

| Exit | Meaning                                                                        |
|------|--------------------------------------------------------------------------------|
| 0    | One envelope received; the ack was printed.                                    |
| 1    | Bind failed / server error before an envelope arrived. No ack JSON emitted.    |
| 2+   | Argv error.                                                                    |

## Versioning

The schema is unversioned; the field surface is treated as a
promise. A breaking change (rename, removed field, changed
discriminant) will be called out in this crate's CHANGELOG and
gated behind a new CLI flag so existing gates keep working.

## Producer

`crates/cognition-continuity-cli/src/main.rs` — both
`cmd_handoff` and `cmd_serve` hand-build a `serde_json::json!`
value with the fields above and print it via
`serde_json::to_string_pretty`. The underlying enum comes from
`wasm_continuity_transport::HandoffAck`.
