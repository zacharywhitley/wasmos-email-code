// examples/auth-enterprise-sso — Vela auth showcase.
//
// TODO(PR-7-follow-up): wire against a live axum backend that mounts
// identity_enterprise_sso::install_saml + an in-process
// saml_rs::Saml<Idp> under
// crates/identity-enterprise-sso/examples/auth_saml_server.rs. Today
// the file installs the SAML provider so package + import paths are
// exercised; the buttons are disabled in the HTML because
// /identity/saml/{provider}/login has no listener.

import { installAuth, useAuth } from "@wasmos/auth";
import { createDevProvider } from "@vela/authz-dev";
import { createSamlProvider } from "@vela/identity-enterprise-sso";

const identity = createSamlProvider({
  baseUrl: "/identity/saml",
});
const authorization = createDevProvider();

installAuth({ provider: { identity, authorization } });

const status = document.getElementById("status");
if (status) {
  status.textContent =
    "identity-enterprise-sso provider installed (buttons disabled until PR-7 follow-up wires the in-process IdP + backend server)";
}

useAuth();
