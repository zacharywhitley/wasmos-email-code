// @vela/identity-passkeys — WebAuthn/passkey IdentityProvider.
//
// See ./provider.ts for the provider commentary + ./encoding.ts for
// the base64url helpers. Sibling of the Rust-side `identity-passkeys`
// crate — the two produce identical `Principal` shapes for the same
// upstream passkey session (that promise is D-015 §"Enforcement at
// every boundary": browser and server see the same principal).

export {
  createPasskeyProvider,
} from "./provider.js";
export type {
  PasskeyProvider,
  PasskeyProviderConfig,
  RegisterRequest,
} from "./provider.js";

// The base64url helpers are exported so callers writing custom
// browser-side flows (advanced deployments, tests) can reuse the
// same encoding this package uses internally without pulling in
// `webauthn-json` as a duplicate.
export { base64urlDecode, base64urlEncode } from "./encoding.js";
