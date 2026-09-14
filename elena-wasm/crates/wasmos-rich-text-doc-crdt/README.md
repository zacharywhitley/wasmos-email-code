# wasmos-rich-text-doc-crdt

`wasmos:crdt`-backed provider of the [`wasmos:rich-text-doc`] WIT
capability. Rust-side alternative to
[`wasmos-rich-text-doc`](../wasmos-rich-text-doc/)'s dataset-backed
reference — implements the same `RichTextDoc` trait, but delegates
per-document persistence to a `wasmos_crdt_provider::CrdtDocument`
handle opened through a `wasmos_crdt_registry::CrdtRegistry`.

**Row B1** of the [rich-text editor plan](../../docs/vela-rich-text-editor.md).
Unblocks row B2 (Notion collaborative demo). Composes existing
Vela + WasmOS infrastructure — no new CRDT algorithm work here.

## Design shape

Two provider shapes were viable for B1 (see the plan doc's
"Two provider shapes are viable" section). This crate ships
**shape (1)** — `wasmos:crdt`-backed provider OF
`wasmos:rich-text-doc`:

- The [`@vela/rich-text`](../../packages/rich-text/) editor (row A2)
  keeps binding to `wasmos:rich-text-doc` unchanged; in collab mode
  the provider is CRDT-backed instead of dataset-backed. The editor
  is unaware.
- Patches on the WIT wire remain opaque `list<u8>`. In collab mode
  they carry `wasmos:crdt`'s framed delta bytes (`WMCRDT01`-magic +
  provider-id + provider-native payload) — the same wire the CRDT
  capability's `apply-delta` / `export-delta-since` speak.

Shape (2) — editor binds directly to `wasmos:crdt/doc` — is
deferred to a follow-up. The plan doc's design call: land (1) first,
layer (2) as a `wasmos:rich-text/editor-collab` sub-package if the
CMS demo's editing feel benefits from character-level merge
semantics.

## Sibling checkout requirement

This crate has a **hard path-dep** on the sibling
[`wasmos-crdt`](https://github.com/tegmentum/wasmos-crdt) repo.
It's not optional-at-runtime — if you build this crate, the sibling
must be present.

Layout convention (mirrors `wasmos-vela-substrate` → `wasm-continuity`
and `identity-passkeys` → `passkey-server`):

- **Main tree.** `~/git/wasmos-crdt/` alongside `~/git/elena-wasm/`.
  From `elena-wasm/crates/wasmos-rich-text-doc-crdt/`, three `..`
  traversals resolve to `~/git/`.
- **Fleet worktree.** `.claude/worktrees/wasmos-crdt` symlink to
  the main-tree checkout. From
  `.claude/worktrees/<worktree>/crates/wasmos-rich-text-doc-crdt/`,
  three `..` traversals resolve to `.claude/worktrees/`. Create the
  symlink once:

  ```sh
  ln -s "$HOME/git/wasmos-crdt" \
    "$HOME/git/elena-wasm/.claude/worktrees/wasmos-crdt"
  ```

The sibling's crates (`wasmos-crdt-types`, `wasmos-crdt-provider`,
`wasmos-crdt-registry`, `wasmos-crdt-loro-provider`) are pulled by
absolute path from `../../../wasmos-crdt/crates/…`. If the sibling
is absent, `cargo build -p wasmos-rich-text-doc-crdt` fails with a
"failed to load manifest" error naming the missing sibling path.

### Known worktree limitation

Cargo's workspace resolution has trouble with symlinked path-deps
whose canonical target sits OUTSIDE the current workspace tree but
whose symlink path sits INSIDE it. This same limitation affects the
pre-existing `wasmos-vela-substrate` → `wasm-continuity` composition
in the fleet worktrees. Working around it typically means running
cargo from the sibling's own directory or setting up a proper
`git worktree` clone rather than a symlink. The convention pattern
we follow is the same one prior landings use; the resolution issue
lives in the worktree infrastructure, not in this crate.

