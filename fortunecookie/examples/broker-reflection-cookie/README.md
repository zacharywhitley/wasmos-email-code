# broker-reflection-cookie

A companion to [`examples/broker-cookie`](../broker-cookie/) that drives
the *guest*-visible half of FC-0015 / FC-0016: a WebAssembly Component
imports `fortunecookie:broker/registry@0.1.0`, calls its two reflection
methods — `list-interfaces()` and `has(iface)` — and returns a
`Decision` reflecting whether the runtime advertises the broker the
guest wants. On the host side the demo also picks a broker dynamically
by interface-id and materialises a capability through it.

Where `broker-cookie` shows how the host wires a
`RestrictedDirectory` into a `BrokerRegistry` and looks it back up by
interface-id, this example proves the *same* registry surface is
reflected into the guest, unchanged, through
`fortunecookie:broker/registry` — the FC-0016 reflection interface
shipped in Wave 7.

```
ManifestBuilder ──► Ed25519Signer ──► fc_issuer::issue ──► .fc bytes
                                                                │
                                                                ▼
                            fc_verify::Verifier (trusted_signer_key)
                                                                │
                                                                ▼
                                    WasmtimeExecutor::execute
                                                                │
                              ┌────────────────────┬────────────┴────────────────┐
                              ▼                    ▼                             ▼
       list-interfaces() ──► sorted set        has(wasi:filesystem/…)      has(wasi:clocks/…)
       (host-side view)      of 3 ifaces       → true, Allow                → false, Abstain

  Host closes the loop:
       registry.get(wasi:filesystem/types@0.2.6) ──► Arc<RestrictedDirectory>
                                                            │
                                                            ▼
                                          rd.read_file("data.txt") ──► Ok
```

## Normative references

- [FC-0009 — Capability Grant Model](../../spec/FC-0009-capability-grant-model.md)
  — the `EffectiveGrant` record and the interface-id it pins.
- [FC-0010 — Runtime Capability Broker](../../spec/FC-0010-runtime-capability-broker.md)
  — the "one interface, one broker" invariant the registry enforces.
- [FC-0015 — Broker Registry](../../spec/FC-0015-broker-registry.md)
  — the `InterfaceId → Arc<dyn Broker>` index the runtime consults on
  the hot path.
- [FC-0016 — Broker Registry Reflection](../../spec/FC-0016-broker-registry-reflection.md)
  — the guest-visible `list-interfaces` / `has` surface this example
  exercises end-to-end.
- [`wit/broker/registry.wit`](../../wit/broker/registry.wit) — the WIT
  interface the example's WAT guest imports verbatim.

## Run it

```sh
cd examples/broker-reflection-cookie
cargo run
```

The demo lives outside the `runtime/` workspace on purpose (so the
`crates/*` glob does not pick it up) and depends on the reference
crates by `path`. No network access; the tempdir is created under
`std::env::temp_dir()` and dropped when `main` returns.

## What each step does

Every step prints a heading. Numbers below match the console output.

1. **Build a BrokerRegistry with three concrete brokers.** A real
   [`fc_broker_fs::RestrictedDirectory`] over a fresh tempdir, a real
   [`fc_broker_http::RestrictedOutgoingHandler`] with a minimal
   authority + method allowlist, and a real
   [`fc_broker_attenuation::AttenuationBroker`] wired to a
   `MemoryParentSource`-backed verifier — the same set of concrete
   brokers `fc-broker-registry`'s own integration test in
   `tests/concrete_brokers.rs` registers. Each broker implements the
   [`fc_broker_registry::Broker`] marker trait, so registration is
   one call per broker; duplicate registrations are refused with
   [`fc_broker_registry::RegistryError::DuplicateInterface`].

2. **Host view: `known_interfaces()`.** Prints the sorted canonical
   interface-id vector the registry returns. The example asserts the
   result exactly matches the three interface-ids registered above so
   a future crate-drift bug fails here (with a clean diagnostic)
   rather than deep inside the guest run.

