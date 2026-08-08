// @vela/identity-enterprise-sso — SAML 2.0 identity provider (Phase-1
// launch set: local, passkeys, OIDC, enterprise-SSO).
//
// See ./provider.ts for the redirect-flow constraint + the seeded
// principal contract with the Rust `install_saml` router in
// `crates/identity-enterprise-sso`.

export {
  createSamlProvider,
} from "./provider.js";
export type {
  SamlAuthPayload,
  SamlLogoutOptions,
  SamlProviderOptions,
  SamlSloInitResponse,
} from "./provider.js";
