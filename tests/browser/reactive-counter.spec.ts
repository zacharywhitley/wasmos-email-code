// tests/browser/reactive-counter.spec.ts
//
// End-to-end spec for the @vela/reactive Reactivity-101 showcase.
//
// PLACEHOLDER — the follow-up PR fills in the real assertions:
//   1. Boot the Vite dev server on http://127.0.0.1:5310 (add an
//      entry to `playwright.config.ts` webServer[]).
//   2. Golden path: navigate → verify #sum shows 7 (a=3 + b=4).
//   3. Type "5" into #a → verify #sum → 9, #squared → 81, effect
//      status line updated with a=5.
//   4. Verify `.subscribe(fn)` memoization: type the SAME value
//      again → the squared-log DOES NOT gain a new line.
//   5. Verify batching: type "1" then "2" then "3" into #a
//      rapidly → the status line updates ONCE with a=3.
//
// Skipped for the Phase-1 landing so the PR ships the primitive
// runtime + JS-level test coverage; the Playwright rig requires a
// webServer entry in playwright.config.ts that this PR would need
// to touch orthogonally. That wiring is the next PR.

import { test } from "@playwright/test";

test.describe.skip("@vela/reactive — Reactivity 101 showcase", () => {
    test("PR-follow-up: end-to-end spec for derive / effect / compute reactivity", () => {
        // Intentionally unimplemented — see file header for the plan.
    });
});
