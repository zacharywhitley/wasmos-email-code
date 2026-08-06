#!/usr/bin/env node
// `vela` CLI entry — the shape `bin` in package.json points at.
//
// Subcommands:
// - `vela init [projectName] [--template <name>] [--provider …] [--authz <name>] [--no-install] [--dry-run]`
// - `vela dev --as <name>`   — Phase-2 stub per PLAN.md §14.4.B.
// - `vela --help`
//
// The interactive prompt uses `@clack/prompts` — small, TypeScript,
// active. When every field the interactive prompt would ask for is
// supplied via CLI flags, the run is fully non-interactive (matches
// the CI + scripting shape the brief calls out).

import * as clack from "@clack/prompts";
import {
  ALL_AUTHZ,
  ALL_PROVIDERS,
  init,
  summarizeTree,
  type AuthzName,
  type InitOptions,
  type ProviderName,
} from "./init.js";

interface ParsedArgs {
  subcommand?: string;
  positional: string[];
  flags: Record<string, string | boolean>;
}

function parseArgs(argv: string[]): ParsedArgs {
  const out: ParsedArgs = { positional: [], flags: {} };
  if (argv.length === 0) return out;
  out.subcommand = argv[0];
  let i = 1;
  while (i < argv.length) {
    const a = argv[i]!;
    if (a.startsWith("--")) {
      const [k, vInline] = a.slice(2).split("=", 2);
      const key = k!;
      if (vInline !== undefined) {
        out.flags[key] = vInline;
        i += 1;
        continue;
      }
      const next = argv[i + 1];
      if (next && !next.startsWith("--")) {
        out.flags[key] = next;
        i += 2;
      } else {
        out.flags[key] = true;
        i += 1;
      }
    } else {
      out.positional.push(a);
      i += 1;
    }
  }
  return out;
}

async function runInit(args: ParsedArgs): Promise<number> {
  // ---- Resolve options: CLI flags first, then interactive prompts.
  const dryRun = args.flags["dry-run"] === true || args.flags["dry-run"] === "true";
  const noInstall = args.flags["no-install"] === true || args.flags["no-install"] === "true" || dryRun;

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
    // Never happens post-prompt but the type system doesn't know that.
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

function runDev(args: ParsedArgs): number {
  const as = args.flags["as"];
  const _asName = typeof as === "string" ? as : "<name>";
  void _asName;
  console.error(
    "vela dev: Not implemented — planned for Phase-2 (see PLAN.md §14.4).",
  );
  console.error(
    "In the meantime the auth-local example server exposes an equivalent `POST /demo/dev-login-as/alice` route.",
  );
  return 2;
}

function printHelp(): void {
  console.log(`vela — Vela project CLI.

Usage:
  vela init [projectName] [flags]        Scaffold a fresh Vela app.
  vela dev  --as <name>                  Not implemented (Phase-2 stub).
  vela --help                            This help.

\`vela init\` flags (all also accept the interactive prompt):
  --name <slug>                          Project name (kebab-case).
  --provider <name[,name,...]>           local | passkeys | oidc | enterprise-sso.
  --authz <name>                         dev | fortunecookie (coming soon).
  --no-install                           Skip \`pnpm install\` at end.
  --dry-run                              Render + print the file tree; write nothing.

Examples:
  vela init my-app --provider local --authz dev
  vela init showcase --provider local,passkeys,oidc,enterprise-sso --authz dev
  vela init tmp --provider local --no-install --dry-run
`);
}

async function main(): Promise<number> {
  const args = parseArgs(process.argv.slice(2));
  if (!args.subcommand || args.flags["help"] === true || args.subcommand === "--help") {
    printHelp();
    return 0;
  }
  switch (args.subcommand) {
    case "init":
      return runInit(args);
    case "dev":
      return runDev(args);
    default:
      console.error(`vela: unknown subcommand ${JSON.stringify(args.subcommand)}`);
      printHelp();
      return 1;
  }
}

main().then(
  (code) => process.exit(code),
  (e) => {
    console.error(e);
    process.exit(1);
  },
);
