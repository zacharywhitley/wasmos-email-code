/**
 * `tegmentum:webauthn-bridge` plugin family.
 *
 * Browser-side host implementation the `pkcs11-webauthn-adapter`
 * wasm component imports (Layer-4 pkcs11 backend). Consumer side
 * is `@vela/identity-passkeys/pkcs11-mode`.
 *
 * Interfaces:
 *  - `tegmentum:webauthn-bridge/bridge@0.1.0`
 *
 * Implementations:
 *  - `browser` — routes to `navigator.credentials.{create,get}`
 *    plus an IndexedDB-backed credential roster.
 */

export { webauthnBridgePlugin, WEBAUTHN_BRIDGE_INTERFACE } from './plugin.js'
export { webauthnBrowserImplementation } from './adapter.js'

// Single-interface family — the array is a one-entry list to
// match the `plugins: WasiPlugin[]` bundle shape the standard-plugin
// factories in `../../index.ts` return.
import { webauthnBridgePlugin } from './plugin.js'
import type { WasiPlugin } from '../../core/types.js'
export const webauthnBridgePlugins: WasiPlugin[] = [webauthnBridgePlugin]
