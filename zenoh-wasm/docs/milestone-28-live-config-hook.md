---
milestone: M28-live-config-hook
date: 2026-08-01
topic: observability
status: shipped
patches:
  - patches/0044-observability-config-live-hook.patch
scripts:
examples:
prerequisite_milestones:
  - M27-live-config
followup_milestones:
  - M29-wrapper-update-config
summary: |
  Wire admin-space PUTs to `TablesLock::update_config` — patch 0044 lands
  the `Notifier::insert_json5` allow-list extension + the `Runtime::build`
  observability subscriber task so an operator can flip
  `observability.drops_by_subscriber_cap` via admin-space PUT.
---
# Milestone 28-live-config-hook — wire admin-space PUTs to `TablesLock::update_config`

Status: **shipped** (patch 0043 lands the `Notifier::insert_json5`
allow-list extension + the `Runtime::build` observability subscriber
task; new integration test in `zenoh/src/tests/live_config.rs`).

Closes the M27-live-config M28 followup: patch 0040 landed the container
primitive `BoundedDropsBySubscriber::resize_cap` + a
`TablesLock::update_config` walk that resizes live faces' caps, but no
public entry point funneled into `TablesLock::update_config` — the
`Notifier::insert_json5` allow-list rejected any non-`plugins/*` key,
and no `Session` / `Runtime` public API existed. This milestone wires
the missing plumbing so an operator can flip
`observability.drops_by_subscriber_cap` on a running zenohd via the
admin-space PUT interface (or, equivalently, a direct
`Session::config().insert_json5(...)` call).

---

## Design decisions

### D1: allow-list extension approach

**Chose**: widen `Notifier::insert_json5` to accept
`observability/**` alongside `plugins/**`, and keep the same error
shape for other prefixes.

Rejected alternatives:

- **Remove the allow-list entirely.** Would let an operator PUT
  `connect/endpoints` at runtime, but Zenoh's transport / scouting /
  authentication paths are all load-once at boot — a stealth PUT that
  silently doesn't propagate is a UX trap far worse than the current
  hard error. The allow-list is doing real work; extending it one
  prefix at a time is the right shape.
- **Add a separate `insert_observability_json5(...)` method.**
  Doubles the API surface for no gain. Operators PUT through
  adminspace with a key path, not through a typed method call.

The check now reads:

```rust
if !(key.starts_with("plugins/") || key.starts_with("observability/")) {
    bail!("Error inserting conf value {} : updating config via the \
           notifier is only supported for keys starting with \
           `plugins/` or `observability/`", key);
}
```

Symmetric with the existing plugin path — both prefixes exit through
the same `self.notify(key)` at the bottom of `insert_json5`, and both
land in a dedicated flume subscriber task (plugins: `adminspace.rs`
plugin-reload; observability: `runtime/mod.rs` observability hook).

### D2: flume-receiver design (reuse vs new)

**Chose**: new subscriber task in `Runtime::build`, alongside (not
inside) the existing plugin-reload subscriber in `AdminSpace::start`.

Rationale:

- The plugin-reload subscriber is gated on
  `#[cfg(all(feature = "plugins", feature = "runtime_plugins"))]`
  AND on `start_admin_space` being enabled. The observability hook
  must NOT inherit either gate — the operator story is "a routing-only
  build with adminspace disabled can still be driven via a direct
  `Session::config().insert_json5(...)` call to flip the cap." Reusing
  the plugin task would tie observability to the plugin feature.
- Unifying dispatch inside a single task would require introducing a
  key-prefix router table; two dedicated tasks are simpler and clearer
  to trace when things break.
- The `Notifier`'s `subscribers` Vec is unconditional infrastructure;
  adding a second consumer costs one flume channel and one spawned
  task per runtime — cheap.

The hook installs itself right after
`get_mut_unchecked(&mut runtime.state.router.clone()).init_hats(runtime.clone())?`
and before `AdminSpace::start` — the earliest point at which
`runtime.state.router.tables` is ready to accept
`update_config` calls, and before any admin-space PUTs can arrive
(so no missed notifications).

Task shape:

```rust
{
    let cfg_rx = runtime.state.config.subscribe();
    let runtime_weak = Runtime::downgrade(&runtime);
    zenoh_runtime::ZRuntime::Net.spawn(async move {
        while let Ok(change) = cfg_rx.recv_async().await {
            let change = change.strip_prefix('/').unwrap_or(&change);
            if !change.starts_with("observability/") && change != "observability" {
                continue;
            }
            let Some(runtime) = runtime_weak.upgrade() else { break };
            let result = {
                let cfg_guard = runtime.state.config.lock();
                runtime.state.router.tables.update_config(&cfg_guard)
            };
            if let Err(e) = result {
                tracing::warn!(target: "zenoh::live_config", key = %change, error = %e,
                    "M28-live-config-hook: TablesLock::update_config failed");
            }
        }
    });
}
```

Two invariants worth calling out:

- **`WeakRuntime`, not `Runtime`.** The task holds a `WeakRuntime`
  and calls `.upgrade()` per notification. When the runtime's last
  strong ref drops, the notifier drops with it (freeing the flume
  sender), `recv_async()` returns `Err`, and the loop exits. No
  leaked task on runtime shutdown.
