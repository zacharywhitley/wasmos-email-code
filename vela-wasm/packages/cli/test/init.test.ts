// packages/cli/test/init.test.ts
//
// Golden-path unit test for `vela init --provider local --dry-run`.
// Per the PR-7 brief: "One golden-path unit test:
// `vela init --provider local --dry-run` renders the expected file
// tree."
//
// Uses `renderProject` directly (the pure fn behind `init()` when
// dry-run) so the test doesn't shell out to node or hit the
// filesystem.

import { describe, expect, it } from "vitest";
import {
  ALL_PROVIDERS,
  init,
  renderProject,
  type InitOptions,
} from "../src/index.js";

const BASE: InitOptions = {
  projectName: "my-app",
  providers: ["local"],
  authz: "dev",
  dryRun: true,
  noInstall: true,
};

describe("renderProject — local provider", () => {
  it("renders the golden-path file set for --provider local", () => {
    const files = renderProject(BASE);
    const paths = files.map((f) => f.path).sort();
    expect(paths).toEqual(
      [
        "package.json",
        "vite.config.mjs",
        "index.html",
        "src/main.mjs",
        "README.md",
        ".gitignore",
      ].sort(),
    );
  });

  it("package.json carries the project name + @wasmos/auth + local + authz-dev", () => {
    const files = renderProject(BASE);
    const pkgFile = files.find((f) => f.path === "package.json");
    expect(pkgFile).toBeDefined();
    const pkg = JSON.parse(pkgFile!.contents);
    expect(pkg.name).toBe("my-app");
    expect(pkg.type).toBe("module");
    expect(pkg.dependencies["@wasmos/auth"]).toBeDefined();
    expect(pkg.dependencies["@vela/authz-dev"]).toBeDefined();
    expect(pkg.dependencies["@vela/identity-local"]).toBeDefined();
    // Cross-check none of the other three providers snuck in.
    expect(pkg.dependencies["@vela/identity-passkeys"]).toBeUndefined();
    expect(pkg.dependencies["@vela/identity-oidc"]).toBeUndefined();
    expect(pkg.dependencies["@vela/identity-enterprise-sso"]).toBeUndefined();
    expect(pkg.devDependencies.vite).toBeDefined();
  });

  it("vite.config.mjs proxies /identity + /demo to the backend port", () => {
    const files = renderProject(BASE);
    const cfg = files.find((f) => f.path === "vite.config.mjs");
    expect(cfg).toBeDefined();
    expect(cfg!.contents).toMatch(/"\/identity":/);
    expect(cfg!.contents).toMatch(/"\/demo":/);
    expect(cfg!.contents).toMatch(/127\.0\.0\.1:8090/);
    expect(cfg!.contents).toMatch(/port: 5301/);
  });

  it("src/main.mjs installs createLocalProvider + createDevProvider", () => {
    const files = renderProject(BASE);
    const main = files.find((f) => f.path === "src/main.mjs");
    expect(main).toBeDefined();
    expect(main!.contents).toContain("createLocalProvider");
    expect(main!.contents).toContain("createDevProvider");
    expect(main!.contents).toContain('installAuth');
  });

  it("index.html carries the project name in its <title>", () => {
    const files = renderProject(BASE);
    const html = files.find((f) => f.path === "index.html");
    expect(html).toBeDefined();
    expect(html!.contents).toContain("<title>my-app");
  });

  it("README documents the two-terminal run", () => {
    const files = renderProject(BASE);
    const readme = files.find((f) => f.path === "README.md");
    expect(readme).toBeDefined();
    expect(readme!.contents).toContain("Two terminals");
    expect(readme!.contents).toContain("@vela/identity-local");
    expect(readme!.contents).toContain("@vela/authz-dev");
  });
});

describe("init() invariants", () => {
  it("dry-run does not write to disk", async () => {
    const r = await init(BASE);
    expect(r.wrote).toBe(false);
    expect(r.files.length).toBeGreaterThan(0);
  });

  it("refuses non-kebab-case project names", () => {
    expect(() =>
      renderProject({ ...BASE, projectName: "My Cool App" }),
    ).toThrow(/kebab-case slug/);
  });

  it("refuses empty provider list", () => {
    expect(() => renderProject({ ...BASE, providers: [] })).toThrow(
      /at least one identity provider/,
    );
  });

  it("refuses --authz fortunecookie (Phase-2 landing)", () => {
    expect(() =>
      renderProject({ ...BASE, authz: "fortunecookie" }),
    ).toThrow(/Phase-2 landing/);
  });

  it("exposes the full four-provider set as ALL_PROVIDERS", () => {
    expect(ALL_PROVIDERS).toEqual([
      "local",
      "passkeys",
      "oidc",
      "enterprise-sso",
    ]);
  });
});

describe("renderProject — multi-provider combined template", () => {
  it("scaffolds a combined app when >1 provider selected", () => {
    const files = renderProject({
      ...BASE,
      providers: ["local", "passkeys"],
    });
    const pkg = JSON.parse(
      files.find((f) => f.path === "package.json")!.contents,
    );
    expect(pkg.dependencies["@vela/identity-local"]).toBeDefined();
    expect(pkg.dependencies["@vela/identity-passkeys"]).toBeDefined();

    const html = files.find((f) => f.path === "index.html")!.contents;
    expect(html).toContain('id="provider-picker"');

    const main = files.find((f) => f.path === "src/main.mjs")!.contents;
    expect(main).toContain("createLocalProvider");
    expect(main).toContain("createPasskeyProvider");
  });
});
