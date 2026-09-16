# wasm-machine consolidation into wasmos

**Status:** Prep — no repo mutations yet. This document captures the
inventory and the exact command sequence a subsequent session will run
after the reader gives the go-ahead.

**Source repo:** `~/git/v86/` (local dir) →
`github.com/tegmentum/wasm-machine.git` (upstream) →
current branch `feat/webauthn`.
**Target:** `wasmos/wasm-machine/` (nested workspace, mirroring the
`fortunecookie/`, `girder/`, `wasm-cm/`, `wasm-continuity/`, `wasi-rs/`,
`vela-wasm/`, `wasmos-crdt/`, `browser-wit/` precedent).

## What is wasm-machine?

The repo ships two coupled substrates under one workspace:

- **`v86-*` crates** — a Wasm-native port of the v86 x86 emulator: core
  CPU + devices as a wasm32-wasip2/wasip3 component, plus host-side POSIX
  bridges and a wasmtime-backed filesystem host.
- **`webmachine-*` crates** — the sealed-artifact "WebMachine" system on
  top: a machine spec (kernel/rootfs/tools content-addressed), a
  daemon/controld/execd split that runs the machine locally or on a
  remote target, and a types crate binding them.

The `v86-fs-host` crate lives outside the workspace because it pins
wasmtime 47.0.2 to match zerofs-host, while the rest of the workspace
pins 46.0.1. wasmos itself pins 48.0.1.

## Why the nested-workspace pattern is the right target

Every consolidated peer in wasmos today (`fortunecookie`, `girder`,
`wasm-cm`, `wasm-continuity`, `wasmos-crdt`, `vela-wasm`, `browser-wit`,
`wasi-rs`, `wasi-fs-overlay`, `browser-wasi`) sits under wasmos's root
via a nested `[workspace]`, listed in the top-level `exclude = [...]` so
the outer `cargo build --workspace` walk doesn't descend. Each keeps its
own toolchain pins, edition, license, and workspace-package block; each
retargets outward path deps on import with a documented rule.

wasm-machine fits this pattern cleanly:

- Its edition-2024 + BSD-2-Clause `[workspace.package]` block doesn't
  need to match wasmos's (each nested workspace has its own).
- Its build recipes (`scripts/build-wasip3.sh`, custom `.cargo/config.toml`
  with per-target linker overrides, `plans/python-v86.json`) survive
  a subtree add without modification.

### Note on wasmtime pins (2026-09-16 update)

