// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Webpack 5 config for @tegmentum/zenoh-wasm.
//
// Config knobs that mattered:
//
//   1. `experiments.asyncWebAssembly: true` — Webpack 5 supports wasm
//      natively but only behind this experiment flag. Without it every
//      `.wasm` import throws "The 'javascript/auto' type is deprecated
//      for ...".
//
//   2. `experiments.topLevelAwait: true` — the wrapper's `Session.open`
//      chain uses top-level await via `await import('./raw.js')`. TLA
//      is opt-in in Webpack 5.
//
//   3. `module.rules[type: 'asset/resource']` for `.wasm` — Webpack
//      would happily compile `.wasm` as a WebAssembly module and try
//      to link imports; but the wrapper calls
//      `new URL('./session.core.wasm', import.meta.url)` and expects a
//      URL-of-asset-file, NOT a compiled module. `asset/resource`
//      emits the raw file and hands back its URL.
//
//   4. `module.parser.javascript.url: 'relative'` — tells Webpack to
//      leave `new URL(...)` calls that reference bundled assets alone,
//      emitting a relative URL rather than an absolute file:// path.
//
//   5. `resolve.symlinks: false` — the wrapper is installed via
//      `file:../../..`, which npm turns into a symlink. Webpack's
//      default `resolve.symlinks: true` follows the symlink and
//      resolves modules RELATIVE to the target (the wrapper's own
//      node_modules), which usually works but breaks preview2-shim
//      dedup. Setting it to `false` keeps the symlink-relative view.
//
//   6. `CopyWebpackPlugin` fallback — Webpack 5's URL-of-asset support
//      DOES work through the wrapper's `new URL(...)` calls, so this
//      plugin is a belt-and-suspenders no-op today. Kept as a
//      documented escape hatch: if a wrapper version stops using
//      import.meta.url, uncomment the copy pattern to hand-copy
//      runtime/wasm/*.wasm into dist/.

const path = require('node:path');
const webpack = require('webpack');
const HtmlWebpackPlugin = require('html-webpack-plugin');
// const CopyWebpackPlugin = require('copy-webpack-plugin');

module.exports = {
    mode: 'production',
    entry: './src/main.ts',
    experiments: {
        asyncWebAssembly: true,
        topLevelAwait: true,
    },
    output: {
        path: path.resolve(__dirname, 'dist'),
        filename: 'bundle.[contenthash].js',
        assetModuleFilename: 'assets/[name].[contenthash][ext]',
        clean: true,
    },
    resolve: {
        extensions: ['.ts', '.js'],
        symlinks: false,
    },
    module: {
        parser: {
            javascript: {
                url: 'relative',
            },
        },
        rules: [
            {
                test: /\.ts$/,
                loader: 'ts-loader',
                options: { transpileOnly: true },
                exclude: /node_modules/,
            },
            {
                // Emit the four session.core*.wasm files as assets and
                // resolve `new URL('./x.wasm', import.meta.url)` to
                // their emitted URLs.
                test: /\.wasm$/,
                type: 'asset/resource',
            },
        ],
    },
    plugins: [
        new HtmlWebpackPlugin({
            template: './index.html',
            inject: 'body',
        }),
        // Rewrite `import('node:fs/promises')` to a browser stub. The
        // jco-transpiled session.js contains an `if (isNode)`-guarded
        // dynamic import of `node:fs/promises` that Webpack tries to
        // resolve statically and fails on ("UnhandledSchemeError:
        // Reading from 'node:fs/promises' is not handled by plugins").
        // Vite externalizes it automatically; Webpack needs the hint.
        new webpack.NormalModuleReplacementPlugin(
            /^node:/,
            require.resolve('./src/node-scheme-stub.js'),
        ),
        // new CopyWebpackPlugin({
        //     patterns: [
        //         {
        //             from: path.resolve(
        //                 __dirname,
        //                 'node_modules/@tegmentum/zenoh-wasm/runtime/wasm/*.wasm'
        //             ),
        //             to: 'assets/[name][ext]',
        //         },
        //     ],
        // }),
    ],
    devServer: {
        hot: false,
        liveReload: false,
        port: 5176,
        static: {
            directory: path.resolve(__dirname, 'dist'),
        },
        headers: {
            // JSPI itself does not need cross-origin isolation; kept
            // here as a template for consumers who ALSO want SAB.
            // 'Cross-Origin-Opener-Policy': 'same-origin',
            // 'Cross-Origin-Embedder-Policy': 'require-corp',
        },
    },
    performance: {
        // The session.core3.wasm asset is ~6.6 MiB; Webpack's default
        // 244 KiB budget would fire a warning per build. Bumped to
        // 8 MiB so builds are quiet — real consumers should track
        // this with a size budget of their own.
        maxAssetSize: 8 * 1024 * 1024,
        maxEntrypointSize: 8 * 1024 * 1024,
    },
    // Silence dynamic-import warnings from the wrapper's
    // `await import('../runtime/wasm/session.js')` — the target IS in
    // the graph via asyncWebAssembly + the wrapper's package layout.
    ignoreWarnings: [
        {
            module: /session\.js$/,
            message: /Critical dependency:/,
        },
        {
            module: /raw\.js$/,
            message: /Critical dependency:/,
        },
    ],
};
