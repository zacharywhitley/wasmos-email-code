# cli-scaffold-smoke

Scaffolded by `vela create` — the minimal template.

## Run

```
pnpm install
pnpm dev
# → http://localhost:5180
```

## Add pieces

The scaffold ships with just Vite + a placeholder `src/main.mjs`.
Use `vela add <name>` to append canonical Vela packages:

```
vela add auth        # @wasmos/auth + @vela/identity-local + @vela/authz-dev
vela add dataset     # @wasmos/dataset + @vela/reactive
vela add router      # @vela/router
vela add --list      # everything the CLI knows how to add
```

## Where to look

- `src/main.mjs` — ES-module entry mounted by `index.html`.
- `vite.config.mjs` — dev server + build config.
- `docs/vela-strategy.md` in the elena-wasm repo — the surrounding
  strategy the CLI is aligned to.
