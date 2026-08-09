// The `dashboard` template — mirrors `examples/vela-dashboard/`.
//
// A .viz-composition analytics dashboard: four panel .viz files +
// one .dashboard.viz composer, mounted via @vela/dashboard on top of
// @wasmos/dataset (mock provider) + @wasmos/visualization(-ir) for
// the chart layer. Scaffold ships the deps + a placeholder entry;
// the reference example under `examples/vela-dashboard/` has the
// full seed + build-dashboard script.

import type { RenderedFile } from "../init.js";
import { GITIGNORE, VITE_VERSION, rangeFor, type TemplateRenderOptions } from "./index.js";
import { depRangeNote } from "./kanban.js";

const PORT = 5312;

export function createDashboardTemplate(
  opts: TemplateRenderOptions,
): RenderedFile[] {
  const { projectName, depRange } = opts;
  const range = rangeFor(depRange);
  return [
    {
      path: "package.json",
      contents:
        JSON.stringify(
          {
            name: projectName,
            version: "0.1.0",
            private: true,
            type: "module",
            scripts: {
              dev: `vite --host --port ${PORT} --strictPort`,
              start: `vite --host --port ${PORT} --strictPort`,
              build: "vite build",
              preview: `vite preview --port ${PORT} --strictPort`,
            },
            dependencies: {
              "@vela/dashboard": range,
              "@vela/router": range,
              "@wasmos/dataset": range,
              "@wasmos/visualization": range,
              "@wasmos/visualization-ir": range,
            },
            devDependencies: { vite: VITE_VERSION },
          },
          null,
          2,
        ) + "\n",
    },
    {
      path: "vite.config.mjs",
      contents: `import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));

export default defineConfig({
  root: HERE,
  server: { port: ${PORT}, strictPort: true },
  build: {
    target: "esnext",
    outDir: resolve(HERE, "dist"),
    emptyOutDir: true,
  },
});
`,
    },
    {
      path: "index.html",
      contents: `<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>${projectName} — Vela dashboard</title>
  </head>
  <body>
    <h1>${projectName}</h1>
    <div id="dashboard" data-testid="dashboard"></div>
    <script type="module" src="/src/main.mjs"></script>
  </body>
</html>
`,
    },
    {
      path: "src/main.mjs",
      contents: `// ${projectName} — dashboard starter.
//
// The reference example under \`examples/vela-dashboard/\` composes
// four .viz panels via a .dashboard.viz descriptor. Copy \`viz/*\`
// and \`scripts/build-dashboard.mjs\` from there to reproduce it.
document.getElementById("dashboard").textContent =
  "dashboard starter — see examples/vela-dashboard for the full wire-up.";
`,
    },
    {
      path: "README.md",
      contents: `# ${projectName}

Scaffolded by \`vela create --template dashboard\`.

## Run

\`\`\`
pnpm install
pnpm dev
# → http://localhost:${PORT}
\`\`\`

## Reference example

Full shape: \`examples/vela-dashboard/\` in the elena-wasm repo —
four .viz panels, one .dashboard.viz composer, JS-side aggregations
over seed rows.
${depRangeNote(depRange)}
`,
    },
    { path: ".gitignore", contents: GITIGNORE },
  ];
}
