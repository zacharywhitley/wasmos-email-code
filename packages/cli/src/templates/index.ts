// Template dispatch for `vela create`.
//
// Each `createTemplate<Foo>` returns a flat file list — the same
// `RenderedFile[]` shape `init.ts` uses. The caller writes them out
// to disk (or diffs them for tests).
//
// Version-range strategy: when the target dir sits inside a pnpm
// workspace that carries the Vela packages, `workspace:*` links
// resolve to the co-checked-out source (what elena-wasm contributors
// want). Outside such a workspace the range becomes `latest` — with
// a note in the README that publishing is a follow-up landing, so
// `pnpm install` will 404 until then.
//
// Templates are string-templated (not file-copied from `examples/*`)
// deliberately: the substitutions the create step needs (project
// name, dep ranges, port) are trivial with template literals; a
// file-copy pipeline would be more code and no clearer.

import type { RenderedFile } from "../init.js";
import { createMinimalTemplate } from "./minimal.js";
import { createKanbanTemplate } from "./kanban.js";
import { createDashboardTemplate } from "./dashboard.js";
import { createChatTemplate } from "./chat.js";
import { createGithubViewerTemplate } from "./github-viewer.js";
import { createCmsTemplate } from "./cms.js";
import { createNotionTemplate } from "./notion.js";

/** The seven template flavors `vela create --template <name>` accepts. */
export const ALL_TEMPLATES = [
  "minimal",
  "kanban",
  "dashboard",
  "chat",
  "github-viewer",
  "cms",
  "notion",
] as const;
export type TemplateName = (typeof ALL_TEMPLATES)[number];

/** Which dep-range flavor to render. See file header for the rules. */
export type DepRange = "workspace" | "latest";

/** Options every template renderer accepts. */
export interface TemplateRenderOptions {
  projectName: string;
  depRange: DepRange;
}

/**
 * Render the file tree for a given template. Pure function — no
 * filesystem or network I/O; deterministic; unit-testable.
 */
export function renderTemplate(
  template: TemplateName,
  opts: TemplateRenderOptions,
): RenderedFile[] {
  switch (template) {
    case "minimal":
      return createMinimalTemplate(opts);
    case "kanban":
      return createKanbanTemplate(opts);
    case "dashboard":
      return createDashboardTemplate(opts);
    case "chat":
      return createChatTemplate(opts);
    case "github-viewer":
      return createGithubViewerTemplate(opts);
    case "cms":
      return createCmsTemplate(opts);
    case "notion":
      return createNotionTemplate(opts);
    default: {
      const _exhaustive: never = template;
      void _exhaustive;
      throw new Error(`unknown template ${JSON.stringify(template)}`);
    }
  }
}

/**
 * Map `depRange === "workspace" | "latest"` to the actual version
 * string a package.json dependency entry should carry. Shared by all
 * templates so switching the range flavor is a one-line change here
 * rather than sprinkled through seven files.
 */
export function rangeFor(depRange: DepRange): string {
  return depRange === "workspace" ? "workspace:*" : "latest";
}

/** The Vite pin every template uses. Bump in lockstep with examples. */
export const VITE_VERSION = "^6.4.3";

/** Standard `.gitignore` every template ships. */
export const GITIGNORE = "node_modules\ndist\n.env\n.DS_Store\n";