The original justification here cited wasm-machine's wasmtime 46/47
pins as a divergence that nesting isolated from wasmos's 48. That
divergence dissolved after follow-on-A landed
(`docs/design/wasm-machine-follow-on.md` § A, commit `76ef8db1`):
`webmachine-execd` — the workspace's only wasmtime consumer — moved
onto `wasmos-runtime-api`, and the workspace-level `wasmtime = "46.0.1"`
pin was dropped (follow-on-B, same commit as this doc's update).

The nested workspace still exists — but not for wasmtime-pin
isolation any more. `crates/v86-fs-host` remains excluded because
it privately pins wasmtime 47.0.2 to match its `zerofs-host`
sibling; that's a per-crate coupling to a specific downstream, not
a workspace-wide requirement. Every other member consumes
whatever runtime `wasmos-runtime-wasmtime-v48` provides in its own
dep graph.

## Outward path-dep retargeting

`git subtree add --prefix=wasm-machine …` places the tree one level
deeper than its current sibling position, so every `../` in a
consumed-outward path dep needs a `+1 ../` rewrite. The exact set:

| Consuming crate | Current path dep | Post-import path dep |
| --- | --- | --- |
| `wasm-machine/crates/v86-component` | `../../../wireguard-wasm/wireguard-core` | `../../../../wireguard-wasm/wireguard-core` |
| `wasm-machine/crates/v86-devices`   | `../../../wireguard-wasm/wireguard-core` | `../../../../wireguard-wasm/wireguard-core` |
| `wasm-machine/crates/webmachine-controld` | `../../../wireguard-wasm/wireguard-core` | `../../../../wireguard-wasm/wireguard-core` |
| `wasm-machine/crates/webmachine-controld` | `../../../passkey-server` | `../../../../passkey-server` |
| `wasm-machine/crates/webmachine-execd`    | `../../../wasmtime-wit` | `../../../../wasmtime-wit` |
| `wasm-machine/crates/v86-fs-host`   | `../../../zerofs-wasm/zerofs-host` | `../../../../zerofs-wasm/zerofs-host` |
| `wasm-machine/crates/v86-fs-host`   | `../../../ZeroFS/zerofs` | `../../../../ZeroFS/zerofs` |
| `wasm-machine/crates/v86-fs-host`   | `../../../slatedb/slatedb` | `../../../../slatedb/slatedb` |
| `wasm-machine/crates/v86-fs-host`   | `../../../slatedb/slatedb-common` | `../../../../slatedb/slatedb-common` |
| `wasm-machine/crates/v86-fs-host`   | `../../../slatedb/slatedb-txn-obj` | `../../../../slatedb/slatedb-txn-obj` |

Every retarget lands on a **still-sibling** repo of `~/git/`:
`wireguard-wasm`, `passkey-server`, `zerofs-wasm`, `ZeroFS`, `slatedb`.
Same convention wasmos already uses for `vela-wasm`'s `passkey-server`
consumer (see `vela-wasm/crates/identity-passkeys/Cargo.toml`) and
fortunecookie's `fc-issuer-server`.

## Outward path-dep that doesn't exist

`wasmtime-wit` (path `../../../wasmtime-wit`) — the crate isn't checked
out anywhere on the host. This is a pre-existing broken dep in v86 that
would surface at `cargo build`-time today; the consolidation doesn't
introduce it. Options:

- Leave as-is and treat the pre-existing failure as out of scope.
- Skip `webmachine-execd` from the workspace `members` list until the
  dep is resolved.
- Vendor `wasmtime-wit` alongside the retargeted deps if the user has a
  copy elsewhere on disk.

A decision needed from the user; the default is "leave as-is, note
in the commit message."

## Submodule handling

`~/git/v86/.gitmodules` has one entry:

```
[submodule "vendor/v86"]
    path = vendor/v86
    url = git@github.com:tegmentum/v86.git
```

`git subtree add` does **not** carry submodules across — the subtree's
tip commit references the submodule gitlink, but wasmos's own
`.gitmodules` remains empty. Post-import, options:

- **Absorb** — check out the submodule content once via `git submodule
  update --init`, then copy the tree in place and rewrite the gitlink
  to a normal tree. Loses upstream tracking but simplifies the working
  copy.
- **Register** — add the submodule to `wasmos/.gitmodules` at
  `wasm-machine/vendor/v86` and let contributors init it separately.
  Matches the existing v86 workflow.
- **Ignore** — mark `wasm-machine/vendor/v86` as `[submodule "…"]
  ignore = all` and let build recipes fail loudly when the vendored
  tree is absent.

A decision needed from the user. The v86 build recipes (v86-devices'
build.rs, etc.) may or may not need this vendored copy — a follow-on
step verifies before committing to one approach.

## Repo size

`~/git/v86/` is 2.5 GB total (1.8 GB `.git`, 3.5 MB `build/`, 7.8 MB
`vendor/`). A full-history `git subtree add` writes 1.8 GB into
wasmos's own object store; `--squash` writes only the tip tree
(~700 MB of source + docs + snapshots).

The wasmos convention (from the `wasm-cm`, `girder`, `wasm-continuity`
imports in the outer Cargo.toml comment history) has been **full
history**, so the subtree's per-file blame stays walkable.

A decision needed from the user. Default: full history to match
convention.

## The exact command sequence (once given the go-ahead)

```sh
# 0. Confirm working tree is clean.
cd ~/git/wasmos
git status --short  # must be empty

# 1. Fetch the source. `../v86` resolves against wasmos's parent dir.
#    Use the current source branch (feat/webauthn today), or a specific
#    tag/commit if the user picks one.
git subtree add --prefix=wasm-machine ../v86 feat/webauthn    # or --squash

# 2. Retarget outward path deps. Apply the table above via one sed
#    pass per file (5 crates × up to 5 rewrites):
sed -i.bak -E \
  -e 's|path = "\.\./\.\./\.\./(wireguard-wasm/wireguard-core)"|path = "../../../../\1"|g' \
  -e 's|path = "\.\./\.\./\.\./(passkey-server)"|path = "../../../../\1"|g' \
  -e 's|path = "\.\./\.\./\.\./(zerofs-wasm/zerofs-host)"|path = "../../../../\1"|g' \
  -e 's|path = "\.\./\.\./\.\./(ZeroFS/zerofs)"|path = "../../../../\1"|g' \
  -e 's|path = "\.\./\.\./\.\./(slatedb/[a-z-]*)"|path = "../../../../\1"|g' \
  -e 's|path = "\.\./\.\./\.\./(wasmtime-wit)"|path = "../../../../\1"|g' \
  wasm-machine/crates/*/Cargo.toml
find wasm-machine -name "*.bak" -delete

# 3. Add the exclude entry to wasmos's Cargo.toml (below wasi-fs-overlay
#    or another peer nested workspace). Comment block mirrors the
#    existing peers':
#
#      # Nested workspace — wasm-machine/ has its own [workspace] block
#      # (~12 crates: v86-{component,core,devices,host-shim,posix-*} +
#      # webmachine-{types,daemon,controld,execd}, plus the off-workspace
#      # v86-fs-host crate). Wasmtime 46.0.1 / 47.0.2 (fs-host) pins,
#      # separate from wasmos's 48.0.1. Outward path deps into still-
#      # sibling repos (wireguard-wasm, passkey-server, zerofs-wasm,
#      # ZeroFS, slatedb) were retargeted from "../../../<repo>/…" to
#      # "../../../../<repo>/…" on import. See
#      # docs/design/wasm-machine-consolidation.md.
#      "wasm-machine",

# 4. Handle the submodule per the decision above (absorb / register /
#    ignore).

# 5. Verify from a fresh cargo cache:
cd wasm-machine
cargo check --workspace       # walk the nested workspace
cd v86-fs-host && cargo check # the off-workspace crate

# 6. Commit the consolidation:
git commit -m "chore(wasm-machine): consolidate ~/git/v86/ as nested workspace"
```

## Verification checklist

The reader should confirm each item before the final commit:

- [ ] `git subtree add` succeeded and `wasm-machine/` exists.
- [ ] `wasm-machine/Cargo.toml` still has `wasmtime = "46.0.1"` (nested
      pin preserved).
- [ ] Every retargeted `path = "../../../../…"` resolves — pointed
      directory exists on disk.
- [ ] `cd wasm-machine && cargo check --workspace` builds without
      touching wasmos's other nested workspaces.
- [ ] The outer `cargo build --workspace` from wasmos's root does NOT
      descend into `wasm-machine/` (the `exclude` entry took effect).
- [ ] Submodule decision matches the recipes in `wasm-machine/scripts/`
      and any `build.rs` that reads `vendor/v86/`.

## Not in scope

- Bumping wasm-machine's wasmtime pins from 46/47 to 48. That's a
  substantial migration; the nested-workspace isolation is what makes
  the divergence tolerable during consolidation. A follow-up ADR
  proposes the bump when a workload asks.
- Renaming `webmachine-*` crates or `v86-*` crates. The names travel
  as-is; a rename lands as a separate refactor if the user chooses.
- Absorbing `wasmtime-wit` if the source isn't on disk. Leaving
  `webmachine-execd` with a broken outward dep is the default and can
  be fixed post-consolidation.
- Merging any of `wireguard-wasm`, `passkey-server`, `zerofs-wasm`,
  `ZeroFS`, `slatedb` into wasmos. Those stay sibling for now, matching
  the current convention.