## What ships

- **[`CrdtBackedStore`]** — the provider. Holds an `Arc<CrdtRegistry>`,
  a per-document `tokio::sync::Mutex`-wrapped `Box<dyn CrdtDocument>`
  registry, and a per-document `tokio::sync::broadcast` fan-out
  (same subscription shape as `DatasetBackedStore`). Builder methods:

  - `CrdtBackedStore::new()` — default registry with Loro registered
    as `RankHint::Prefer`.
  - `from_registry(registry)` — caller-supplied registry with any
    provider set (yrs / Automerge / rust-crdt included per PLAN
    §14.12).
  - `from_registry_and_options(registry, opts)` — the full-power
    form; `CrdtBackedStoreOptions { provider_id, poll_interval }`
    controls per-document CRDT semantics.
  - `.with_provider_id("loro" | "yrs" | "automerge" | "crdts")` —
    pin the provider id at open time.
  - `.with_fixed_clock(now_ms)` / `.set_fixed_clock(now_ms)` —
    deterministic timestamps for tests.
  - `.with_sequential_ids()` — `doc-0`, `doc-1`, … id generator
    for tests.
  - `.with_updated_by(principal)` / `.set_updated_by(principal)` —
    principal stamp on writes.
  - `.with_poll_interval(interval)` — override the 250 ms cadence
    for the `take_pending_changes` drain task; `Duration::ZERO`
    disables the background task entirely (fan-out then relies on
    the inline `apply_patch` path).

- **[`RichTextDoc`] trait implementation** — same six-verb trait
  ([`list_documents`, `create_document`, `delete_document`,
  `get_metadata`, `load`, `apply_patch`, `subscribe`]) the
  dataset-backed reference satisfies. Callers depending on
  `wasmos_rich_text_doc::RichTextDoc` swap between the two
  providers by injection.

- **[`crdt_error_to_doc_error`]** — the reusable error projection
  from [`wasmos_crdt_types::CrdtError`] onto
  [`wasmos_rich_text_doc::DocError`]. Mapping:

  | `CrdtError`         | `DocError`                              |
  |---------------------|-----------------------------------------|
  | `ProviderMismatch`  | `Internal("provider mismatch: {detail}")` |
  | `AlreadyOpen`       | `Internal(...)`                         |
  | `PathOutOfScope`    | `PermissionDenied(document_id)`         |
  | `ReadOnlyViolation` | `Internal(...)`                         |
  | `MissingGrant`      | `Internal(...)`                         |
  | `InvalidPath`       | `Internal(...)`                         |
  | `InvalidDelta`      | `InvalidPatch(...)`                     |
  | `Io`                | `Internal(...)`                         |

  Callers watching for provider-drift specifically inspect the
  `"provider mismatch: "` prefix on the `Internal` payload.

## Subscription fan-out

Every accepted `apply_patch` applies the caller's framed delta into
the CRDT document, then computes
`export_delta_since(previous_state_vector)` and broadcasts the
resulting framed bytes through the per-document
`SubscribeMessage`-shaped channel. Subscribers receive framed bytes
they can feed straight back into another peer's
`CrdtDocument::apply_delta`.

In addition, a background poll task drains
`take_pending_changes` every 250 ms (matching the
`wasmos-dataset-duckdb` cadence) so any spontaneous changes — e.g.
a caller mutating the underlying document through a container
handle rather than through `apply_patch` — still reach
subscribers. `.with_poll_interval(Duration::ZERO)` disables the
task for tests that want strict determinism.

## What does NOT ship in B1

- **Cross-node peer transport.** The framed bytes callers feed
  into `apply_patch` come from somewhere — a sibling peer, a
  persistent replica, whatever the surrounding system uses for
  sync. This crate does not care how the bytes arrive; the
  transport is a separate concern.
