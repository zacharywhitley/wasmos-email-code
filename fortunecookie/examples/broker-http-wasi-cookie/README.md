# broker-http-wasi-cookie

A companion to [`examples/broker-http-cookie`](../broker-http-cookie/)
that exercises `fc-broker-http-wasmtime`'s **wasi:http-typed** binding
end-to-end: one WebAssembly component imports both
`wasi:http/types@0.2.12` (for the `outgoing-request` and
`future-incoming-response` resource graph) and the crate's own
`fortunecookie:broker-http-wasi/wasi-http` facade (for the
`restricted-outgoing-handler` a broker hands back after gate checks),
then constructs a request and passes it through the FC-0011 gates
(authority, method, path-prefix, body-size).

Where the `broker-http-cookie` demo drives the pure-Rust
`fc-broker-http` API from a single-process Rust program, this demo
puts a real wasm guest between the caller and the broker. The
outbound step is stubbed on the host side (a synthetic 200 response,
no network traffic) so the example runs offline.

```text
ManifestBuilder --> Ed25519Signer --> fc_issuer::issue --> .fc bytes
                                                            |
                                                            v
                         fc_verify::Verifier (trusted_signer_key)
                                                            |
                                                            v
                    EffectiveGrant { wasi:http/types@0.2.6 }
                                                            |
                                                            v
      WasiHttpBrokerHost (with StubHooks::send_request installed)
                                                            |
                                                            v
  guest.run() -> build-test-request -> open-primary -> handler.handle(req)

  Authorised          (GET example.com:443/v1/status)  -> future-incoming-response
  Authority-blocked   (GET evil.example.com:443/v1/x)  -> authority-blocked
  Method-blocked      (POST example.com:443/v1/x)      -> method-blocked
  Path-blocked        (GET example.com:443/v2/x)       -> path-blocked
  Body-too-large      (GET example.com:443/v1 CL=5)    -> body-too-large
```

Every scenario runs through a fresh `WasiHttpBrokerHost`; the
grant, hooks, and guest component are the only moving parts.

## What the guest actually does

The guest is authored inline in WAT — no external `.wasm` fixture —
and imports:

- `wasi:http/types@0.2.12.[resource-drop]outgoing-request` and
  `[resource-drop]future-incoming-response` so it can release the
  wasi:http resources it obtains.
- `fortunecookie:broker-http-wasi/wasi-http@0.1.0.open-primary`,
  `build-test-request`, `[method]restricted-outgoing-handler.handle`,
  and `[resource-drop]restricted-outgoing-handler`.

The `build-test-request` helper is a test-only convenience the crate
ships with the wasi-http facade — production guests construct the
outgoing-request themselves via `wasi:http/types.outgoing-request.new`
plus the setters, and the broker sees the same resource regardless of
who authored it. Using the helper here keeps the WAT tractable while
the rest of the round-trip (open-primary, handle, response handling)
runs through the real wasi:http/types resource graph.

## Running

```
cargo run -p broker-http-wasi-cookie
```

No arguments, no environment variables. Every scenario is expected to
complete cleanly; a non-zero exit or a `send_request calls != 0` on a
gate-failure line would indicate a regression in the broker's gating
logic or the wasi:http delegation.
