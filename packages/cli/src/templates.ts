// Template renderers for `vela init`.
//
// Each identity provider has a small template that produces the same
// shape as `examples/auth-<provider>` — but with published npm
// dependencies rather than workspace links. The combined-template
// case (multiple providers picked) mounts a `<select>` on the frontend
// and generates a single axum backend that installs all four
// `install_*` routes.
//
// Kept as string templates rather than as file copies from
// `examples/auth-*` on purpose: the templates need to substitute the
// project name into `package.json`'s `name` field + swap `workspace:*`
// for real semver ranges + drop the workspace-only proxy targets down
// onto the app's own ports. String templates keep the substitution
// obvious.

import type { AuthzName, ProviderName, RenderedFile } from "./init.js";

/**
 * Version ranges the templates pin their identity/auth deps at. Kept
 * out of a config file so `vela init` doesn't need to resolve one
 * before it can scaffold.
 */
const VELA_VERSION = "^0.1.0";

interface ProviderMeta {
  packageName: string;
  createFn: string;
  authMethod: string;
  humanName: string;
  backendPort: number;
  frontendPort: number;
  requiresBackend: boolean;
}

const PROVIDER_META: Record<ProviderName, ProviderMeta> = {
  local: {
    packageName: "@vela/identity-local",
    createFn: "createLocalProvider",
    authMethod: "password",
    humanName: "local (username / password)",
    backendPort: 8090,
    frontendPort: 5301,
    requiresBackend: true,
  },
  passkeys: {
    packageName: "@vela/identity-passkeys",
    createFn: "createPasskeyProvider",
    authMethod: "passkey",
    humanName: "passkeys (WebAuthn)",
    backendPort: 8091,
    frontendPort: 5302,
    requiresBackend: true,
  },
  oidc: {
    packageName: "@vela/identity-oidc",
    createFn: "createOidcProvider",
    authMethod: "oidc",
    humanName: "OpenID Connect",
    backendPort: 8092,
    frontendPort: 5303,
    requiresBackend: true,
  },
  "enterprise-sso": {
    packageName: "@vela/identity-enterprise-sso",
    createFn: "createSamlProvider",
    authMethod: "saml",
    humanName: "SAML / enterprise SSO",
    backendPort: 8093,
    frontendPort: 5304,
    requiresBackend: true,
  },
};

/** Render a project scaffolded around a single identity provider. */
export function renderProviderTemplate(
  projectName: string,
  provider: ProviderName,
  authz: AuthzName,
): RenderedFile[] {
  const meta = PROVIDER_META[provider];
  return [
    {
      path: "package.json",
      contents: JSON.stringify(
        {
          name: projectName,
          version: "0.1.0",
          private: true,
          type: "module",
          scripts: {
            dev: `vite --host --port ${meta.frontendPort} --strictPort`,
            start: `vite --host --port ${meta.frontendPort} --strictPort`,
            build: "vite build",
            preview: `vite preview --port ${meta.frontendPort} --strictPort`,
          },
          dependencies: {
            "@wasmos/auth": VELA_VERSION,
            [`@vela/authz-${authz}`]: VELA_VERSION,
            [meta.packageName]: VELA_VERSION,
          },
          devDependencies: {
            vite: "^6.4.3",
          },
        },
        null,
        2,
      ) + "\n",
    },
    {
      path: "vite.config.mjs",
      contents: renderViteConfig(meta.backendPort, meta.frontendPort),
    },
    {
      path: "index.html",
      contents: renderIndexHtml(projectName, [provider]),
    },
    {
      path: "src/main.mjs",
      contents: renderMainMjs([provider], authz),
    },
    {
      path: "README.md",
      contents: renderProviderReadme(projectName, provider, authz),
    },
    {
      path: ".gitignore",
      contents: "node_modules\ndist\n.env\n",
    },
  ];
}

