# Nested-workspace pattern for upstream native vendor trees

**Status:** convention. Codifies what `wasm-machine/vendor/v86/`
already does implicitly (`de45534d`, 2026-09-16) and what
`tpm-wasm/libtpms-wasm/vendor/` will do on import. Every future
nested workspace that stitches an upstream C / C++ / toolchain
tree into a `.wasm` component should follow this shape.

## What this is about

Some wasmos nested workspaces are pure Rust (wasi-rs, wasm-cm,
tvm-wasm, wasm-continuity). Others produce a `.wasm` component
from an upstream native source tree via a non-cargo toolchain:

- `wasm-machine/` — v86 x86 emulator, C sources compiled with
  emscripten / wasi-sdk.
- `tpm-wasm/libtpms-wasm/` — libtpms + openssl, C sources
  compiled with wasi-sdk-32.

The pattern below is what these two — and every subsequent import
of the same shape — should look like inside wasmos. It defines
where each *kind* of file lives, so a reader landing in one of
these directories doesn't have to reverse-engineer the rules from
git history.

## Storage rules

| Kind of file | Storage in wasmos | Rationale |
| --- | --- | --- |
| Wrapper: Makefile, build/setup scripts, C shims, WIT, tests, Rust wrappers | in-tree under `<nested>/<name>/` | authored code; versioned with wasmos |
| Upstream C / C++ source (owned or forked) | **git submodule** at `<nested>/<name>/vendor/<upstream>/`, entry in wasmos root `.gitmodules` | tracks upstream verbatim; doesn't bloat wasmos's own object database; pin is explicit at a specific sha |
| Upstream C / C++ source (unforked plain extract) | **gitignored**, fetched by `scripts/fetch.sh` (or equivalent) | plain source-tarball extract; a submodule would be pointless if we don't fork; pin lives in the fetch script |
| SDK / toolchain (wasi-sdk-32, emscripten, wasmtime CLI binaries) | **gitignored**, fetched by `scripts/setup-*.sh` | binary toolchain, not source; reproducibility via the setup script + a checked-in version pin |
| Build outputs (`build/`, `dist/`, `target/`) | **gitignored** | derived; regenerable from the wrapper + vendor + toolchain |
| Frozen `.wasm` artifacts we don't build in-tree | committed with `.gitignore` whitelist (`!path/to/*.wasm`) | opaque input we treat as source; precedent: `crates/wasmos-binaryen-component-embed/vendor/*.wasm` |

Everything the wrapper needs at build time either lives in-tree,
lives behind a submodule pin, or comes from a scripted fetch.
Nothing is "just happens to be on the maintainer's disk."

## Why submodule instead of subtree for the upstream C source

Two reasons.

**History size.** `git subtree add` of a 32 MB upstream source
(libtpms) or a 400 MB toolchain (wasi-sdk-32) copies every object
into wasmos's own history and every future clone pays that cost
forever. A submodule adds a single gitlink; `git submodule update
--init` is the opt-in cost, only paid by developers who actually
build the native component.

**Re-sync.** When libtpms cuts a new release, `cd
tpm-wasm/libtpms-wasm/vendor/libtpms && git fetch && git checkout
v0.11.0 && cd - && git add ...` bumps the pin cleanly in one
commit. A subtree merge would replay every upstream commit into
wasmos's history — noisy, and it fights `git blame` on our own
wrapper code.

Precedent: `wasm-machine/vendor/v86/` is a submodule at
`https://github.com/tegmentum/v86.git`, and
`tvm-wasm/vendor/tvm-wasm/` is a submodule at
`https://github.com/tegmentum/tvm-wasm.git` (used as an
upstream-tracking pointer, not as build input). Both entries
are in wasmos's root `.gitmodules`.

## When to gitignore + fetch instead of submodule

If wasmos doesn't fork or contribute back to the upstream — i.e.
the upstream tree is a plain source-tarball extract from a
release, unchanged — a submodule adds ceremony for no benefit.
The version pin lives in `scripts/fetch.sh` (a sha256 + URL) and
`git status` in the vendor directory would show nothing useful.

libtpms-wasm's `vendor/openssl/` is exactly this shape today:
an extracted openssl source tree from an upstream release, no
`.git` directory, no local patches. On import to wasmos it stays
gitignored + fetched.

The SDK case (wasi-sdk-32) is the same reasoning taken further:
it's a **binary** toolchain, not source at all. Always fetched,
never tracked.

## The whitelist escape hatch for `.wasm` inputs

Some nested workspaces treat a prebuilt `.wasm` as source — an
opaque input they don't rebuild. `.gitignore` supports this with
a whitelist:

```
# wasmos root .gitignore, existing precedent:
target/
# preserve the verbatim vendor.
!crates/wasmos-binaryen-component-embed/vendor/*.wasm
```

Use for reactor adapters (`wasi_snapshot_preview1.reactor.wasm`,
52 KB in libtpms-wasm), for prebuilt component adapters, for
anything small enough that rebuilding it in-tree isn't worth the
toolchain cost.

## What lives at the wasmos root vs. the nested workspace

**wasmos root:**

- `.gitmodules` — every submodule entry across all nested
  workspaces, with `path = <nested>/<name>/vendor/<upstream>`.