3. **Host lookup: `get_or_error()` by interface-id.** Walks the three
   expected interface-ids through
   [`fc_broker_registry::BrokerRegistry::get_or_error`], printing the
   returned broker's own `interface_id()` in each case. A fourth
   lookup for `wasi:clocks/wall-clock@0.2.6` — which is *not*
   registered — surfaces the structured
   [`fc_broker_registry::RegistryError::UnknownInterface`] error, so
   the operator sees both the missing id and the sorted "known" set
   the registry offered instead.

4. **Build, sign, and verify a cookie granting `wasi:filesystem/types`.**
   A real Ed25519 signer (deterministic seed), a keyed-trust
   verifier, and a manifest whose sole `Authorize` component *would*
   emit the FS grant. The Authorize component is never invoked — this
   demo exercises the reflection surface, not FC-0005 Phase 6 — but
   the envelope bytes and verifier plumbing are byte-identical to
   what a production cookie would carry.

5. **Guest reflection: `has(wasi:filesystem/types@0.2.6)`.** A WAT
   guest that imports `fortunecookie:broker/registry@0.1.0`, calls
   `list-interfaces()` (to force the return-area lifting path) and
   `has()` with the pre-baked interface-id strings, then returns
   [`fc_context::Decision::Allow`] iff both checks succeeded. The
   guest is wrapped into a Component-Model component through the
   same `wit-component` embed / encode pipeline
   `fc-runtime-wasmtime-v48`'s own reflection guest tests use, then run
   through [`fc_runtime_wasmtime_v48::WasmtimeExecutor::with_broker_registry`].
   The demo asserts the returned decision is `Allow`.

6. **Guest reflection: `has(wasi:clocks/wall-clock@0.2.6)`.** Same
   guest shape, different pre-baked interface-id. The registry never
   had a clocks broker, so `has()` returns `false` and the guest
   returns [`fc_context::Decision::Abstain`]. This step proves the
   reflection surface is a real membership check — not a hard-coded
   "yes" — and mirrors the third reflection guest test in
   `runtime/crates/fc-runtime-wasmtime-v48/src/tests.rs`.

7. **Dynamic host materialisation via registry lookup.** The guest
   picked an interface by reflection; the host now resolves the same
   interface through the same registry. `registry.get(wasi:filesystem/types@0.2.6)`
   hands back an `Arc<dyn Broker>` that is pointer-equal to the
   `Arc<RestrictedDirectory>` the demo registered in step 1, and
   `rd.read_file("data.txt")` confirms the concrete broker still
   works (the reflection surface leaves the underlying broker
   untouched).

## Guest strategy

The guest is a real WAT-authored core module wrapped into a real
Component-Model component — no `build.rs`, no external `.wasm`
fixtures. It matches the exact canonical-ABI lowering the
`fc-runtime-wasmtime-v48` crate's own `reflection_guest` builder uses
(see `runtime/crates/fc-runtime-wasmtime-v48/src/tests.rs`), reproduced
inline in `src/main.rs` so a reader can see the whole guest without
chasing external tests:

- 4 string constants (namespace, package, interface, version) are laid
  out contiguously in linear memory via `data` sections.
- A one-page `memory` and a bump-allocator `cabi_realloc` back the
  canonical-ABI return area lists (`list<interface-id>`) must lift
  through.
- The `verify` export calls `list-interfaces()` (out-pointer at
  offset 200), reads the returned list length from offset 204, then
  calls `has(...)` with the 4 (ptr, len) string pairs. The return
  bit is Allow iff both checks succeed.

This walks through both halves of the reflection surface — the
list-returning path and the input-record membership path — inside a
single guest, keeping the demo's assertions tight (one `Decision`
match per case).

## Expected output

The shape of the transcript is fixed and byte-stable across runs
**except** for the filesystem broker's tempdir root (a random suffix
and, after `RestrictedDirectory::materialise` runs
`std::fs::canonicalize`, a leading `/private` prefix on macOS). A
representative run looks like:

