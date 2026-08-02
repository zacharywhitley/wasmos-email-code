---
milestone: M50-liveliness
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M49-get-with-options
followup_milestones:
summary: |
  Full Zenoh Liveliness surface — declare-token, declare-subscriber,
  get. LivelinessToken lifetime signals aliveness on a key; subscribers
  observe alive/dead as put/delete samples. Third-tier item from
  M43 scope-audit.
---
# Milestone 50 — Liveliness

## Surface

WIT: new `resource liveliness-token { undeclare }`; three session
methods:
- `liveliness-declare-token(key-expr) -> result<liveliness-token, session-error>`
- `liveliness-declare-subscriber(key-expr) -> result<subscription, session-error>` (reuses subscription resource)
- `liveliness-get(key-expr, timeout-ms) -> result<reply-stream, session-error>`

Rust: `LivelinessTokenResource` wrapping `ZenohLivelinessToken`;
three session methods forward to
`session.liveliness().declare_token/declare_subscriber/get`.

TS: `LivelinessToken` class + three `Session.liveliness*` methods
with feature-detect.

## Usage

```ts
// On the token-holding side:
const token = await sess.livelinessDeclareToken('demo/service/alpha');
// ... token stays alive as long as the object is alive ...
await token.undeclare();

// On the observing side:
const sub = await sess.livelinessDeclareSubscriber('demo/service/*');
for await (const sample of sub) {
    console.log(`${sample.keyExpr}: ${sample.kind}`); // 'put' = alive, 'delete' = dead
}

// One-shot enumeration:
const stream = await sess.livelinessGet('demo/service/*', 2000n);
for await (const reply of stream) {
    if (reply.ok) console.log(`alive: ${reply.value.keyExpr}`);
}
```

Verification: cargo component check + npm build + regen-runtime.sh
all clean.
