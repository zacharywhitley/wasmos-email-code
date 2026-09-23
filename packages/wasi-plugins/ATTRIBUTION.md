# Attribution

The WASI Preview 2 plugin implementations under `src/plugins/`, together
with the minimal polyfill shell (`src/core/`, `src/plugins/plugin-base.ts`)
and the shared error / handle-registry primitives (`src/shared/`), are
ported verbatim from
[`@tegmentum/wasi-polyfill`](https://github.com/tegmentum/wasi-polyfill)
at commit-set current as of 2026-08-15. Only inter-file import paths were
adjusted to match this package's directory layout; behavior is otherwise
identical to the upstream `src/wasip2/{core,plugins}/*` and `src/shared/*`
files.

Ported subtrees:

- `src/wasip2/plugins/cli/` (all files)
- `src/wasip2/plugins/clocks/{index,plugin,impl-date,impl-performance,impl-virtual}.ts`
- `src/wasip2/plugins/io/` (all files)
- `src/wasip2/plugins/filesystem/{index,plugin,preopens,types,impl-memory}.ts`
  (`impl-opfs.ts`, `impl-idb.ts`, `impl-overlay.ts` are not brought over —
  the vela-wasm runtime-guest lane exercises only the in-memory backend)
- `src/wasip2/plugins/random/{index,plugin,impl-crypto,impl-insecure,impl-seeded}.ts`
- `src/wasip2/plugins/webauthn-bridge/{index,plugin,adapter}.ts` (added
  2026-09-23 for the `@vela/identity-passkeys/pkcs11-mode` consumer,
  which previously reached upstream `@tegmentum/wasi-polyfill` for
  this plugin only)
- `src/wasip2/plugins/plugin-base.ts`
- `src/wasip2/core/{types,plugin-registry,resource-context,policy}.ts`
- `src/wasip2/core/polyfill.ts` (trimmed: jco-compat resource-class bridge
  and the `forComponent` / `forManifest` methods, both unused by the
  runtime-guest bridge, were removed to keep the surface narrow)
- `src/wasip2/runtime/provider.ts` (only `VirtualClock` + `SeededRandom`,
  the concrete deps of the virtual-clock and seeded-random impls)
- `src/shared/registry.ts` (only `HandleRegistry`)
- `src/shared/errors.ts` (only the wasip2-visible types)

Upstream copyright & license:

```
MIT License

Copyright (c) 2026 Tegmentum

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
