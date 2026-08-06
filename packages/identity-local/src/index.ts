// @vela/identity-local — first-party local username/password identity
// provider.
//
// The dev-friendly baseline for `vela init` with no external
// dependencies. Talks JSON to the identity-local Rust crate's mounted
// routes (`POST /identity/local/{register,login,logout}` + `GET
// /identity/local/current`) and implements the @wasmos/auth
// `IdentityProvider` contract.
//
// Sibling of @vela/identity-passkeys, @vela/identity-oidc,
// @vela/identity-enterprise-sso; ships alongside @vela/authz-dev as
// the Phase-1 default pair.
//
// Wiring:
//
// ```ts
// import { installAuth } from "@wasmos/auth";
// import { createDevProvider } from "@vela/authz-dev";
// import { createLocalProvider } from "@vela/identity-local";
//
// const identity = createLocalProvider();
// await identity.hydrate(); // seed the cache from `/current`
// installAuth({
//   provider: { identity, authorization: createDevProvider() },
// });
// ```

export {
  createLocalProvider,
  passwordRequest,
} from "./provider.js";
export type {
  LocalProvider,
  LocalProviderOptions,
} from "./provider.js";
