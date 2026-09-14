// Bin-side glue for the legacy `vela init` subcommand.
//
// `init` shipped in §14.4.B as an auth-showcase scaffold (one app
// wired to a Phase-1 identity provider + authz-dev). It stays in
// place — new users are steered to `vela create`, but existing
// scripts that call `vela init` keep working.
//
// The command implementation itself is in `./init.ts` (the pure
// renderProject/init pair). This module wires the CLI-side prompts
// and dispatch — extracted from the old `./cli.ts` so `./bin.ts` can
// stay thin.

import * as clack from "@clack/prompts";
import type { ParsedArgs } from "./argparse.js";
import {
  ALL_AUTHZ,
  ALL_PROVIDERS,
  init,
  summarizeTree,
  type AuthzName,
  type InitOptions,
  type ProviderName,
} from "./init.js";

export async function runInit(args: ParsedArgs): Promise<number> {
  const dryRun = args.flags["dry-run"] === true || args.flags["dry-run"] === "true";
  const noInstall =
    args.flags["no-install"] === true ||
    args.flags["no-install"] === "true" ||
    dryRun;

  let projectName: string | undefined =
    (args.positional[0] as string | undefined) ??
    (typeof args.flags["name"] === "string" ? (args.flags["name"] as string) : undefined);
  let providers: ProviderName[] | undefined = parseProvidersFlag(args.flags["provider"]);
  let authz: AuthzName | undefined = parseAuthzFlag(args.flags["authz"]);

  const nonInteractive = Boolean(projectName && providers && authz);
  if (!nonInteractive) {
    clack.intro("vela init");

    if (!projectName) {
      const p = await clack.text({
        message: "Project name",
        placeholder: "my-vela-app",
        validate: (v) =>
          /^[a-z0-9][a-z0-9-]*$/.test(v)
            ? undefined
            : "kebab-case only (lowercase, digits, hyphens; must start with a letter or digit)",
      });
      if (clack.isCancel(p)) {
        clack.cancel("cancelled");
        return 1;
      }
      projectName = p;
    }

    if (!providers) {
      const p = await clack.multiselect({
        message: "Which identity providers to wire?",
        options: [
          { value: "local", label: "local (username / password — dev-friendly default)" },
          { value: "passkeys", label: "passkeys (WebAuthn)" },
          { value: "oidc", label: "oidc (OpenID Connect — Google / Auth0 / …)" },
          { value: "enterprise-sso", label: "enterprise-sso (SAML — Okta / Entra / Ping)" },
        ],
        initialValues: ["local"],
        required: true,
      });
      if (clack.isCancel(p)) {
        clack.cancel("cancelled");
        return 1;
      }
      providers = p as ProviderName[];
    }

    if (!authz) {
      const p = await clack.select({
        message: "Authorization provider",
        options: [
          { value: "dev", label: "@vela/authz-dev (in-process, permissive-by-default)" },
          {
            value: "fortunecookie",
            label: "@vela/authz-fortunecookie (coming soon — Phase-2 per D-016)",
          },
        ],
        initialValue: "dev",
      });
      if (clack.isCancel(p)) {
        clack.cancel("cancelled");
        return 1;
      }
      authz = p as AuthzName;
    }
  }

  if (!projectName || !providers || !authz) {
    console.error("vela init: missing required inputs");
    return 1;
  }

  const opts: InitOptions = {
    projectName,
    providers,
    authz,
    noInstall,
    dryRun,
  };

  try {
    const result = await init(opts);
    if (dryRun) {
      console.log(summarizeTree(result.files, opts.projectName));
      console.log(`\n${result.files.length} files (dry-run — nothing written)`);
    } else {
      console.log(`\nscaffolded ${opts.projectName} at ${result.projectPath}`);
      if (noInstall) {
        console.log("skipped pnpm install (pass without --no-install to run it)");
      }
    }
    if (!nonInteractive) clack.outro("done");
    return 0;
  } catch (e) {
    console.error(`vela init: ${(e as Error).message}`);
    return 1;
  }
}

function parseProvidersFlag(
  raw: string | boolean | undefined,
): ProviderName[] | undefined {
  if (raw === undefined || raw === true) return undefined;
  if (raw === false) return undefined;
  const parts = raw.split(",").map((s) => s.trim()).filter(Boolean);
  const bad = parts.find((p) => !ALL_PROVIDERS.includes(p as ProviderName));
  if (bad !== undefined) {
    throw new Error(
      `unknown provider ${JSON.stringify(bad)}; expected one of ${ALL_PROVIDERS.join(", ")}`,
    );
  }
  return parts as ProviderName[];
}

function parseAuthzFlag(
  raw: string | boolean | undefined,
): AuthzName | undefined {
  if (raw === undefined || raw === true) return undefined;
  if (raw === false) return undefined;
  if (!ALL_AUTHZ.includes(raw as AuthzName)) {
    throw new Error(
      `unknown authz ${JSON.stringify(raw)}; expected one of ${ALL_AUTHZ.join(", ")}`,
    );
  }
  return raw as AuthzName;
}
