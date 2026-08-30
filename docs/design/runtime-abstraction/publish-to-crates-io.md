# Publishing the wasmos runtime crates to crates.io

**Status:** prep complete for all six publish-candidate crates as of
2026-08-29 (Phase 6.6 added the proc-macro companion).
**Actual publish:** requires operator crates.io credentials + a
decision on the `wasmos-*` crate namespace ownership (see below).

## Rationale

Every consumer migration in ADR-0029 Phase 6 has hit a git-rev pinning
coordination issue at some point:

- Phase 6.1b `[patch]` cascade — silently broke wasmos main until
  discovered during Phase 6.2.b work.
- Phase 6.2.b.2 dep mismatch — two different wasmos rev pins in the
  same downstream dep graph.
- Phase 6.2.d.1 dep mismatch — datalink-dynlink-wasmos vs ducklink-host
  git-rev sync required a coordinated 3-repo push.

Publishing to crates.io eliminates the whole class of issue: downstream
consumers switch from `git = "...", rev = "..."` to `version = "0.1"`.
Every future primitive addition on the wasmos side is a single
version bump for consumers who want it; no cross-repo rev coordination.

## Publish-candidate crates

Six wasmos-runtime-* crates carry the metadata needed for
crates.io. Publish in this dep-order:

| Order | Crate | Depends on (crates.io) |
|---|---|---|
| 1 | `wasmos-runtime-api-macros` | (leaf — syn, quote, proc-macro2 only) |
| 2 | `wasmos-runtime-api` | wasmos-runtime-api-macros (Phase 6.6 re-export) + bytes, serde, thiserror, async-trait |
| 3 | `wasmos-runtime-conformance` | wasmos-runtime-api |
| 4 | `wasmos-runtime-wasmtime-v48` | wasmos-runtime-api |
| 5 | `wasmos-runtime-wasmtime-edge` | wasmos-runtime-api |
| 6 | `wasmos-runtime-select` | wasmos-runtime-api + wasmos-runtime-wasmtime-{v48, edge} |
| — | `wasmos-runtime-differential` | wasmos-runtime-api + conformance (publishable last, or skip) |

All carry: `license = "MIT OR Apache-2.0"`, `repository`, `homepage`,
`keywords`, `categories`, `rust-version = "1.85"`, no `publish = false`.

**Ordering note.** `wasmos-runtime-api-macros` MUST publish before
`wasmos-runtime-api` because the api crate depends on it (for the
`#[host_iface]` re-export). This is the standard proc-macro
companion pattern — cargo requires proc-macros in their own crate,
so we ship two crates that always version-bump together.

## Not publishing (correctly)

- `wasmos-runtime-cli` — operator binary; publishable but low
  external-consumer value; skip until asked.
- `wasmos-runtime-dep-check` — wasmos-internal CI dev tool. Not for
  external use.
- `wasmos-runtime-fixture-add` — cargo-component fixture crate for
  internal tests. Not for external use.

These stay `publish = false`.

## Verification

Two dev-time gates + one operator-time gate:

### Dev-time gate — `just publish-check`

Runs on any change to a publish-candidate Cargo.toml. Two layers
in one recipe (5s total):

1. `cargo package --allow-dirty --no-verify -p
   wasmos-runtime-api-macros` — the leaf crate has no wasmos path
   deps, so cargo can build the .crate tarball end-to-end today.
2. `scripts/publish-metadata-scan.sh <5 non-leaf Cargo.tomls>` —
   greps each manifest for the required publish-ready fields
   (license, repository, description, keywords, categories) and
   rejects `publish = false`. Fails-fast on the first bad manifest.

The metadata scan is what catches regressions at dev time; a full
`cargo package` on the downstream crates needs the upstream wasmos
crates to actually be on crates.io first (cargo's path-dep
resolution constraint). The scan is 100% network-free.

### Operator-time gate — `cargo publish --dry-run` per crate

Right before each actual publish (after the previous upstream is
on crates.io), the operator runs `cargo publish -p <crate>
--dry-run --allow-dirty`. This does the full round-trip: package,
verify against fresh crates.io resolution, confirm build. It's
the last chance to catch anything the metadata scan missed
(dep-version drift, license-check regressions, etc.).

Historical dry-run for the leaf:
`cargo publish -p wasmos-runtime-api --dry-run --allow-dirty`
succeeded early in Phase 6.3 with 19 files packaged, 120.9KiB.

## Operator publish steps

Assuming crates.io account has (or acquires) the `wasmos-*` namespace:

```bash
# 0. Dev-time sanity — every candidate manifest is publish-ready.
just publish-check

# 1. Login (once)
cargo login <token>

# 2. Publish in dep order. Between each publish, cargo needs
#    ~30s for the crates.io index to update before the next
#    dry-run can resolve.
cargo publish -p wasmos-runtime-api-macros --dry-run
cargo publish -p wasmos-runtime-api-macros

cargo publish -p wasmos-runtime-api --dry-run
cargo publish -p wasmos-runtime-api

cargo publish -p wasmos-runtime-conformance --dry-run
cargo publish -p wasmos-runtime-conformance

cargo publish -p wasmos-runtime-wasmtime-v48 --dry-run
cargo publish -p wasmos-runtime-wasmtime-v48

cargo publish -p wasmos-runtime-wasmtime-edge --dry-run
cargo publish -p wasmos-runtime-wasmtime-edge

cargo publish -p wasmos-runtime-select --dry-run
cargo publish -p wasmos-runtime-select

# Optional:
cargo publish -p wasmos-runtime-differential --dry-run
cargo publish -p wasmos-runtime-differential
```

Rate limits apply (crates.io serialises new-crate creation);
in practice publish each within ~30s of the previous.

## Namespace ownership question

The `wasmos-*` crate names may or may not already be pre-reserved.
Cargo publish creates the name under the account of the first
publisher; if a different account holds one, ownership transfer is
needed first. Recommend:

- Check availability: `cargo search wasmos-runtime-api` (returns
  nothing if the name is free) and the crates.io UI at
  <https://crates.io/crates/wasmos-runtime-api>.
- If pre-reserved by a different tegmentum-org account, transfer or
  add owner: `cargo owner --add <team> wasmos-runtime-api`.

## Post-publish consumer migration

Once published, existing consumers switch from git-rev pins to
version constraints:

**datalink-dynlink-wasmos** (`~/git/datalink/crates/datalink-dynlink-wasmos/Cargo.toml`):

```diff
- wasmos-runtime-api = { git = "https://github.com/tegmentum/wasmos.git", rev = "cf60e256..." }
+ wasmos-runtime-api = "0.1"
```

**ducklink-host** (`~/git/ducklink/crates/ducklink-host/Cargo.toml`):

```diff
- wasmos-runtime-api = { git = "https://github.com/tegmentum/wasmos.git", rev = "cf60e256..." }
- wasmos-runtime-select = { git = "https://github.com/tegmentum/wasmos.git", rev = "cf60e256...", features = ["wasmtime-lts"] }
+ wasmos-runtime-api = "0.1"
+ wasmos-runtime-select = { version = "0.1", features = ["wasmtime-lts"] }
```

Same shape for future consumers. No more three-repo coordinated
rev pushes.
