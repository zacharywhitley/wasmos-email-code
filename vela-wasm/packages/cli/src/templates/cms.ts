// The `cms` template — mirrors `examples/vela-cms/`.

import type { RenderedFile } from "../init.js";
import { GITIGNORE, VITE_VERSION, rangeFor, type TemplateRenderOptions } from "./index.js";
import { depRangeNote } from "./kanban.js";

const PORT = 5319;

export function createCmsTemplate(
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
              "@vela/auth-reactive": range,
              "@vela/code-render": range,
              "@vela/identity-local": range,
              "@vela/reactive": range,
              "@vela/rich-text": range,
              "@vela/router": range,
              "@wasmos/auth": range,
              "@wasmos/blob-store": range,
              "@wasmos/dataset": range,
              "@wasmos/rich-text-doc": range,
              lexical: "^0.24.0",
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
    <title>${projectName} — Vela CMS</title>
  </head>
  <body>
    <h1>${projectName}</h1>
    <div id="app" data-testid="app"></div>
    <script type="module" src="/src/main.mjs"></script>
  </body>
</html>
`,
    },
    {
      path: "src/main.mjs",
      contents: `// ${projectName} — cms starter.
// Reference example: examples/vela-cms/.
document.getElementById("app").textContent =
  "cms starter — see examples/vela-cms for the full wire-up.";
`,
    },
    {
      path: "README.md",
      contents: `# ${projectName}

Scaffolded by \`vela create --template cms\`.

## Run

\`\`\`
pnpm install
pnpm dev
# → http://localhost:${PORT}
\`\`\`

## Reference example

Full shape: \`examples/vela-cms/\` — article list + block-based
editor (@vela/rich-text) + drag-drop image upload
(@wasmos/blob-store) + publish workflow gated by the D-017 policy DSL.
${depRangeNote(depRange)}
`,
    },
    { path: ".gitignore", contents: GITIGNORE },
  ];
}
