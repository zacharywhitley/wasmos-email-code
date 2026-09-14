// The `vela inspect` command.
//
// v0.1 = text-only ASCII component graph. Walks the current
// project's `package.json`, filters for Vela-shaped deps, and emits
// an indented tree matching the sketch in docs/vela-strategy.md §4:
//
//   my-app
//    +-- @wasmos/dataset       (data primitive)
//    +-- @vela/dashboard       (composition)
//    +-- @vela/router          (URL binding)
//    +-- @wasmos/auth          (identity capability)
//         +-- @vela/identity-local
//
// The visual (browser-devtools) inspector the strategy doc gestures
// at is a separate landing. See the doc for that shape.

import { readFile, access } from "node:fs/promises";
import { join, resolve } from "node:path";

/** One line of the printed graph. */
export interface InspectNode {
  /** The dep name. */
  name: string;
  /** The category — used for the parenthetical annotation. */
  kind: InspectKind;
  /** Immediate children (nested Vela deps this one implies). */
  children: InspectNode[];
}

/** Category — the parenthetical after the dep name. */
export type InspectKind =
  | "root"
  | "auth-runtime"
  | "auth-identity"
  | "auth-authz"
  | "data-primitive"
  | "reactive"
  | "router"
  | "composition"
  | "chart"
  | "storage"
  | "editor"
  | "editor-doc"
  | "code-render"
  | "vela"
  | "other";

/**
 * Read a package.json and build the inspect tree. Only Vela-shaped
 * deps (`@vela/*` + `@wasmos/*`) appear — other deps are elided so
 * the tree stays focused on the Vela shape.
 */
export async function inspectProject(
  projectPath: string,
): Promise<InspectNode> {
  const pkgPath = join(projectPath, "package.json");
  let raw: string;
  try {
    raw = await readFile(pkgPath, "utf8");
  } catch (e) {
    throw new Error(
      `vela inspect: could not read ${pkgPath} (${(e as Error).message})`,
    );
  }
  let pkg: Record<string, unknown>;
  try {
    pkg = JSON.parse(raw) as Record<string, unknown>;
  } catch (e) {
    throw new Error(
      `vela inspect: ${pkgPath} is not valid JSON (${(e as Error).message})`,
    );
  }
  const projectName =
    typeof pkg["name"] === "string" ? (pkg["name"] as string) : "app";
  const deps: Record<string, string> = {
    ...(pkg["dependencies"] as Record<string, string> | undefined),
    ...(pkg["devDependencies"] as Record<string, string> | undefined),
  };
  return buildTree(projectName, deps, projectPath);
}

/**
 * Given a name + a full deps map, assemble the inspect tree.
 * Exposed as a pure function so tests can drive it without touching
 * the filesystem.
 */
