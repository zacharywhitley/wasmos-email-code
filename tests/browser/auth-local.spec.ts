// tests/browser/auth-local.spec.ts
//
// Placeholder Playwright spec for the auth-local showcase example.
// The full spec — mount, register, sign-in, protected-call, sign-out
// round-trip — is PR 8's scope (PLAN.md §14.4.B "auth-showcase
// examples + `vela init` prompt" → PR 8 "Playwright specs"). This file
// exists so the harness picks up the four `tests/browser/auth-*.spec.ts`
// paths and to keep the naming layout stable across the PR-7 → PR-8
// handoff.
//
// TODO(PR-8): un-skip and implement the round-trip. The example
// server on 127.0.0.1:8090 seeds `alice`/`sekret` at startup; the
// Vite frontend on http://localhost:5301 proxies /identity/* +
// /demo/* to the backend.

import { test } from "@playwright/test";

test.skip("auth-local end-to-end round-trip (implemented in PR 8)", () => {
  // Intentionally empty — see the module docstring.
});