```text
broker-reflection-cookie — FC-0016 registry reflection demo
============================================================

## 1. Build a BrokerRegistry with three concrete brokers
  fs.root              = <CANONICAL_TEMPDIR>
  fs.allowed_ops       = {read, stat, list}
  http.interface       = wasi:http/types@0.2.6
  attenuation.iface    = fortunecookie:broker/attenuation-broker@0.1.0

## 2. host view: registry.known_interfaces()
  count                = 3
    - fortunecookie:broker/attenuation-broker@0.1.0
    - wasi:filesystem/types@0.2.6
    - wasi:http/types@0.2.6

## 3. host lookup: registry.get_or_error() by interface-id
  ok wasi:filesystem/types@0.2.6 -> broker.interface_id = wasi:filesystem/types@0.2.6
  ok wasi:http/types@0.2.6 -> broker.interface_id = wasi:http/types@0.2.6
  ok fortunecookie:broker/attenuation-broker@0.1.0 -> broker.interface_id = fortunecookie:broker/attenuation-broker@0.1.0
  err wasi:clocks/wall-clock@0.2.6 -> UnknownInterface, known = ["fortunecookie:broker/attenuation-broker@0.1.0", "wasi:filesystem/types@0.2.6", "wasi:http/types@0.2.6"]

## 4. Build, sign, and verify a cookie granting wasi:filesystem/types
  issuer                = DidWeb("broker.example.com")
  cookie_id             = <HEX>
  envelope bytes        = <N>
  verified signatures   = 1

## 5. guest reflection: has(wasi:filesystem/types@0.2.6)
  guest component bytes = <N>
  guest component id    = <HEX>
  guest decision        = Allow

## 6. guest reflection: has(wasi:clocks/wall-clock@0.2.6)
  guest component bytes = <N>
  guest component id    = <HEX>
  guest decision        = Abstain

## 7. dynamic materialisation via registry lookup
  looked-up broker      = wasi:filesystem/types@0.2.6
  read bytes            = 35
  read contents         = "hello from broker-reflection-cookie"

All steps completed — broker-reflection-cookie demo done.
```

Every numeric line except the tempdir root (step 1) is determined by
the fixed inputs in `src/main.rs`; hex fields (cookie id, guest
component id) are stable given the pinned `wat` / `wit-component`
versions and the deterministic Ed25519 seed. On macOS
`std::fs::canonicalize` resolves `/var/folders/...` to
`/private/var/folders/...`, so the printed `fs.root` picks up a
`/private/` prefix.

## Caveats

- **The Authorize component is not actually invoked.** As with
  `broker-cookie`, this example skips FC-0005 Phase 6 and never runs
  the embedded authorizer. The Ed25519 sign / verify pass in step 4
  is real, but the `EffectiveGrant` that a real authorizer would emit
  is not needed to demonstrate the reflection surface: the WAT guest
  observes the registry directly, and the host-side handles are
  materialised in step 1 without consulting the executor.

- **The reflection guest cannot itself materialise a capability.**
  FC-0016 exposes read-only reflection — `list-interfaces` and `has`
  — and deliberately does not expose broker values or per-broker
  state. The "materialise a capability" half of the demo happens on
  the host side (step 7) after the guest has returned: the host
  looks the same interface up through
  [`fc_broker_registry::BrokerRegistry::get`] and reads through the
  returned handle. Anything richer belongs on the typed broker
  interfaces (`filesystem-broker`, `http-broker`, ...) where the
  runtime already gates access with an `EffectiveGrant`.

- **The example is outside the runtime workspace on purpose.** It has
  its own `Cargo.toml` and pulls the `fc-*` crates in by `path`. Do
  not add it to `runtime/Cargo.toml`'s `members`; the `crates/*` glob
  is reserved for reference-runtime crates.

- **`fc-runtime-wasmtime-v48` is owned by another agent this wave.** The
  demo does not modify that crate; it drives the shipped
  `WasmtimeExecutor` unchanged and only calls
  `with_broker_registry(...)` to hand the executor the
  `Arc<BrokerRegistry>` the guest reflects over. Any future FC-0016
  Host-impl refinements land in that crate; this example will pick
  them up automatically.