/**
 * Render a project scaffolded to mount multiple identity providers on
 * one axum server. Frontend shows a `<select>` for the user to pick
 * which flow to run. The single-provider template is the special case
 * `providers.length === 1`; the combined shape is what a real Vela
 * app with multiple sign-in options ships.
 */
export function renderCombinedTemplate(
  projectName: string,
  providers: ProviderName[],
  authz: AuthzName,
): RenderedFile[] {
  const deps: Record<string, string> = {
    "@wasmos/auth": VELA_VERSION,
    [`@vela/authz-${authz}`]: VELA_VERSION,
  };
  for (const p of providers) {
    deps[PROVIDER_META[p].packageName] = VELA_VERSION;
  }
  // Pick a stable "frontend port" — the lowest of the selected
  // providers'. Backend port is the highest so a running app can
  // multiplex all four provider mounts on one axum server.
  const frontendPort = Math.min(
    ...providers.map((p) => PROVIDER_META[p].frontendPort),
  );
  const backendPort = 8090;
  return [
    {
      path: "package.json",
      contents: JSON.stringify(
        {
          name: projectName,
          version: "0.1.0",
          private: true,
          type: "module",
          scripts: {
            dev: `vite --host --port ${frontendPort} --strictPort`,
            start: `vite --host --port ${frontendPort} --strictPort`,
            build: "vite build",
            preview: `vite preview --port ${frontendPort} --strictPort`,
          },
          dependencies: deps,
          devDependencies: {
            vite: "^6.4.3",
          },
        },
        null,
        2,
      ) + "\n",
    },
    {
      path: "vite.config.mjs",
      contents: renderViteConfig(backendPort, frontendPort),
    },
    {
      path: "index.html",
      contents: renderIndexHtml(projectName, providers),
    },
    {
      path: "src/main.mjs",
      contents: renderMainMjs(providers, authz),
    },
    {
      path: "README.md",
      contents: renderCombinedReadme(projectName, providers, authz),
    },
    {
      path: ".gitignore",
      contents: "node_modules\ndist\n.env\n",
    },
  ];
}

// ---------------------------------------------------------------------
// Fragment renderers
// ---------------------------------------------------------------------

function renderViteConfig(backendPort: number, frontendPort: number): string {
  return `// Auto-generated by \`vela init\`.
// The Vite dev server on ${frontendPort} proxies /identity/* + /demo/* to the
// axum backend on ${backendPort}. See the README for how to start the
// backend (\`cargo run --example …\`).
import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));

export default defineConfig({
  root: HERE,
  server: {
    port: ${frontendPort},
    strictPort: true,
    proxy: {
      "/identity": { target: "http://127.0.0.1:${backendPort}", changeOrigin: false },
      "/demo": { target: "http://127.0.0.1:${backendPort}", changeOrigin: false },
    },
  },
  build: {
    target: "esnext",
    outDir: resolve(HERE, "dist"),
    emptyOutDir: true,
  },
});
`;
}

