# @vela/cli

The `vela` command-line interface. Ships six subcommands:

| Command | Purpose |
| --- | --- |
| `vela create <name>` | Scaffold a fresh Vela app from a template. |
| `vela add <name>` | Append canonical Vela deps to `package.json`. |
| `vela dev` | Thin wrapper around `vite dev` — passes flags through. |
| `vela inspect` | Text ASCII component graph of the current project. |
| `vela version` | Print the CLI version. |
| `vela init` | Legacy auth-showcase scaffold (§14.4.B — still supported). |

See [`docs/vela-strategy.md`](../../docs/vela-strategy.md#4-build-developer-tooling)
for the surrounding strategy sketch this CLI implements.

## Install

The CLI ships as a private workspace package (real npm publish story
is a follow-up). From inside the elena-wasm workspace:

```
pnpm install
pnpm -F @vela/cli build
alias vela="node $(pwd)/packages/cli/dist/bin.js"
```

Then `vela --help` works.

## `vela create <name>`

Scaffold a project. Interactive when args are omitted; fully
non-interactive with `--template` set.

```
vela create my-app --template minimal
vela create my-board --template kanban
vela create my-notes --template notion
vela create my-dashboard --template dashboard --dry-run
```

Templates: `minimal`, `kanban`, `dashboard`, `chat`, `github-viewer`,
`cms`, `notion` — each mirrors the shape of the corresponding
`examples/vela-*/` reference implementation.

Dep-range detection: when the target sits inside a pnpm workspace
that carries the Vela packages (i.e. inside the elena-wasm repo),
deps use `workspace:*`; otherwise `latest` (with a README note that
publishing is a future landing).

## `vela add <name>`

Append canonical Vela deps to the current project's `package.json`.
Never reaches the network unless `--install` is passed.

```
vela add auth           # @wasmos/auth + @vela/identity-local + @vela/authz-dev + @vela/auth-reactive
vela add dataset        # @wasmos/dataset + @vela/reactive
vela add router
vela add rich-text
vela add rich-text-collab   # with real CRDT via @wasmos/rich-text-doc-loro
vela add dashboard
vela add --install auth # append + shell out to `pnpm install`
vela add --list         # print the whole catalog
```

Full catalog: `auth`, `passkeys`, `oidc`, `enterprise-sso`, `dataset`,
`datatable`, `router`, `rich-text`, `rich-text-collab`, `dashboard`,
`visualization`, `blob-store`, `terminal`, `code-render`, `postgres`
(stub — future landing).

## `vela dev`

Thin wrapper around `vite dev`. Runs in the current directory;
prints a banner and forwards flags:

```
vela dev                # boots vite dev on the config's port
vela dev --port 5555    # override port
vela dev --host         # bind to 0.0.0.0
vela dev -- --cors      # forward extra args verbatim to vite
```

Runner strategy: prefers the local `node_modules/.bin/vite`, falls
back to `pnpm exec vite`, then `npx --no-install vite`.

## `vela inspect`

Text ASCII component graph of the current project — the first step
of the strategy doc's "Visual inspector" sketch. Reads
`package.json`, filters for `@wasmos/*` + `@vela/*` deps, groups
identity providers under `@wasmos/auth`, and prints an indented
tree.

```
$ cd examples/vela-kanban && vela inspect
@wasmos/example-vela-kanban
+-- @wasmos/auth  (auth runtime)
|   `-- @vela/identity-local  (identity provider)
+-- @wasmos/dataset  (data primitive)
+-- @vela/auth-reactive  (reactive runtime)
+-- @vela/reactive  (reactive runtime)
`-- @vela/router  (URL binding)
```

The browser-devtools visual inspector is a future landing.

## `vela init` (legacy)

Auth-showcase scaffold shipped in §14.4.B — wires `@wasmos/auth` +
one or more Phase-1 identity providers (local / passkeys / oidc /
enterprise-sso) + an authz provider. Still supported for existing
scripts that reference it; new users should prefer `vela create`.

```
vela init my-app --provider local --authz dev
vela init showcase --provider local,passkeys,oidc,enterprise-sso --authz dev
vela init tmp --provider local --dry-run
```

## Design notes

- **No commander/yargs.** The dispatcher is a hand-rolled arg parser
  (~70 LOC) — the shape is `vela <sub> [pos...] [--flags]` with `--`
  as passthrough terminator. See `src/argparse.ts`.
- **The catalog is in-crate.** `src/catalog.ts` — a real registry
  (fetched manifest) is future work.
- **Templates are string-templated.** No file-copy pipeline — one
  file per template flavor under `src/templates/*.ts`.
- **`vela inspect` is text-only.** Browser-devtools visual inspector
  is a separate landing (see strategy doc §4).
- **No new WIT interfaces.** Pure JS tooling.

## Tests

```
pnpm -F @vela/cli test
```

The suite covers argparse dispatch, per-template render, `create()`
disk writes, `add()` package.json mutation, `inspect` grouping +
rendering, `dev` runner injection, and the `examples/cli-scaffold-smoke/`
fixture byte-for-byte parity.

## See also

- [`PLAN.md §14.17`](../../PLAN.md) — this landing.
- [`docs/vela-strategy.md §4`](../../docs/vela-strategy.md) — the
  developer-tooling strategy sketch.
- [`examples/cli-scaffold-smoke/`](../../examples/cli-scaffold-smoke/)
  — golden fixture for the `minimal` template.