- **Cross-node `list_documents` discovery.** Enumerates only
  documents this store has locally opened. Discovering documents
  on peer nodes is a Phase-C landing.
- **JS-side companion.** A browser-hosted `wasmos:crdt`-backed
  provider requires a browser transport for the CRDT capability
  (probably WebRTC or WebTransport per D-010's substrate story).
  Deferred to a follow-up landing — the design constraint being
  that the JS-side shape should mirror real CRDT behaviour, not a
  mock that would mislead callers. `@wasmos/rich-text-doc`'s
  `createInMemoryDocumentStore` continues to fill the JS-side demo
  + test story for A2 in the meantime.
- **Persistence.** The CRDT document lives in memory for the
  store's lifetime. Snapshotting via `CrdtDocument::export_state`
  composes trivially with the `wasm-continuity` substrate
  ([D-010]) but is a separate landing.

## Composition example (Rust)

```rust,ignore
use wasmos_crdt_provider::CrdtProvider;
use wasmos_crdt_registry::{CrdtRegistry, RankHint};
use wasmos_crdt_loro_provider::LoroProvider;
use wasmos_crdt_yrs_provider::YrsProvider;
use wasmos_rich_text_doc_crdt::CrdtBackedStore;

// Wider registry — Loro preferred, yrs neutral. Callers wanting
// automerge / rust-crdt add them the same way.
let mut reg = CrdtRegistry::new();
let loro: std::sync::Arc<dyn CrdtProvider> =
    std::sync::Arc::new(LoroProvider::new());
let yrs:  std::sync::Arc<dyn CrdtProvider> =
    std::sync::Arc::new(YrsProvider::new());
reg.register(loro, RankHint::Prefer);
reg.register(yrs,  RankHint::Neutral);

let store = CrdtBackedStore::from_registry(reg);

// Store implements `wasmos_rich_text_doc::RichTextDoc` — callers
// swap between this and `DatasetBackedStore` by injection.
```

## Tests

24 unit tests covering:

- Create / list / delete round-trips.
- Title validation (empty / oversize).
- `apply_patch` with matching / mismatching / absent
  `expected_version` (conflict + force paths).
- `apply_patch` with empty bytes / invalid framing / wrong-provider
  framing (three separate `InvalidPatch` / `Internal` paths).
- `subscribe` delivery of a peer's delta, terminal `NotFound` on
  document deletion.
- Two-peer convergence under bidirectional sync.
- Every builder: `with_provider_id` (pinned + unregistered error
  paths), `with_fixed_clock`, `with_updated_by`,
  `with_sequential_ids`, second-open rejection.
- Load returns framed bytes with the correct provider id.

Run: `cargo test -p wasmos-rich-text-doc-crdt` (from the main tree
where the sibling `wasmos-crdt` is at `~/git/wasmos-crdt/`, or from
a fleet worktree with the sibling symlink installed per
"Sibling checkout requirement" above).

## See also

- [`docs/vela-rich-text-editor.md`](../../docs/vela-rich-text-editor.md)
  — the full block-based rich-text-editor plan.
- [`PLAN.md`](../../PLAN.md) §14.12 — the A1 + B1 landing notes.
- [`docs/decisions.md`](../../docs/decisions.md) — architectural
  decisions the composition rests on (D-013 mount-time capabilities,
  D-017 policy DSL, D-018 dataset, D-010 substrate).
- Sibling repo: [`wasmos-crdt`](https://github.com/tegmentum/wasmos-crdt)
  — the CRDT capability + four registered backends (Loro / yrs /
  Automerge / rust-crdt).

[`wasmos:rich-text-doc`]: ../../wit/deps/wasmos-rich-text-doc/rich-text-doc.wit
[D-010]: ../../docs/decisions.md#d-010
[`CrdtBackedStore`]: src/store.rs
[`crdt_error_to_doc_error`]: src/error.rs
[`RichTextDoc`]: ../wasmos-rich-text-doc/src/lib.rs
