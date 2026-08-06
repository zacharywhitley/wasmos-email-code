// tests/browser/auth-passkeys.spec.ts
//
// Placeholder Playwright spec for the auth-passkeys showcase example.
// The full spec — WebAuthn register + assert against a
// `SoftPasskey`-shaped mock of `navigator.credentials.{create,get}` —
// is PR 8's scope. See `examples/auth-passkeys/README.md` for the
// wiring outline; the backend binary itself is a PR-7 follow-up.

import { test } from "@playwright/test";

test.skip("auth-passkeys register + assert round-trip (implemented in PR 8)", () => {
  // Intentionally empty — see the module docstring.
});