export async function buildTree(
  projectName: string,
  deps: Record<string, string>,
  projectPath?: string,
): Promise<InspectNode> {
  const velaDeps = Object.keys(deps)
    .filter((k) => k.startsWith("@vela/") || k.startsWith("@wasmos/"))
    .sort();

  // Group deps into buckets to render the tree hierarchically.
  const authRuntime = velaDeps.filter((d) => d === "@wasmos/auth");
  const identities = velaDeps.filter((d) => d.startsWith("@vela/identity-"));
  const authz = velaDeps.filter((d) => d.startsWith("@vela/authz-"));
  const dataset = velaDeps.filter((d) => d === "@wasmos/dataset");
  const blobStore = velaDeps.filter((d) => d === "@wasmos/blob-store");
  const richTextDoc = velaDeps.filter((d) => d.startsWith("@wasmos/rich-text-doc"));
  const reactive = velaDeps.filter((d) => d === "@vela/reactive" || d === "@vela/auth-reactive");
  const router = velaDeps.filter((d) => d === "@vela/router");
  const composition = velaDeps.filter(
    (d) => d === "@vela/dashboard" || d === "@vela/rich-text",
  );
  const codeRender = velaDeps.filter((d) => d === "@vela/code-render");
  const viz = velaDeps.filter((d) => d.startsWith("@wasmos/visualization"));

  const known = new Set([
    ...authRuntime,
    ...identities,
    ...authz,
    ...dataset,
    ...blobStore,
    ...richTextDoc,
    ...reactive,
    ...router,
    ...composition,
    ...codeRender,
    ...viz,
  ]);
  const other = velaDeps.filter((d) => !known.has(d));

  const children: InspectNode[] = [];

  if (authRuntime.length > 0) {
    const node: InspectNode = {
      name: "@wasmos/auth",
      kind: "auth-runtime",
      children: [
        ...identities.map((d) => leaf(d, "auth-identity")),
        ...authz.map((d) => leaf(d, "auth-authz")),
      ],
    };
    children.push(node);
  } else {
    // Standalone identity providers / authz without the auth runtime
    // — surface anyway so the user sees them in the graph.
    for (const d of identities) children.push(leaf(d, "auth-identity"));
    for (const d of authz) children.push(leaf(d, "auth-authz"));
  }

  for (const d of dataset) children.push(leaf(d, "data-primitive"));
  for (const d of blobStore) children.push(leaf(d, "storage"));
  for (const d of richTextDoc) children.push(leaf(d, "editor-doc"));
  for (const d of reactive) children.push(leaf(d, "reactive"));
  for (const d of router) children.push(leaf(d, "router"));
  for (const d of composition) {
    children.push(
      leaf(d, d === "@vela/rich-text" ? "editor" : "composition"),
    );
  }
  for (const d of codeRender) children.push(leaf(d, "code-render"));
  for (const d of viz) children.push(leaf(d, "chart"));
  for (const d of other) children.push(leaf(d, "vela"));

  // Detect WIT worlds under `wit/` (D-002 shape) — surface as a
  // trailing leaf so callers see the wire-level contract too.
  if (projectPath) {
    const witDir = join(projectPath, "wit");
    try {
      await access(witDir);
      children.push({
        name: "wit/  — WIT worlds present (component boundary)",
        kind: "other",
        children: [],
      });
    } catch {
      /* no wit/ — fine */
    }
  }

  return { name: projectName, kind: "root", children };
}

function leaf(name: string, kind: InspectKind): InspectNode {
  return { name, kind, children: [] };
}

/**
 * Render an [`InspectNode`] as the ASCII tree the CLI prints.
 * Deterministic; unit-testable.
 */
export function renderInspectTree(root: InspectNode): string {
  const lines: string[] = [];
  lines.push(`${root.name}${annotation(root.kind)}`);
  renderChildren(root.children, "", lines);
  if (root.children.length === 0) {
    lines.push("  (no Vela-shaped deps found — try `vela add auth` or `vela add dataset`)");
  }
  return lines.join("\n") + "\n";
}

function renderChildren(
  nodes: InspectNode[],
  prefix: string,
  out: string[],
): void {
  for (let i = 0; i < nodes.length; i += 1) {
    const n = nodes[i]!;
    const last = i === nodes.length - 1;
    const branch = last ? "`-- " : "+-- ";
    const nextPrefix = prefix + (last ? "    " : "|   ");
    out.push(`${prefix}${branch}${n.name}${annotation(n.kind)}`);
    renderChildren(n.children, nextPrefix, out);
  }
}

function annotation(kind: InspectKind): string {
  switch (kind) {
    case "root":
      return "";
    case "auth-runtime":
      return "  (auth runtime)";
    case "auth-identity":
      return "  (identity provider)";
    case "auth-authz":
      return "  (authorization provider)";
    case "data-primitive":
      return "  (data primitive)";
    case "reactive":
      return "  (reactive runtime)";
    case "router":
      return "  (URL binding)";
    case "composition":
      return "  (composition — dashboard / editor)";
    case "chart":
      return "  (visualization)";
    case "storage":
      return "  (blob storage)";
    case "editor":
      return "  (rich-text editor)";
    case "editor-doc":
      return "  (rich-text document store)";
    case "code-render":
      return "  (syntax highlighting)";
    case "vela":
      return "  (vela package)";
    case "other":
      return "";
  }
}

/**
 * Bin-side entry — walks the project, renders the tree, prints it.
 * Returns exit code.
 */
export async function runInspect(
  positional: string[],
  cwd: string = process.cwd(),
): Promise<number> {
  const target = positional[0] ? resolve(cwd, positional[0]) : resolve(cwd);
  try {
    const tree = await inspectProject(target);
    process.stdout.write(renderInspectTree(tree));
    return 0;
  } catch (e) {
    console.error((e as Error).message);
    return 1;
  }
}