function renderIndexHtml(projectName: string, providers: ProviderName[]): string {
  const providerOptions = providers
    .map(
      (p) =>
        `      <option value="${p}">${PROVIDER_META[p].humanName}</option>`,
    )
    .join("\n");
  const singleProviderPickerBlock =
    providers.length > 1
      ? `      <label>
        Provider
        <select id="provider-picker" data-testid="provider-picker">
${providerOptions}
        </select>
      </label>`
      : `      <p>Provider: <code>${providers[0]}</code></p>`;
  return `<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>${projectName} — Vela auth-showcase app</title>
    <style>
      :root { color-scheme: light dark; font-family: system-ui, sans-serif; }
      body { max-width: 44rem; margin: 2rem auto; padding: 0 1rem; line-height: 1.5; }
      section { border: 1px solid currentColor; border-radius: 0.375rem; padding: 1rem 1.25rem; margin: 1rem 0; }
      button, input, select { font: inherit; padding: 0.375rem 0.75rem; }
      button { cursor: pointer; margin-top: 0.5rem; margin-right: 0.5rem; }
      pre { font-family: ui-monospace, Menlo, monospace; font-size: 0.875rem;
            background: color-mix(in srgb, currentColor 8%, transparent);
            padding: 0.5rem; border-radius: 0.25rem; overflow: auto; }
      [hidden] { display: none !important; }
    </style>
  </head>
  <body>
    <h1>${projectName}</h1>
    <section id="unauth-panel">
      <h2>Sign in</h2>
${singleProviderPickerBlock}
      <button id="btn-sign-in" data-testid="btn-sign-in">Sign in</button>
    </section>
    <section id="auth-panel" hidden>
      <h2>Signed in</h2>
      <pre id="principal-json" data-testid="principal-json"></pre>
      <button id="btn-protected" data-testid="btn-protected">Call /demo/protected</button>
      <button id="btn-sign-out" data-testid="btn-sign-out">Sign out</button>
      <pre id="protected-response" data-testid="protected-response"></pre>
    </section>
    <p id="status" data-testid="status" role="status" aria-live="polite">booting…</p>
    <script type="module" src="/src/main.mjs"></script>
  </body>
</html>
`;
}

function renderMainMjs(providers: ProviderName[], authz: AuthzName): string {
  const providerImports = providers
    .map(
      (p) =>
        `import { ${PROVIDER_META[p].createFn} } from "${PROVIDER_META[p].packageName}";`,
    )
    .join("\n");
  const providerInstantiations = providers
    .map(
      (p) =>
        `  ${JSON.stringify(p)}: ${PROVIDER_META[p].createFn}(${p === "passkeys" ? '{ rpId: "localhost" }' : p === "oidc" ? '{ baseUrl: "/identity/oidc" }' : p === "enterprise-sso" ? '{ baseUrl: "/identity/saml" }' : "{}"}),`,
    )
    .join("\n");
  const authzImport =
    authz === "dev"
      ? `import { createDevProvider } from "@vela/authz-dev";`
      : `import { createFortunecookieProvider } from "@vela/authz-fortunecookie";`;
  const authzInstantiation =
    authz === "dev" ? "createDevProvider()" : "createFortunecookieProvider()";
  return `// Auto-generated by \`vela init\`. Wires @wasmos/auth to the
// selected identity + authorization providers.
import { installAuth, useAuth, updatePrincipal } from "@wasmos/auth";
${authzImport}
${providerImports}

const providers = {
${providerInstantiations}
};
const authorization = ${authzInstantiation};

let activeName = ${JSON.stringify(providers[0])};
installAuth({ provider: { identity: providers[activeName], authorization } });

const status = document.getElementById("status");
const unauthPanel = document.getElementById("unauth-panel");
const authPanel = document.getElementById("auth-panel");
const principalJson = document.getElementById("principal-json");
const picker = document.getElementById("provider-picker");
if (picker) {
  picker.addEventListener("change", (ev) => {
    activeName = ev.target.value;
    installAuth({ provider: { identity: providers[activeName], authorization } });
    status.textContent = "provider switched to " + activeName;
  });
}

function render() {
  const identity = providers[activeName];
  const p = identity.currentPrincipal ? identity.currentPrincipal() : undefined;
  if (p) {
    updatePrincipal(p);
    unauthPanel.hidden = true;
    authPanel.hidden = false;
    principalJson.textContent = JSON.stringify(p, null, 2);
  } else {
    updatePrincipal(undefined);
    unauthPanel.hidden = false;
    authPanel.hidden = true;
    principalJson.textContent = "";
  }
}

document.getElementById("btn-sign-in").addEventListener("click", async () => {
  const identity = providers[activeName];
  status.textContent = "signing in via " + activeName + "…";
  // Placeholder auth-request payload — customise per provider. See the
  // examples/auth-<provider>/src/main.mjs sources for the full shape.
  const req = { method: activeMethod(), payload: [] };
  const r = await identity.authenticate(req);
  status.textContent = r.tag === "ok"
    ? "signed in as " + r.val.id
    : "sign-in failed: " + (r.val.tag || "unknown");
  render();
});

document.getElementById("btn-protected").addEventListener("click", async () => {
  const resp = await fetch("/demo/protected", { credentials: "same-origin" });
  const text = await resp.text();
  document.getElementById("protected-response").textContent =
    "HTTP " + resp.status + "\\n" + text;
});

document.getElementById("btn-sign-out").addEventListener("click", async () => {
  const identity = providers[activeName];
  await identity.logout();
  render();
});

function activeMethod() {
  return ({
    local: "password",
    passkeys: "passkey",
    oidc: "oidc",
    "enterprise-sso": "saml",
  })[activeName];
}

useAuth();
render();
status.textContent = "ready — pick a flow above";
`;
}

