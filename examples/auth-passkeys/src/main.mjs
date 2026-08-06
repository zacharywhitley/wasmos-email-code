// examples/auth-passkeys — Vela auth showcase (identity-passkeys).
//
// TODO(PR-7-follow-up): wire against a live axum backend that mounts
// identity_passkeys::install_passkeys. Until then this file installs
// the @vela/identity-passkeys provider so import paths + package.json
// deps are exercised, but the register / assert buttons are disabled
// in the HTML because the four ceremony routes have no listener.

import { installAuth, useAuth } from "@wasmos/auth";
import { createDevProvider } from "@vela/authz-dev";
import { createPasskeyProvider } from "@vela/identity-passkeys";

const identity = createPasskeyProvider({
  rpId: "localhost",
  mountPath: "/identity/passkeys",
});
const authorization = createDevProvider();

installAuth({ provider: { identity, authorization } });

const status = document.getElementById("status");
if (status) {
  status.textContent =
    "identity-passkeys provider installed (buttons disabled until PR-7 follow-up wires the backend server)";
}

// `useAuth()` invoked so the runtime warms up its subscribe channel;
// the accessor bundle is what a framework adapter would wrap.
useAuth();
