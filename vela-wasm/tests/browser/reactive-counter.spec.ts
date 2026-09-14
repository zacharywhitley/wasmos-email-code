// tests/browser/reactive-counter.spec.ts
//
// End-to-end Playwright spec for the examples/reactive-counter showcase,
// exercising the @vela/reactive triad (derive / effect / compute) through
// a real DOM per PLAN §14.4.A + D-014 (progressive reactivity).
//
// Scope covered here:
//   • derive       — `a + b` written to #sum on every dep flip.
//   • effect       — #status rewritten on every #a/#b/#c flip.
//   • compute      — (a+b)² memoized behind a ReadonlyCell whose
//                    .subscribe(fn) only fires on VALUE change.
//   • dep-chain    — a change to a shared upstream (#b) fans out to
//                    every downstream primitive within one rAF tick.
//   • batching     — three rapid synthetic `input` events on the
//                    same JS task coalesce into ONE compute recompute
//                    and ONE effect fire (asserted via
//                    squared-log line count + final status text).
//
// Cycle detection is deliberately NOT exercised from here: the
// example does not expose an affordance to trigger a cycle at
// runtime (per D-014 cycle throws are synchronous at REGISTRATION
// time), so that guarantee is covered at unit-test level in
// packages/reactive/src/graph.test.ts. Adding a debug button just
// to prove it in the browser would require touching the example
// for no additional coverage.
//
// The Vite dev server is orchestrated by playwright.config.ts
// (see the "reactive-counter" entry in the SPECS map): pure
// static frontend on http://127.0.0.1:5310, no backend, no wasm.

import { expect, test, type Page } from "@playwright/test";

const FRONTEND = "http://127.0.0.1:5310";

// The example's main.mjs sets `<html data-vela-reactive-ready>` at the
// end of its boot sequence — AFTER `flushSync()` has applied the
// first pass. Waiting on that attribute means every assertion below
// runs against a page whose reactive graph has already produced its
// initial values, so `#sum`, `#squared`, and `#status` are populated
// (not the placeholder "…" the HTML ships with).
async function bootAndWaitReady(page: Page): Promise<void> {
    await page.goto(FRONTEND);
    await page.waitForFunction(
        () =>
            document.documentElement.hasAttribute(
                "data-vela-reactive-ready",
            ),
        undefined,
        { timeout: 10_000 },
    );
}