function renderProviderReadme(
  projectName: string,
  provider: ProviderName,
  authz: AuthzName,
): string {
  const meta = PROVIDER_META[provider];
  return `# ${projectName}

Scaffolded by \`vela init\` — Vela app wired to
\`${meta.packageName}\` (${meta.humanName}) + \`@vela/authz-${authz}\`.

## Two terminals

The frontend and the axum backend run separately. Vite proxies
\`/identity/*\` and \`/demo/*\` to the backend so cookies stay
same-origin.

\`\`\`
# terminal 1 — axum backend
#   TODO: link this project to the axum backend implementing the
#   ${meta.packageName} routes. The reference server for this
#   provider lives at
#   \`crates/identity-${provider}/examples/auth_${provider.replace(/-/g, "_")}_server.rs\`
#   in the elena-wasm repo.

# terminal 2 — Vite dev server on http://localhost:${meta.frontendPort}
pnpm dev
\`\`\`

## Deps

- \`@wasmos/auth\` — the runtime.
- \`${meta.packageName}\` — the identity provider.
- \`@vela/authz-${authz}\` — the authorization provider.

## Where to look

- \`src/main.mjs\` — installs the provider bundle and wires the UI.
- \`vite.config.mjs\` — Vite dev server + proxy config.
- \`index.html\` — signed-in / signed-out panels.

## Next steps

- Read the ${provider} showcase example at
  \`examples/auth-${provider}\` in the elena-wasm repo for the full
  wiring — that's the same layout as this scaffolded project.
- See PLAN.md §14.4.B for the surrounding architecture.
`;
}

function renderCombinedReadme(
  projectName: string,
  providers: ProviderName[],
  authz: AuthzName,
): string {
  return `# ${projectName}

Scaffolded by \`vela init\` — Vela app wired to multiple identity
providers (${providers.map((p) => PROVIDER_META[p].humanName).join(", ")})
+ \`@vela/authz-${authz}\`.

The frontend renders a \`<select>\` letting the user pick which flow
to run. The backend mounts all selected \`install_*\` routes on one
axum server so they share a session store.

## Two terminals

\`\`\`
# terminal 1 — axum backend
#   TODO: wire an axum backend that calls each install_* function
#   listed below on the same Router, then serve on 127.0.0.1:8090:
${providers
  .map(
    (p) =>
      `#     identity_${p.replace(/-/g, "_")}::install_${
        p === "enterprise-sso" ? "saml" : p === "passkeys" ? "passkeys" : p === "oidc" ? "oidc" : "local"
      }(...)`,
  )
  .join("\n")}

# terminal 2 — Vite dev server
pnpm dev
\`\`\`

## Where to look

- \`src/main.mjs\` — instantiates all providers, installs the active
  one on the runtime, swaps on \`<select>\` change.
- Each provider's showcase example at \`examples/auth-<provider>\` in
  the elena-wasm repo has the reference axum backend for that flow.

See PLAN.md §14.4.B for the surrounding architecture.
`;
}
