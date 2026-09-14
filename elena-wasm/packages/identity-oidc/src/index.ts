// @vela/identity-oidc — OpenID Connect adapter for @wasmos/auth.
//
// See ./provider.ts for the runtime commentary. Ships alongside the
// sibling `identity-oidc` Rust crate that hosts the server routes;
// this package is the browser-lifecycle half.
//
// Not appropriate for production without a matching server-side mount
// — a browser-side redirect to `/identity/oidc/{provider}/authorize`
// only works when the axum handler is installed via
// `identity_oidc::install_oidc(router, registry, session_layer)`. Per
// D-015 §"Enforcement at every boundary", the authoritative
// authentication decision happens server-side; this package is the
// browser-facing wiring that mints the redirect and reads the seeded
// principal after the callback lands.

export {
  buildAuthorizeUrl,
  createOidcProvider,
  encodePayload,
} from "./provider.js";
export type {
  OidcAuthPayload,
  OidcIdentityProvider,
  OidcProviderOptions,
} from "./provider.js";
