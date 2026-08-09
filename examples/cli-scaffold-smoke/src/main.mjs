// cli-scaffold-smoke — entry point.
//
// Extend from here. The recommended next steps:
//   - `vela add auth`        — @wasmos/auth + a Phase-1 identity provider.
//   - `vela add dataset`     — @wasmos/dataset write-side + @vela/reactive.
//   - `vela add router`      — @vela/router for URL binding.
//   - `vela add dashboard`   — .viz composition for analytics UIs.
//
// See https://github.com/tegmentum/elena-wasm/tree/main/examples for
// worked examples of each pattern.

const el = document.getElementById("output");
if (el) el.textContent = "hello from " + "cli-scaffold-smoke";
