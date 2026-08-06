// examples/auth-oidc — Vela auth showcase (identity-oidc).
//
// TODO(PR-7-follow-up): wire against a live axum backend that mounts
// identity_oidc::install_oidc + a small mock OP under
// crates/identity-oidc/examples/mock_op.rs. Today the file installs
// the provider so package + import paths are exercised; the buttons
// are disabled in the HTML because the /identity/oidc/{mock-op}/authorize
// route has no listener.

import { installAuth, useAuth } from "@wasmos/auth";
import { createDevProvider } from "@vela/authz-dev";
import { createOidcProvider } from "@vela/identity-oidc";

const identity = createOidcProvider({
  baseUrl: "/identity/oidc",
  // On the real deployment, hydration happens off the seeded
  // <script type="application/json" id="__vela_principal__"> tag
  // the server-side template writes after the OIDC callback lands.
});
const authorization = createDevProvider();

installAuth({ provider: { identity, authorization } });

const status = document.getElementById("status");
if (status) {
  status.textContent =
    "identity-oidc provider installed (buttons disabled until PR-7 follow-up wires the mock OP + backend server)";
}

useAuth();