test.describe("@vela/reactive — Reactivity 101 showcase", () => {
    test("derive: input flips update the summed output on the next tick", async ({
        page,
    }) => {
        // Any uncaught page-level error during the spec is a spec
        // failure — a silent JS explosion during flush shouldn't
        // masquerade as a stale text assertion.
        const pageErrors: string[] = [];
        page.on("pageerror", (err) => pageErrors.push(String(err)));

        await bootAndWaitReady(page);

        const sum = page.getByTestId("sum");
        // Seeded a=3, b=4 — the boot flushSync() has already written
        // 7 into #sum before data-vela-reactive-ready was set.
        await expect(sum).toHaveText("7");

        // a=10 → sum=14 on the next rAF (toHaveText auto-retries).
        await page.getByTestId("a").fill("10");
        await expect(sum).toHaveText("14");

        // b=20 → sum=30.
        await page.getByTestId("b").fill("20");
        await expect(sum).toHaveText("30");

        expect(pageErrors, "no page errors during derive path").toEqual([]);
    });

    test("effect: status line re-fires on every input change; a non-dep input does not fire the compute subscriber", async ({
        page,
    }) => {
        await bootAndWaitReady(page);

        const status = page.getByTestId("status");
        // The boot flushSync() ran the effect once with the seeded
        // values, so the initial status text already reflects
        // a=3 b=4 c=0. The trailing "(tick @ HH:MM:SS)" segment is
        // wall-clock-dependent, so match on the a/b/c prefix only.
        await expect(status).toHaveText(/a=3\s+b=4\s+c=0/);

        // The compute cell reads #a and #b — NOT #c. Setting #c
        // must fire the status effect but leave the squared-log's
        // subscribe fanout untouched. Capture the log length so a
        // future change to the boot behaviour (e.g. an initial
        // synchronous subscribe fire) still lets this assertion
        // measure the delta rather than the absolute count.
        const logLocator = page
            .getByTestId("squared-log")
            .locator("div");
        const logBefore = await logLocator.count();

        await page.getByTestId("c").fill("5");
        await expect(status).toHaveText(/a=3\s+b=4\s+c=5/);

        // A second flip re-fires the effect with the new #c value.
        await page.getByTestId("c").fill("9");
        await expect(status).toHaveText(/a=3\s+b=4\s+c=9/);

        // Nudge past two paint frames so any stray subscribe fire
        // scheduled by the #c flips has actually had a chance to
        // append before we assert non-growth — otherwise the count
        // check could pass by racing the append instead of by the
        // graph correctly excluding #c from the compute's deps.
        await page.evaluate(
            () =>
                new Promise((resolve) =>
                    requestAnimationFrame(() =>
                        requestAnimationFrame(() => resolve(null)),
                    ),
                ),
        );

        const logAfter = await logLocator.count();
        expect(
            logAfter,
            "compute subscriber does not fire when a non-dep input (#c) changes",
        ).toBe(logBefore);
    });

    test("compute: subscribe fires on value change; same-value re-computation is memoized", async ({
        page,
    }) => {
        await bootAndWaitReady(page);

        const squared = page.getByTestId("squared");
        const logLocator = page
            .getByTestId("squared-log")
            .locator("div");

        // The derive-over-compute has already written (3+4)² = 49
        // into #squared during boot. The compute cell's own
        // .subscribe(fn) is a CHANGE listener though — it does not
        // fire synchronously on subscribe, and the boot flushSync
        // never transitioned the cached value FROM anything TO
        // 49 (it just populated the cache on first .get()), so the
        // running log starts empty.
        await expect(squared).toHaveText("49");
        await expect(logLocator).toHaveCount(0);

        // First distinct compute output: (1+4)² = 25. Log grows to 1.
        await page.getByTestId("a").fill("1");
        await expect(squared).toHaveText("25");
        await expect(logLocator).toHaveCount(1);
        await expect(logLocator.last()).toHaveText("squared → 25");

        // Same computed OUTPUT, distinct upstream INPUT: (-9+4)² = 25
        // = the previous cached value. The sum derive rewrites #sum
        // to "-5" (a real DOM change), but compute.ts's Object.is
        // guard MUST suppress the subscribe re-notify — otherwise
        // memoization is broken and every dep flip would pay the
        // downstream cost even when nothing observable changed.
        await page.getByTestId("a").fill("-9");
        await expect(page.getByTestId("sum")).toHaveText("-5");
        await expect(squared).toHaveText("25");

        // Give any stray subscribe fire two rAFs to actually land
        // before we assert non-growth (see the effect test for the
        // same guard rationale).
        await page.evaluate(
            () =>
                new Promise((resolve) =>
                    requestAnimationFrame(() =>
                        requestAnimationFrame(() => resolve(null)),
                    ),
                ),
        );
        await expect(logLocator).toHaveCount(1);

        // A third flip that DOES change the value proves subscribe
        // is still wired end-to-end: (10+4)² = 196 → log grows to 2.
        await page.getByTestId("a").fill("10");
        await expect(squared).toHaveText("196");
        await expect(logLocator).toHaveCount(2);
        await expect(logLocator.last()).toHaveText("squared → 196");
    });

    test("dep-chain: a single input flip reaches every downstream primitive on the same tick", async ({
        page,
    }) => {
        await bootAndWaitReady(page);

        // #b feeds three fanouts:
        //   • the sum derive (direct),
        //   • the squared derive (via the compute cell),
        //   • the status effect (direct).
        // A single set() must propagate to all three sinks — none
        // may still be showing stale content once the tick has run.
        await page.getByTestId("b").fill("6");

        await expect(page.getByTestId("sum")).toHaveText("9");
        await expect(page.getByTestId("squared")).toHaveText("81");
        await expect(page.getByTestId("status")).toHaveText(
            /a=3\s+b=6\s+c=0/,
        );
    });

    test("batching: three input events in one JS task coalesce into one compute recompute and one effect fire", async ({
        page,
    }) => {
        await bootAndWaitReady(page);

        const logLocator = page
            .getByTestId("squared-log")
            .locator("div");
        // Baseline is 0 — subscribe is change-triggered and boot's
        // initial cache population does not count as a change.
        await expect(logLocator).toHaveCount(0);

        // Fire three synthetic `input` events on #a within the same
        // microtask WITHOUT awaiting between them. The scheduler's
        // Set-backed queue makes schedule() idempotent per tick, so
        // all three propagations must coalesce into ONE rAF flush:
        //
        //   • sum derive runs once with a="7" (not three times).
        //   • compute cell recomputes once, memo caches 121.
        //   • compute subscribe fires once → log grows by ONE.
        //   • status effect fires once with a=7.
        //
        // This is the batching guarantee that D-014's rAF scheduler
        // is meant to provide; a broken scheduler shows up here as
        // logLocator having count 3.
        await page.evaluate(() => {
            const a = document.getElementById("a") as HTMLInputElement;
            for (const v of ["5", "6", "7"]) {
                a.value = v;
                a.dispatchEvent(new Event("input", { bubbles: true }));
            }
        });

        await expect(page.getByTestId("sum")).toHaveText("11");
        await expect(page.getByTestId("squared")).toHaveText("121");
        await expect(page.getByTestId("status")).toHaveText(
            /a=7\s+b=4\s+c=0/,
        );

        await expect(logLocator).toHaveCount(1);
        await expect(logLocator.last()).toHaveText("squared → 121");
    });
});
