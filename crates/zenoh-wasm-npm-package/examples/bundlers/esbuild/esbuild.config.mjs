// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// esbuild config for @tegmentum/zenoh-wasm.
//
// Config knobs that mattered:
//
//   1. `loader: { '.wasm': 'file' }` — the wrapper's transpiled JS
//      calls `new URL('./session.core.wasm', import.meta.url)`. esbuild
//      recognises this pattern and emits the wasm as an asset only if
//      told to treat `.wasm` files as `file` (not the default `binary`,
//      which would inline them as base64 blobs — inflating the bundle
//      by ~35%).
//
//   2. `assetNames: 'assets/[name]-[hash]'` — mirrors the Vite/
//      Webpack layout so the runtime `dist/` shape is portable
//      between bundlers.
//
//   3. `platform: 'browser'` + `format: 'esm'` — required for TLA and
//      the wrapper's `import.meta.url` semantics. esbuild's Node
//      platform would try to preserve the `node:fs/promises` import
//      as a real require.
//
//   4. `target: 'esnext'` — the wrapper uses `WebAssembly.Suspending`
//      and top-level await; anything below esnext gets the TLA
//      polyfill inserted, which conflicts with the wrapper's own
//      TLA graph.
//
//   5. `external: ['node:*']` — the wrapper's session.js has an
//      `if (isNode) await import('node:fs/promises')` inside an
//      `isNode` guard. esbuild would try to bundle it; marking the
//      `node:` scheme external tells it "leave this alone, the
//      runtime will handle it". In practice the runtime never hits
//      that branch because `isNode === false` in a browser.
//
//   6. Custom `wasm-copy` plugin — esbuild's file loader emits assets
//      into the output directory with hashed names, but ONLY for
//      URL-of-asset patterns esbuild's own parser recognises
//      (`new URL('./x', import.meta.url)`). The wrapper's usage is
//      recognised, but this plugin ALSO copies the transpiled
//      session.js's four wasm siblings verbatim into `dist/` as an
//      extra safety net for esbuild versions that stop resolving the
//      pattern.

import * as esbuild from 'esbuild';
import * as fs from 'node:fs/promises';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const OUT_DIR = path.resolve(__dirname, 'dist');

// Load-bearing: the four `session.core*.wasm` files must be reachable
// from the emitted `main.js` via a SIBLING relative URL. The wrapper
// bakes `new URL('./session.core.wasm', import.meta.url)` into
// `main.js` when esbuild inlines the transpiled session.js source;
// `import.meta.url` at runtime resolves to `dist/main.js`, so the
// wasm files must live at `dist/session.core*.wasm`.
//
// esbuild's `file` loader recognises `new URL(...)` in some cases and
// emits the asset with a hashed name, but the wrapper's use lives
// inside a transitive dependency's transpiled output and the pattern
// recognition is fragile. Copying the four files verbatim into the
// output root is a small, deterministic guarantee.
const wasmCopyPlugin = {
    name: 'wasm-copy',
    setup(build) {
        build.onEnd(async () => {
            const wasmSrcDir = path.resolve(
                __dirname,
                'node_modules/@tegmentum/zenoh-wasm/runtime/wasm',
            );
            await fs.mkdir(OUT_DIR, { recursive: true });
            for (const name of [
                'session.core.wasm',
                'session.core2.wasm',
                'session.core3.wasm',
                'session.core4.wasm',
            ]) {
                const src = path.join(wasmSrcDir, name);
                const dst = path.join(OUT_DIR, name);
                try {
                    await fs.copyFile(src, dst);
                } catch (err) {
                    console.warn(`wasm-copy: skipped ${name}: ${err.message}`);
                }
            }
        });
    },
};

const config = {
    entryPoints: ['src/main.ts'],
    outdir: OUT_DIR,
    bundle: true,
    minify: true,
    sourcemap: true,
    platform: 'browser',
    format: 'esm',
    target: 'esnext',
    // Load-bearing: `.wasm` as `file` (URL-of-asset) NOT `binary`
    // (base64 inline). Kept for any direct `import wasmUrl from
    // './x.wasm'` a consumer might add; the four wrapper wasm files
    // land via the `wasm-copy` plugin instead (see comment there).
    loader: {
        '.wasm': 'file',
    },
    assetNames: '[name]-[hash]',
    external: ['node:*'],
    logLevel: 'info',
    plugins: [wasmCopyPlugin],
};

async function copyIndexHtml() {
    // esbuild does not have a built-in "copy HTML with script tag" step,
    // so we synthesise it here. The emitted main-<hash>.js is discovered
    // via metafile.
    const result = await esbuild.build({ ...config, metafile: true, write: true });
    const outputs = result.metafile?.outputs || {};
    const mainJs = Object.keys(outputs).find(
        (o) => o.endsWith('.js') && !o.endsWith('.map'),
    );
    if (!mainJs) throw new Error('esbuild produced no main js');
    const rel = path.relative(OUT_DIR, path.resolve(process.cwd(), mainJs));
    const html = (await fs.readFile('index.html', 'utf-8')).replace(
        /<!--\s*@@BUNDLE@@\s*-->/,
        `<script type="module" src="/${rel}"></script>`,
    );
    await fs.writeFile(path.join(OUT_DIR, 'index.html'), html);
    console.log(`[esbuild] wrote index.html referencing ${rel}`);
    return result;
}

if (process.argv.includes('--serve')) {
    const ctx = await esbuild.context(config);
    await ctx.watch();
    const { host, port } = await ctx.serve({ servedir: OUT_DIR, port: 5177 });
    // Also copy the index.html once (serve doesn't run onEnd's copy step
    // reliably for the first request).
    await copyIndexHtml();
    console.log(`[esbuild] serving http://${host}:${port} (Ctrl-C to stop)`);
} else {
    await copyIndexHtml();
    console.log('[esbuild] build complete → dist/');
}
