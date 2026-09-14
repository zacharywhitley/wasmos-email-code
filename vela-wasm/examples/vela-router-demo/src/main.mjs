// examples/vela-router-demo — showcase for @vela/router.
//
// Composes:
//   - @vela/router (Router + installBrowserHistory + requireRole)
//   - @vela/reactive (derive + flushSync)
//   - @vela/auth-reactive (implicitly via requireRole's AuthRuntime
//     contract — this example doesn't need principalCell directly)
//
// Three routes:
//   /                        — home
//   /repo/:owner/:name       — parameterized route
//   /admin                   — guarded, requires role "admin"
//
// A fake auth runtime backs the guard so the demo works without a
// real IdP. In a production app the runtime is the process-global
// @wasmos/auth surface (`{ getPrincipal, subscribe }`).

import { derive, flushSync } from "@vela/reactive";
import { Router, installBrowserHistory } from "@vela/router";
import { requireRole } from "@vela/router/guards";

// ---------------------------------------------------------------------------
// Fake auth runtime (same shape auth-reactive-badge uses).
// ---------------------------------------------------------------------------
function makeFakeRuntime() {
    let principal = null;
    const listeners = new Set();
    return {
        getPrincipal() {
            return principal ?? undefined;
        },
        subscribe(listener) {
            listeners.add(listener);
            return () => listeners.delete(listener);
        },
        _setPrincipal(next) {
            principal = next;
            for (const l of listeners) l();
        },
    };
}
const runtime = makeFakeRuntime();

// ---------------------------------------------------------------------------
// Router: three routes, one guarded.
// ---------------------------------------------------------------------------
const { history } = installBrowserHistory();
const router = new Router({
    history,
    routes: [
        { pattern: "/" },
        { pattern: "/repo/:owner/:name" },
        {
            pattern: "/admin",
            guard: requireRole(runtime, "admin"),
        },
        // Fallback the guard's redirect lands on. Kept as a
        // registered route so navigation-completed fires and the
        // event log reflects it.
        { pattern: "/login" },
    ],
});

// ---------------------------------------------------------------------------
// Bind the current-route cell into the badge via `derive`.
// ---------------------------------------------------------------------------
const routeCell = router.currentRoute();

derive("#badge-pattern", [routeCell], (values) => {
    const m = Object.values(values)[0];
    return m?.pattern ?? "(none)";
});
derive("#badge-params", [routeCell], (values) => {
    const m = Object.values(values)[0];
    if (!m) return "{}";
    return JSON.stringify(m.params);
});

// ---------------------------------------------------------------------------
// Auth badge — reads the runtime directly (no need for the reactive
// bridge here since the DOM listeners below already fire on flips).
// ---------------------------------------------------------------------------
function renderAuthBadge() {
    const p = runtime.getPrincipal();
    document.getElementById("who").textContent = p?.id ?? "(anonymous)";
    const roleClaim = p?.claims?.find(
        (c) => c.uri === "https://schemas.vela.dev/role",
    );
    document.getElementById("role").textContent =
        roleClaim?.value ?? "no role";
}
runtime.subscribe(renderAuthBadge);
renderAuthBadge();

// ---------------------------------------------------------------------------
// Event log — a router.subscribe() consumer that prepends each event
// to the visible log. Handy for demoing what the pipeline does.
// ---------------------------------------------------------------------------
const eventLog = document.getElementById("event-log");
router.subscribe((event) => {
    const stamp = new Date().toISOString().slice(11, 19);
    const line = `[${stamp}] ${event.type}${describeEvent(event)}`;
    eventLog.textContent = `${line}\n${eventLog.textContent}`;
});

function describeEvent(e) {
    switch (e.type) {
        case "navigation-started":
        case "no-match":
            return `  ${e.url}`;
        case "navigation-completed":
            return `  ${e.match.pattern} (${e.match.url})`;
        case "guard-denied":
            return `  ${e.url} — ${e.reason}`;
        case "guard-redirected":
            return `  ${e.from} → ${e.to}`;
        case "resolve-failed":
            return `  ${e.url} — ${String(e.error)}`;
        default:
            return "";
    }
}

// ---------------------------------------------------------------------------
// Link-click interception — hand `<a data-router>` clicks to the router
// instead of letting the browser cross-navigate.
// ---------------------------------------------------------------------------
document.addEventListener("click", (e) => {
    const target = e.target;
    const a = target?.closest?.("a[data-router]");
    if (!a) return;
    e.preventDefault();
    router.navigate(a.getAttribute("href"));
});

// Back / forward buttons — go through the router so subscribers see
// the events.
document.getElementById("back").addEventListener("click", () => router.back());
document
    .getElementById("forward")
    .addEventListener("click", () => router.forward());

// Auth buttons — flip the fake runtime.
function principalFor(id, role) {
    return {
        id,
        kind: { tag: "human-user" },
        issuer: "vela:router-demo",
        claims: [{ uri: "https://schemas.vela.dev/role", value: role }],
    };
}
document.getElementById("login-viewer").addEventListener("click", () => {
    runtime._setPrincipal(principalFor("bob", "viewer"));
});
document.getElementById("login-admin").addEventListener("click", () => {
    runtime._setPrincipal(principalFor("alice", "admin"));
});
document.getElementById("logout").addEventListener("click", () => {
    runtime._setPrincipal(null);
});

// ---------------------------------------------------------------------------
// Boot: navigate to the current URL so the badge reflects the address
// bar on first paint. `replace` so we don't push a duplicate entry.
// ---------------------------------------------------------------------------
router.navigate(history.location(), { replace: true });
flushSync();

// Boot marker for any e2e follow-up spec.
document.documentElement.setAttribute("data-vela-router-demo-ready", "");
