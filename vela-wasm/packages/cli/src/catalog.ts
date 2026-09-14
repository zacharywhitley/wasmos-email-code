// The `vela add <package>` catalog.
//
// A short, human-readable list of the packages users typically reach
// for after `vela create`. Each entry maps a friendly name (`auth`,
// `datatable`, `dataset`, `terminal`, `postgres`, `router`, `rich-text`)
// to the actual npm/workspace package(s) it needs — matching the
// docs/vela-strategy.md §4 "Component registry" sketch.
//
// The catalog is authored in-repo; a future landing could swap this
// for a manifest fetched from a registry. For v0.1 it's a compiled-in
// constant so `vela add` doesn't touch the network unless `--install`
// is passed.
//
// Each entry's `deps` is the *transitive* Vela deps that entry pulls
// in — e.g. `vela add auth` adds both `@wasmos/auth` (the runtime)
// AND `@vela/identity-local` + `@vela/authz-dev` (the sensible
// defaults) so the resulting app compiles without follow-up.

/** One catalog entry — the shape returned to a caller listing / adding. */
export interface CatalogEntry {
  /** Friendly name — the token the user types after `vela add`. */
  name: string;
  /** One-line summary shown by `vela add --list`. */
  description: string;
  /** The actual dep list appended to the project's package.json. */
  deps: string[];
}

/**
 * The default catalog. Ordered by rough introduction order — `auth`
 * first because it's the on-ramp for real users; `postgres` last
 * because it's future work (documented as a stub).
 */
export const CATALOG: CatalogEntry[] = [
  {
    name: "auth",
    description:
      "Authentication: @wasmos/auth runtime + local identity provider + dev authz.",
    deps: [
      "@wasmos/auth",
      "@vela/identity-local",
      "@vela/authz-dev",
      "@vela/auth-reactive",
    ],
  },
  {
    name: "passkeys",
    description:
      "WebAuthn passkeys identity provider (adds to auth if already present).",
    deps: ["@wasmos/auth", "@vela/identity-passkeys"],
  },
  {
    name: "oidc",
    description:
      "OpenID Connect identity provider (Google / Auth0 / …).",
    deps: ["@wasmos/auth", "@vela/identity-oidc"],
  },
  {
    name: "enterprise-sso",
    description: "SAML / enterprise SSO identity provider (Okta / Entra / Ping).",
    deps: ["@wasmos/auth", "@vela/identity-enterprise-sso"],
  },
  {
    name: "dataset",
    description:
      "@wasmos/dataset write-side + @vela/reactive derived-cell pattern.",
    deps: ["@wasmos/dataset", "@vela/reactive"],
  },
  {
    name: "datatable",
    description:
      "Sort/filter table over @wasmos/dataset — see examples/data-table.",
    deps: ["@wasmos/dataset", "@vela/reactive"],
  },
  {
    name: "router",
    description: "@vela/router — hash / history / memory URL binding.",
    deps: ["@vela/router"],
  },
  {
    name: "rich-text",
    description:
      "Lexical-backed rich-text editor + @wasmos/rich-text-doc provider seam.",
    deps: [
      "@vela/rich-text",
      "@wasmos/rich-text-doc",
      "lexical",
    ],
  },
  {
    name: "rich-text-collab",
    description:
      "Rich-text with real CRDT semantics via @wasmos/rich-text-doc-loro.",
    deps: [
      "@vela/rich-text",
      "@wasmos/rich-text-doc",
      "@wasmos/rich-text-doc-loro",
      "lexical",
    ],
  },
  {
    name: "dashboard",
    description:
      "@vela/dashboard composition — .viz panels + .dashboard.viz composers.",
    deps: [
      "@vela/dashboard",
      "@wasmos/dataset",
      "@wasmos/visualization",
      "@wasmos/visualization-ir",
    ],
  },
  {
    name: "visualization",
    description:
      "@wasmos/visualization + IR — Vega-Lite-style charts over datasets.",
    deps: ["@wasmos/visualization", "@wasmos/visualization-ir"],
  },
  {
    name: "blob-store",
    description:
      "@wasmos/blob-store — content-addressed byte storage (images, files).",
    deps: ["@wasmos/blob-store"],
  },
  {
    name: "terminal",
    description:
      "Shell-in-page component with an in-memory FS — see examples/terminal.",
    // The terminal example is a guest-side wasm demo; there's no shipped
    // npm package for it yet. The Vela SDK is enough to host the
    // demo's guest, so seed with @wasmos/sdk and point the user at
    // the reference example in the README.
    deps: ["@wasmos/sdk"],
  },
  {
    name: "code-render",
    description:
      "@vela/code-render — Shiki-backed syntax highlighting + jsdiff.",
    deps: ["@vela/code-render"],
  },
  {
    name: "postgres",
    description:
      "Not implemented — future work. `vela add postgres` will land when the DB provider ships.",
    deps: [],
  },
];

/**
 * Look up a catalog entry by friendly name. `undefined` if no such
 * entry — caller should surface a "did you mean…" message.
 */
export function lookupCatalogEntry(name: string): CatalogEntry | undefined {
  return CATALOG.find((e) => e.name === name);
}

/** Pretty-print the catalog for `vela add --list`. */
export function formatCatalog(): string {
  const nameWidth = CATALOG.reduce(
    (w, e) => Math.max(w, e.name.length),
    0,
  );
  const lines = [
    "vela add — package catalog",
    "",
  ];
  for (const e of CATALOG) {
    const pad = " ".repeat(nameWidth - e.name.length);
    lines.push(`  ${e.name}${pad}  ${e.description}`);
  }
  lines.push("");
  lines.push("Use: vela add <name>              # append deps to package.json");
  lines.push("     vela add <name> --install    # then run pnpm install");
  lines.push("");
  return lines.join("\n");
}
