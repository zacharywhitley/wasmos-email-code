# S0 — Component Actor WIT World (resolved)

Resolves design spike **S0** from `IMPLEMENTATION.md`. Defines the contract
every component actor binds to; unblocks Phase 0 and M0. Artifact:
`wit/actor.wit`. Section refs (§) point into `DESIGN.md` v0.7.

## Scope

This is the **Unmanaged** contract — the MVP critical path (§9.1), which has
*no* host capability code and *no* capability parameters on imports. The
**Managed** variant (M4) is additive (a leading `cap` arg on
`send`/`call`/`spawn`); the §9.3 guest-side shim keeps actor *source* portable
across both. S0 is deliberately designed so Managed is purely additive — no
re-churn of this contract.

## Decisions

| # | Decision | Rationale |
|---|---|---|
| D1 | **Two worlds** (`turn-actor`, `loop-actor`) over a shared `types` + `host` interface, rather than one world. | A component must export a fixed set; "mode in the SpawnSpec" (§5.4) maps cleanly to "which world". Each contract stays minimal; the single host actor loop selects by SpawnSpec. |
| D2 | **Host owns correlation for turn-actors.** `handle` just returns bytes; the host routes them as the reply iff the inbound message had a correlation. | Keeps the common path trivial for guest authors; correlation is incarnation-scoped (§5.3), a host concern. Turn-actors never see/mint correlation ids. |
| D3 | **Loop-actors do see correlation.** They pull via `recv` and must `reply(correlation, …)` to the right request. | A loop actor interleaves many in-flight requests; only it knows which reply matches which. Unavoidable asymmetry with D2; documented. |
| D4 | **`call` is the request/reply primitive**, host-implemented async, suspends the fiber (§10.3). | Matches the two-lane mailbox (§6.1): request out, reply back on the reply lane, host-correlated. The WIT stays synchronous-looking — **no** WIT `async`/`stream`/`future` (MVP non-dependency, §2.3). |
| D5 | **`send` is non-blocking**, returns `mailbox-full` (§6.5). | Structurally prevents the A→B/B→A cyclic-backpressure deadlock; backpressure is explicit and visible to the guest. |
| D6 | `IncarnationId` (u128, §5.2) carried as `record { hi, lo: u64 }`. | WIT has no u128. Opaque to guests by convention regardless of representation. |
| D7 | **`init` export**, called once per incarnation before any message, receives SpawnSpec `init_args` (§8.5). | Restart = fresh incarnation re-instantiated from the persisted SpawnSpec; `init` is how a restarted actor re-derives its identity-specific config. No pre/post-restart hooks (MVP, §8.5). |
| D8 | `actor-error` (guest graceful error) is **distinct from a trap**. | A trap is host-observed as `Err` from `call_async` → `Trap` (§8.4). `actor-error` is the guest reporting a handled failure → app-level, not a supervisor crash unless the host maps it so. |
| D9 | Host-stamped `timestamp`; minimal `log` import; no `wasi:*`. | §11: no ambient OS authority; guests never read a clock (§11.1 determinism scope). `log` is the only observability sink actors get. |

## Deliberate omissions (forward-compatible, not gaps)

- **Large-payload handles.** `payload` is inline `list<u8>`. Buffer/SIR
  handles (§6.3/§6.4, §13.3) are a later additive contract revision — M0/M1
  only need small messages, and §19.2 prescribes handles-not-bytes for bulk
  anyway. Adding a `handle` payload variant later is additive.
- **`spawn` from guest.** Reserved in intent but not in the M0 world; M0/M1
  spawn from the host (CLI). Added when supervision/actor-trees need it
  (M2+), additively.
- **No `shutdown` hook.** STOPPING just drops the instance (§5.5); a courtesy
  `shutdown` can be added additively if a use case needs graceful close.
- **Managed `cap` params.** Out of S0 by design (D1 scope note).

## Why this satisfies S0's blocking role

M0 needs exactly: instantiate a component, call `init`, drive `handle` per
message, round-trip a reply, surface `mailbox-full` and `stale-reference`.
`world turn-actor` + `interface host` provide precisely that and nothing more.
`loop-actor` is defined now (so the contract is stable) but is first exercised
when opt-in loop mode lands.

## Open sub-questions (do not block M0; revisit at the noted milestone)

- **Metadata shape.** `list<tuple<string,string>>` is a placeholder; revisit
  when observability/lineage (§14) firms up — additive.
- **`message-type` semantics.** Free-form `string` tag for now; if a typed
  dispatch model emerges it can layer on top without changing the wire.
- **Guest fixture toolchain** (`cargo component` vs hand-written WAT for
  deterministic unit tests) — a Phase 0 decision, tracked there, not here.