- **`MutexGuard` scoped to a sync block.** The
  `std::sync::MutexGuard<'_, ExpandedConfig>` from
  `Notifier::lock()` is `!Send` and cannot cross an `.await`.
  Wrapping the guard + `update_config` call in a `let result = { … };`
  block ensures the guard drops before the loop iterates back to the
  next `recv_async().await`. `update_config` itself acquires the
  routing `TablesLock` write lock but never calls back into the
  config notifier, so no deadlock is possible.

Also removed the `#[cfg(feature = "plugins")]` gate on
`Notifier::subscribe` — the underlying `subscribers` field on
`NotifierInner` is unconditional, so the previous gating was purely
API-surface, and the wasm build's `plugins = off` shape needs the
subscribe method available to install this hook.

### D3: wrapper surface — deferred to M29

The JS wrapper (`Session` class in
`crates/zenoh-wasm-npm-package/`) does NOT yet expose an
`updateConfig({observability: {dropsBySubscriberCap: N}})` method.
Wiring that end-to-end requires:

1. WIT extension in `wit/session.wit` (new method on the `session`
   resource, e.g. `insert-config-json5: func(key: string, value: string) -> result<_, session-error>`).
2. `cargo component build --release` regen of
   `crates/zenoh-wasm-session-component/`.
3. jco re-transpile via `scripts/regen-runtime.sh` (produces new
   `runtime/wasm/session.core*.wasm` + `session.js`).
4. Wrapper-side implementation in `crates/zenoh-wasm-npm-package/src/`
   that calls into the new WIT method.
5. A probe / e2e script that opens a session, calls
   `sess.updateConfig(...)`, and verifies the router-side effect via
   the observability stats API.

That's a M29-sized workstream, and it's independent of the M28 MVP —
the admin-space path this patch wires is already the operator-facing
surface for a running zenohd. Everything for M29 to succeed is
already in place: the router-side plumbing is complete, and M29 just
needs to add a wrapper method that funnels through the same
`Notifier::insert_json5` chain this patch's allow-list widens.

---

## Implementation

### Files modified

- **`upstream/zenoh/zenoh/src/api/config.rs`** — two edits:
  - Drop `#[cfg(feature = "plugins")]` on `Notifier::subscribe`.
  - Widen the `insert_json5` allow-list check to accept
    `observability/**`.

- **`upstream/zenoh/zenoh/src/net/runtime/mod.rs`** — one insertion:
  the observability subscriber task block inside `Runtime::build`,
  after the RuntimeState is built and before AdminSpace starts.

### Files added

- **`upstream/zenoh/zenoh/src/tests/live_config.rs`** — integration
  test file (registered from `tests/mod.rs`).
- **`upstream/zenoh/zenoh/src/tests/mod.rs`** — new `mod live_config;`
  entry.

---

## Verification

### Rust unit tests (authoritative)

`cargo test -p zenoh --features "internal,unstable" --lib tests::live_config`:

- `m28_observability_key_reaches_tables_lock_update_config` — passes.
  Exercises the full path five times:
  1. Baseline: `TablesData::push_drops_by_subscriber_cap` starts at
     `None` (no observability block in the initial config).
  2. `insert_json5("observability/drops_by_subscriber_cap", "512")`
     -> polls until `Some(512)` (bounded 5s wait, ~ms in practice).
  3. Second update to `Some(1024)` -> polls until observed.
  4. Reset to `null` (JSON5 `None`) -> polls until observed.
  5. Negative control: `insert_json5("adminspace/enabled", "true")`
     MUST return `Err` — a load-once field cannot be live-mutated.

`cargo test -p zenoh --lib routing::dispatcher::face::tests`:

- All 19 M23/M24/M25/M27 face tests still pass.

`cargo test -p zenoh --features "internal,unstable" --lib tests::interceptor_cache`:

- All 3 interceptor-cache tests still pass (they drive
  `TablesLock::update_config` through the older test-only pattern
  and are unaffected by the new notifier-driven pathway).

### Compilation

- `cargo check -p zenoh` (native, default features) — clean.
- `cargo check -p zenoh --no-default-features --features link-memory
  --target wasm32-wasip2` — clean.

### Baseline e2e scripts

See PROJECT_STATUS for the baseline set. Post-M28 the shape of
`scripts/m23-lru-e2e.sh` is unchanged — the same 19 face-tests count
holds (no new unit tests in face.rs), and the wasm probe path is
unchanged.

---

## Files

- **`patches/0043-observability-config-live-hook.patch`** —
  ~350 diff lines. Modifies three upstream files
  (`zenoh/src/api/config.rs`, `zenoh/src/net/runtime/mod.rs`,
  `zenoh/src/tests/mod.rs`) and adds one new
  (`zenoh/src/tests/live_config.rs`).
- **`docs/milestone-28-live-config-hook.md`** — this file.

---

## M29 followup

**Wire the wrapper `Session.updateConfig(...)` method.** See D3
above for the full workstream. In short: WIT extension + regen +
jco re-transpile + wrapper JS + probe. The router-side plumbing is
complete after M28; M29 is a pure client-side lift.

Optional stretch: extend the observability allow-list further — the
M27 patch chain has already landed a few observability knobs (LRU
cap, sharding, reset epoch, drop-reason enrichment); a future
milestone could expose more of them as live-mutable via the same
`observability/*` prefix. Each new live-mutable field needs a
matching branch inside `TablesLock::update_config` (or a delegate)
that detects the change and applies it to running faces. The M28
hook itself doesn't need to change — it always calls
`update_config(&config)` on any `observability/*` notification.
