# broker-http-cookie

A companion to [`examples/broker-cookie`](../broker-cookie/) that
exercises `fc-broker-http`'s core surface: taking an
[`fc_broker::EffectiveGrant`] and materialising it into a
[`fc_broker_http::RestrictedOutgoingHandler`] that enforces the four
FC-0011 HTTP gates (authority allowlist, method allowlist, path prefix,
max-body-bytes) on every outbound request before the caller-supplied
transport ever runs.

```
ManifestBuilder ──► Ed25519Signer ──► fc_issuer::issue ──► .fc bytes
                                                                │
                                                                ▼
                            fc_verify::Verifier (trusted_signer_key)
                                                                │
                                                                ▼
                   EffectiveGrant { wasi:http/types@0.2.3 }
                                                                │
                                                                ▼
              RestrictedOutgoingHandler::materialise(&grant, NOW)
                                                                │
                                                                ▼
   handler.send_request(GET api.example.com/v1/status)   → 200 OK
   handler.send_request(GET evil.example.com/...)        → AuthorityBlocked
   handler.send_request(POST api.example.com/...)        → MethodBlocked
   handler.send_request(GET api.example.com/... 5-byte body, cap=4)
                                                         → BodyTooLarge
   RestrictedOutgoingHandler::materialise(bad_iface_grant, NOW)
                                                         → WrongInterface
```

The normative references for what this example exercises are:

- [FC-0009 — Capability Grant Model](../../spec/FC-0009-capability-grant-model.md)
  — the `EffectiveGrant` record and its FC-0014 wire form.
- [FC-0010 — Runtime Capability Broker](../../spec/FC-0010-runtime-capability-broker.md)
  — the broker's role in materialising grants into host resources.
- [FC-0011 § `wasi:http/types@0.2.3`](../../spec/FC-0011-standard-capability-vocabulary.md)
  — the operation (`send`), constraint keys (`authorities`,
  `methods`, `path-prefix`, `max-body-bytes`), and narrowing rules
  this broker enforces.

## Run it

```sh
cd examples/broker-http-cookie
cargo run
```

The demo lives outside the `runtime/` workspace on purpose (so the
`crates/*` glob does not pick it up) and depends on the reference
crates by `path`. **No network access**: the outbound HTTP client is a
caller-supplied closure that returns a canned 200 response, and the
demo asserts on the exact request the transport is invoked with.

## Caveats

- **The Authorize component is not actually invoked.** `fc-runtime`'s
  Phase 6 executor would drive the embedded `authorize` component to
  emit a `RequestedGrant`, then route that request through the broker
  to produce the `EffectiveGrant`. This demo skips both pieces and
  hand-constructs the grant so the walk-through stays focused on
  `fc-broker-http`.

- **Wasmtime binding is a separate story.** `fc-broker-http` is
  deliberately runtime-agnostic — it takes a plain
  `fc_broker::EffectiveGrant` and produces a plain
  `RestrictedOutgoingHandler`. Wiring the resulting handler into a
  wasmtime component's `wasi:http` handler is a follow-on crate
  (`fc-broker-http-wasmtime`) and is out of scope here.

- **The outbound transport is a callback.** Real deployments will
  plug the caller-supplied `Fn` into either `wasmtime-wasi-http` (via
  the wasmtime wrapper crate) or a bespoke HTTP client. The broker
  itself never opens a socket.
