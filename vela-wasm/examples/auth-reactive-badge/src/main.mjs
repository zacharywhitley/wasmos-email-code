// examples/auth-reactive-badge — showcase for @vela/auth-reactive.
//
// Demonstrates the three cell helpers composing with @vela/reactive:
//
//   principalCell(runtime) → who is authenticated (Principal | null)
//   roleCell(runtime)      → primary role claim   (string  | null)
//
// A `derive` over principalCell writes the principal id into #badge-who;
// a `derive` over roleCell writes the primary role into #badge-role.
// Login / logout buttons flip a FAKE in-page auth runtime — no real
// IdP is involved. In a real app, the AuthRuntime facade wraps the
// process-global @wasmos/auth (see packages/auth-reactive/README.md).

import { derive, flushSync } from "@vela/reactive";
import { principalCell, roleCell } from "@vela/auth-reactive";

// ---------------------------------------------------------------------------
// Fake auth runtime. Matches the AuthRuntime contract the bridge
// consumes: getPrincipal() + subscribe(fn) with an unsubscribe return.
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
        // Test hook — a real @wasmos/auth runtime drives this through
        // its provider's authenticate() / logout() flows.
        _setPrincipal(next) {
            principal = next;
            for (const l of listeners) l();
        },
    };
}

const runtime = makeFakeRuntime();

// ---------------------------------------------------------------------------
// Bridge cells + derive bindings. Each derive names its cell as an
// explicit dep — per D-014, reactivity describes dependencies and
// there is no auto-tracking magic.
// ---------------------------------------------------------------------------
const p = principalCell(runtime);
const r = roleCell(runtime);

derive("#badge-who", [p], (values) => {
    const principal = Object.values(values)[0];
    return principal?.id ?? "(anonymous)";
});

derive("#badge-role", [r], (values) => {
    const role = Object.values(values)[0];
    return role ? `role: ${role}` : "(no role)";
});

// Force the initial hydration pass so the badge shows the current
// (unauthenticated) state on first paint rather than after the next
// animation frame.
flushSync();

// ---------------------------------------------------------------------------
// Login / logout buttons.
// ---------------------------------------------------------------------------
function principalFor(id, role) {
    return {
        id,
        kind: { tag: "human-user" },
        issuer: "vela:auth-reactive-badge-example",
        claims: [{ uri: "https://schemas.vela.dev/role", value: role }],
    };
}

document.getElementById("login-alice").addEventListener("click", () => {
    runtime._setPrincipal(principalFor("alice", "admin"));
});
document.getElementById("login-bob").addEventListener("click", () => {
    runtime._setPrincipal(principalFor("bob", "viewer"));
});
document.getElementById("logout").addEventListener("click", () => {
    runtime._setPrincipal(null);
});

// Boot marker for any e2e follow-up spec.
document.documentElement.setAttribute("data-vela-auth-reactive-badge-ready", "");