- `.gitignore` — any whitelist entries for committed `.wasm`
  inputs that would otherwise be caught by broader rules; any
  cross-workspace gitignore of `vendor/` roots that need to
  match multiple nested workspaces at once (rare — usually the
  nested workspace's own `.gitignore` suffices).
- `Cargo.toml` `exclude = [...]` — the nested workspace prefix.

**Nested workspace (`<nested>/<name>/`):**

- `.gitignore` — `build/`, `dist/`, `target/`, `vendor/<name>/`
  entries for the fetched (non-submodule) trees.
- `Cargo.toml` `[workspace]` — the nested workspace root.
- `scripts/fetch.sh` — the source-tarball extractor for anything
  in `vendor/` that isn't a submodule.
- `scripts/setup-*.sh` — the toolchain installer.
- `Makefile` — the non-cargo build. Uses submodule sources by
  their fixed path (`vendor/<upstream>/…`), fetched sources by
  the same, and the toolchain by an env var the setup script
  exports.

## Recipe: adding a new native-vendor nested workspace

Assume you're importing `~/git/foo-wasm/` — a wrapper for
upstream `foo` and `bar` C libraries plus a `foo-sdk` toolchain
download.

1. **Prep the source repo.** In `~/git/foo-wasm/`:
   - Confirm the working tree is clean.
   - Confirm `.gitignore` excludes `vendor/`, `build/`, `dist/`.
     (If `vendor/foo/` is currently tracked but shouldn't be,
     move it out of the tree or run `git rm -r --cached
     vendor/foo` on a prep branch.)
   - Confirm `scripts/fetch.sh` and `scripts/setup-foo-sdk.sh`
     exist and are reproducible.

2. **Subtree import into wasmos.** From `~/git/wasmos/` on a
   clean working tree:
   ```sh
   git subtree add --prefix=<nested>/foo-wasm ../foo-wasm main
   ```
   Only tracked files come across. `vendor/`, `build/`, `dist/`
   don't enter wasmos history.

3. **Decide per vendor subdir:**
   - `vendor/foo/` — if wasmos owns / forks / contributes to
     `foo`: add as a submodule.
   - `vendor/bar/` — if it's an unmodified upstream extract:
     leave gitignored, keep the fetch script.
   - `vendor/foo-sdk/` — always gitignored, always fetched.

4. **Add submodule entries** to wasmos's root `.gitmodules` for
   each vendor subdir that got option-A above:
   ```
   [submodule "<nested>/foo-wasm/vendor/foo"]
       path = <nested>/foo-wasm/vendor/foo
       url = https://github.com/tegmentum/foo.git
   ```
   Then `git submodule add <url> <path>` and commit the gitlink
   at the specific sha (usually a release tag).

5. **Wire into wasmos root `Cargo.toml`** `exclude = [...]` with
   the tvm-wasm-style docstring (date, subtree invocation used,
   member list, submodule note, "See
   docs/design/foo-wasm-consolidation.md.").

6. **Write the consolidation doc** at
   `docs/design/foo-wasm-consolidation.md` following the
   tvm-wasm / wasm-machine template. Explicitly reference this
   document for the vendor storage decision so future readers
   don't have to re-derive it.

## Second-order rules

- **Wrapper depends on submodule pins, not floating master.** The
  wrapper's Makefile references `vendor/foo/`, and the wasmos
  gitlink pins that submodule to a specific sha. A `foo` upstream
  release doesn't silently roll wasmos forward — someone commits
  the submodule bump.

- **Every fetch script is idempotent and offline-friendly-ish.**
  `scripts/fetch.sh` should be a no-op when the target tree
  already exists at the expected sha256. `scripts/setup-*.sh`
  should skip the download when the toolchain is already installed
  at the expected version. Both should print what they'd fetch
  before fetching, so a reader can pre-populate a cache.

- **Never let the wrapper reach outside its nested workspace for
  vendor input.** No `../../../other-workspace/vendor/…` shortcuts.
  If two nested workspaces need the same upstream, they each get
  their own submodule (they'll usually pin different shas anyway).

- **The `.wasm` output of the nested build lives in `dist/`** (or
  `target/`) and is **not** committed — the wasmos consumer that
  needs it either builds on-demand or points at a released
  artifact via a URL + sha.

## Failure modes we've already hit

- **Committing a fetched extract by accident.** If `.gitignore`
  doesn't cover `vendor/`, `git add .` will happily sweep up
  hundreds of MB of extracted source. Precedent (avoided):
  libtpms-wasm's `vendor/openssl/` (98 MB) and `vendor/wasi-sdk-32/`
  (432 MB) were gitignored from day one in the source repo, so the
  subtree import inherits the exclusion for free.

- **Toolchain drift across nested workspaces.** wasm-machine uses
  wasi-sdk-22 in one place, libtpms-wasm uses wasi-sdk-32. Each
  nested workspace's `scripts/setup-*.sh` pins its own version;
  there's no wasmos-wide "the wasi-sdk." Live with the drift,
  or bump both on the same commit when reconciling.

- **Submodule pointer for a WIT dep collapses on consolidation.**
  When two nested workspaces both bring in a common WIT package
  as a submodule (as libtpms-wasm's `wit/` and vtpm-wasm's
  `tpm-wit/` both pointed at `tegmentum/tpm-wit`), post-import
  they should collapse to a single in-tree WIT copy at the
  nested-workspace root (`<nested>/wit/`) and the individual
  submodule pointers get dropped. See tpm-wasm consolidation for
  a worked example.

## Where this is used today

- `wasm-machine/vendor/v86/` — the original instance
  (`de45534d`, 2026-09-16). See
  `docs/design/wasm-machine-consolidation.md` and the follow-on
  doc for the retargeting history.
- `tpm-wasm/libtpms-wasm/vendor/{libtpms,openssl,wasi-sdk-32}` —
  the second instance (in-flight). See
  `docs/design/tpm-wasm-consolidation.md` when it lands.
- `tvm-wasm/vendor/tvm-wasm/` — a variant: submodule used as an
  upstream-tracking pointer rather than as build input. Same
  entry shape in `.gitmodules`, no build wiring depends on it.

Future imports touching upstream native source should either
follow this pattern or amend this document to explain the
deviation.
