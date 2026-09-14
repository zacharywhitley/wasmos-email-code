// @vela/reactive/auto-boot — the side-effectful entry.
//
// Import this subpath (or load it via a `<script>` tag pointing at
// the pre-built bundle) to have the DSL scanner run automatically on
// `DOMContentLoaded`. Every other subpath in this package is
// side-effect-free so tree-shaking works for callers that want just
// the JS API.
//
// The one-liner story:
//
//   <script type="module" src="/vela-reactive.js"></script>
//
// where `vela-reactive.js` is a bundle whose entry re-exports from
// `@vela/reactive/auto-boot`. Marked in `package.json` under
// `sideEffects` so bundlers preserve it.

import { installReactiveOnBoot } from "./bootstrap.js";

installReactiveOnBoot();
