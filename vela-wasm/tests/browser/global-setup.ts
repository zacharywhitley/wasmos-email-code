// Playwright globalSetup — free the example dev-server port range
// before the run so stale Vites left behind by other worktrees
// cannot race us for the same port.
//
// Motivation: every example under examples/*/vite.config.mjs pins a
// hard-coded port with strictPort:true (5178–5196 at time of
// writing). When several worktree agents run `just test-browser`
// concurrently, a Vite from worktree A can outlive its Playwright
// run and still be listening on, say, 5183 when worktree B starts.
// Worktree B's fresh Vite then fails to bind (strictPort) and the
// spec times out.
//
// The remedy is deliberately blunt: before every test-browser run,
// enumerate every port in the reserved range and SIGKILL whoever is
// listening. Downside — a dev server the user started manually to
// iterate on an example will be killed. That trade-off is accepted:
// `just test-browser` already implies "I want a clean test run",
// and Playwright will start each server fresh anyway once the port
// is free.
//
// Implementation is a `lsof -ti :PORT | xargs kill -9` shape via
// child_process. lsof isn't shipped on every OS but darwin (dev
// hosts) and linux (CI) both have it. If lsof is missing we log
// and continue rather than fail the whole run.

import { execSync } from "node:child_process";

// Ancestry check — return true if `candidate` is a descendant of
// `root` (walking parent pids). Playwright 1.62+ runs `webServer`
// BEFORE `globalSetup`, so by the time this file runs the dev
// server we're about to kill may be one Playwright started itself.
// Skipping those preserves the live run; stale sibling-worktree
// Vites still get swept because their process tree doesn't trace
// back to us.
function isDescendantOf(root: number, candidate: number): boolean {
    let pid = candidate;
    for (let i = 0; i < 32; i++) {
        if (pid === root) return true;
        if (pid === 0 || pid === 1) return false;
        try {
            const out = execSync(`ps -o ppid= -p ${pid}`, {
                encoding: "utf8",
                stdio: ["ignore", "pipe", "ignore"],
            }).trim();
            const parent = Number.parseInt(out, 10);
            if (!Number.isFinite(parent) || parent === pid) return false;
            pid = parent;
        } catch {
            return false;
        }
    }
    return false;
}

// Range covers every port hard-coded in webServer[] plus a small
// buffer. Keep this in sync with playwright.config.ts webServer
// entries and the corresponding examples/*/vite.config.mjs files.
// The top of the range (5199) is the vela-chart example — no need
// to widen when adding the D-018 spec; the sweep already covers it.
const PORT_RANGE_START = 5178;
// D-019 Phase-4 host-component JSPI probe raised the top of the
// contiguous example range from 5199 to 5200 (shipped 2026-08-08).
// Keep this in sync with `examples/*/vite.config.mjs` — a probe
// that squats on a port outside this sweep will race a sibling
// worktree's Vite on cold start.
const PORT_RANGE_END = 5200;
// Examples whose Vite lives OUTSIDE the contiguous 5178–5199 block
// each need an explicit sweep entry — otherwise a stale sibling
// worktree can squat on their strictPort:true port and the whole
// spec run stalls waiting for Vite to bind.
//
// Kept in sync with the corresponding SPECS entries in
// playwright.config.ts:
//   • 5301–5304 — auth-local / -passkeys / -oidc / -enterprise-sso
//     Vite frontends. Each also has an axum backend on 8090–8093
//     which is deliberately NOT swept: it's a `cargo run` that may
//     already be alive from a developer's iteration loop, and
//     playwright's reuseExistingServer flag detects it.
//   • 5310       — reactive-counter (@vela/reactive Reactivity-101
//                  showcase, PLAN §14.4.A). Pure static Vite, no
//                  backend.
//   • 5312       — vela-dashboard (Phase-3 analytics-dashboard
//                  end-to-end demo). Pure static Vite, no backend.
//   • 5314       — vela-kanban (Phase-3 kanban end-to-end demo).
//                  Pure static Vite, no backend. Port 5313 is the
//                  router-demo (registered via its own entry in
//                  playwright.config.ts's SPECS; not covered here
//                  since no spec targets it yet — its dev server
//                  is only started on demand).
//   • 5315       — vela-chat (Phase-3 chat end-to-end demo). Pure
//                  static Vite, no backend.
//   • 5317       — vela-github-viewer (Phase-3 read-only GitHub-
//                  viewer demo). Pure static Vite, no backend.
//                  Port 5316 is reserved for a follow-up demo.
//   • 5318       — vela-rich-text-demo (@vela/rich-text A2 worked
//                  example). Pure static Vite, no backend.
//   • 5319       — vela-cms (Phase-3 CMS end-to-end demo, row A3).
//                  Pure static Vite, no backend.
//   • 5320       — vela-notion (Phase-3 Notion collab end-to-end
//                  demo; row B2 of the rich-text plan). Pure static
//                  Vite, no backend.
const NON_STANDARD_PORTS = [5301, 5302, 5303, 5304, 5310, 5312, 5314, 5315, 5317, 5318, 5319, 5320];

function pidsOnPort(port: number): number[] {
    try {
        const out = execSync(`lsof -ti :${port}`, {
            encoding: "utf8",
            stdio: ["ignore", "pipe", "ignore"],
        });
        return out
            .split("\n")
            .map((line) => line.trim())
            .filter((line) => line.length > 0)
            .map((line) => Number.parseInt(line, 10))
            .filter((pid) => Number.isFinite(pid) && pid > 0);
    } catch {
        // lsof exits non-zero when nothing is listening — treat as empty.
        return [];
    }
}

function killPid(pid: number): boolean {
    try {
        process.kill(pid, "SIGKILL");
        return true;
    } catch {
        // Process might have died between the lsof call and the kill,
        // or we might not own it. Either way, not our problem to fix.
        return false;
    }
}

export default async function globalSetup(): Promise<void> {
    // Skip on CI: reuseExistingServer is already false there, and CI
    // runners are ephemeral so port contention across runs isn't a
    // real risk. Skipping also avoids surprising a shared runner.
    if (process.env["CI"]) return;

    const freed: number[] = [];
    const skippedSelfOwned: number[] = [];
    const ownRoot = process.pid;
    const portsToSweep: number[] = [];
    for (let p = PORT_RANGE_START; p <= PORT_RANGE_END; p++) portsToSweep.push(p);
    for (const p of NON_STANDARD_PORTS) portsToSweep.push(p);
    for (const port of portsToSweep) {
        const pids = pidsOnPort(port);
        if (pids.length === 0) continue;
        for (const pid of pids) {
            // Playwright 1.62+ starts webServer BEFORE globalSetup —
            // a pid that chains back to our own process tree is a
            // Playwright-owned Vite we must NOT kill. Only sweep
            // stale siblings.
            if (isDescendantOf(ownRoot, pid)) {
                skippedSelfOwned.push(port);
                continue;
            }
            if (killPid(pid)) {
                freed.push(port);
            }
        }
    }

    if (freed.length > 0) {
        // eslint-disable-next-line no-console
        console.log(
            `[global-setup] freed stale dev servers on ports: ${freed.join(", ")}`,
        );
        // Give the kernel a beat to release the sockets before Playwright
        // starts trying to bind them.
        await new Promise((resolve) => setTimeout(resolve, 250));
    }
}
