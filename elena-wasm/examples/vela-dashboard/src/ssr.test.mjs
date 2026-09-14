// SSR entry unit tests — exercised in Node against the shipped
// compiled dashboard + mock provider without booting a Vite server.
//
// The rendered HTML asserted here is the same HTML a `curl
// http://localhost:5312/engineering-metrics` request returns via the
// Vite dev-server middleware — the middleware calls the same
// `renderFullPage` function these tests exercise.

import { describe, expect, it } from "vitest";
import {
    loadCompiledDashboardJson,
    loadShellHtml,
    loadSeed,
    PUBLIC_READER_PRINCIPAL,
    renderDashboardHtml,
    renderFullPage,
    renderInitialPayload,
} from "./ssr.mjs";

describe("renderInitialPayload", () => {
    it("omits panels whose authorization the SSR principal fails", async () => {
        const compiled = loadCompiledDashboardJson();
        const { sales, metrics } = await loadSeed();
        // Default SSR principal is engineer-role — Revenue requires
        // manager or admin, so it should be omitted.
        const payload = await renderInitialPayload({
            compiled,
            sales,
            metrics,
        });
        expect(payload.dashboardVisible).toBe(true);
        expect(payload.panels["Revenue"]).toBeUndefined();
        expect(payload.panels["Latency p99"]).toBeDefined();
        expect(payload.panels["Error rate"]).toBeDefined();
        expect(payload.panels["Top errors"]).toBeDefined();
    });

    it("includes Revenue when the principal is a manager", async () => {
        const compiled = loadCompiledDashboardJson();
        const { sales, metrics } = await loadSeed();
        const manager = {
            ...PUBLIC_READER_PRINCIPAL,
            id: "test-manager",
            claims: [{ uri: "https://schemas.vela.dev/role", value: "manager" }],
        };
        const payload = await renderInitialPayload({
            compiled,
            sales,
            metrics,
            principal: manager,
        });
        expect(payload.panels["Revenue"]).toBeDefined();
    });

    it("returns dashboardVisible=false when the top-level gate fails", async () => {
        const compiled = loadCompiledDashboardJson();
        const { sales, metrics } = await loadSeed();
        const unauth = {
            ...PUBLIC_READER_PRINCIPAL,
            id: "test-anon",
            claims: [{ uri: "https://schemas.vela.dev/role", value: "guest" }],
        };
        const payload = await renderInitialPayload({
            compiled,
            sales,
            metrics,
            principal: unauth,
        });
        expect(payload.dashboardVisible).toBe(false);
        expect(Object.keys(payload.panels)).toHaveLength(0);
    });
});

describe("renderDashboardHtml", () => {
    it("emits panel titles in the SSR'd subtree", async () => {
        const compiled = loadCompiledDashboardJson();
        const { sales, metrics } = await loadSeed();
        const { html } = await renderDashboardHtml({ compiled, sales, metrics });
        expect(html).toContain("Latency p99");
        expect(html).toContain("Error rate");
        expect(html).toContain("Top errors");
        // Revenue should NOT appear — engineer role can't see it.
        expect(html).not.toContain(">Revenue<");
    });

    it("emits at least one data row per panel", async () => {
        const compiled = loadCompiledDashboardJson();
        const { sales, metrics } = await loadSeed();
        const { payload } = await renderDashboardHtml({ compiled, sales, metrics });
        for (const title of Object.keys(payload.panels)) {
            const p = payload.panels[title];
            // Seed data spans a 7-day range ending 2026-08-08; the
            // default `last-24h` filter should surface at least one
            // row per panel.
            expect(p.rows.length).toBeGreaterThan(0);
        }
    });
});

describe("renderFullPage (end-to-end shell composition)", () => {
    it("returns HTML with panel titles visible before wasm boots", async () => {
        const html = await renderFullPage();
        // The success-criterion assertion — a `curl` verifier looks
        // for these titles in the returned HTML.
        expect(html).toContain("engineering-metrics");
        expect(html).toContain("Latency p99");
        expect(html).toContain("Error rate");
        expect(html).toContain("Top errors");
    });

    it("carries a hydration payload as a JSON script tag", async () => {
        const html = await renderFullPage();
        expect(html).toContain('<script type="application/json" id="vela-dashboard-ssr">');
        expect(html).toContain('data-vela-dashboard-ssr="true"');
    });

    it("escapes </script> in the JSON payload so it can't close the tag", async () => {
        // Even though the payload doesn't contain '<script>', the
        // encoder MUST escape `<` — assert it does.
        const html = await renderFullPage();
        const jsonStart = html.indexOf('id="vela-dashboard-ssr">') + 'id="vela-dashboard-ssr">'.length;
        const jsonEnd = html.indexOf("</script>", jsonStart);
        const jsonSlice = html.slice(jsonStart, jsonEnd);
        // The literal `<` should NEVER appear in the JSON slice —
        // every one is escaped as `<`.
        expect(jsonSlice.includes("<")).toBe(false);
    });

    it("preserves the shell's shipped chrome (auth buttons, badge)", async () => {
        const html = await renderFullPage();
        expect(html).toContain('id="login-alice"');
        expect(html).toContain('id="notif-toggle"');
        expect(html).toContain('id="filter-bar"');
    });

    it("injects the SSR panels INSIDE the #dashboard mount", async () => {
        const shell = loadShellHtml();
        expect(shell).toContain('<div id="dashboard"');
        const html = await renderFullPage();
        // The mount was `<div id="dashboard"...></div>` (empty); now
        // it must be non-empty (contains the SSR subtree).
        expect(html).toMatch(/<div id="dashboard"[^>]*>[\s\S]*vela-dashboard-panels-ssr/);
    });
});
