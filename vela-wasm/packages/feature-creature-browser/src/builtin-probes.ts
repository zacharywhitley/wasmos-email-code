// Presence-only probes for browser:* WIT packages whose availability can
// be answered by a small `typeof` / property check without a full WIT
// implementer package. These do NOT prove the shim exists — the whole
// point is that `@tegmentum/browser-<name>-js` shims may not have shipped
// yet, yet the browser API they'd wrap is already trivial to detect.
//
// Each probe returns `available` when the underlying browser API is
// present, `browser-missing` when it isn't. Sub-features are intentionally
// omitted: without a shim to enumerate progressive layers, all we can
// honestly report is API-family presence.
//
// Register the whole bundle at once with `registerBuiltinProbes(registry)`,
// or pick individually via the exported map. Full-shim probes (like
// `@tegmentum/browser-webgpu-js`'s `probe`) always win — `register()`
// overwrites, so calling `registerBuiltinProbes` first and then registering
// the real shim probes gives you the strongest available answer per
// package with zero extra ceremony.

import type { ProbeFn, ProbeRegistry } from "./probe-registry.js";

type PresenceCheck = (env: {
  navigator?: Navigator;
  document?: Document;
}) => boolean;

/**
 * Table of WIT-package identifier → presence check. Kept small and
 * additive; a shim package that ships a full `probe(env)` should replace
 * these entries when the caller registers its module, not extend them.
 */
export const BUILTIN_PROBES: Record<string, PresenceCheck> = {
  "browser:animation": () =>
    typeof Animation === "function" &&
    typeof Element !== "undefined" &&
    typeof (Element as unknown as { prototype: { animate?: unknown } }).prototype
      ?.animate === "function",
  "browser:battery": ({ navigator }) =>
    typeof (navigator as unknown as { getBattery?: unknown })?.getBattery ===
    "function",
  "browser:bluetooth": ({ navigator }) =>
    typeof (navigator as unknown as { bluetooth?: unknown })?.bluetooth !==
    "undefined",
  "browser:broadcast-channel": () => typeof BroadcastChannel === "function",
  "browser:cache": ({ navigator }) =>
    typeof caches !== "undefined" ||
    typeof (navigator as unknown as { caches?: unknown })?.caches !== "undefined",
  "browser:canvas@0.1.0": () =>
    typeof HTMLCanvasElement === "function" ||
    typeof OffscreenCanvas === "function",
  "browser:clipboard": ({ navigator }) =>
    typeof navigator?.clipboard !== "undefined",
  "browser:console": () => typeof console !== "undefined",
  "browser:contacts": ({ navigator }) =>
    typeof (navigator as unknown as { contacts?: unknown })?.contacts !==
    "undefined",
  "browser:cookie-store": ({ navigator }) =>
    typeof (navigator as unknown as { cookieStore?: unknown })?.cookieStore !==
    "undefined",
  "browser:credential-management": ({ navigator }) =>
    typeof navigator?.credentials !== "undefined",
  "browser:crypto": () =>
    typeof crypto !== "undefined" && typeof crypto.subtle !== "undefined",
  "browser:dom": ({ document }) =>
    typeof document !== "undefined" && typeof Element !== "undefined",
  "browser:eme": ({ navigator }) =>
    typeof (navigator as unknown as { requestMediaKeySystemAccess?: unknown })
      ?.requestMediaKeySystemAccess === "function",
  "browser:events": () => typeof EventTarget === "function",
  "browser:fedcm": () => typeof IdentityCredential !== "undefined",
  "browser:fetch": () => typeof fetch === "function",
  "browser:file-system": ({ navigator }) =>
    typeof navigator?.storage?.getDirectory === "function",
  "browser:fullscreen": ({ document }) =>
    typeof document?.exitFullscreen === "function",
  "browser:gamepad": ({ navigator }) =>
    typeof navigator?.getGamepads === "function",
  "browser:geolocation": ({ navigator }) =>
    typeof navigator?.geolocation !== "undefined",
  "browser:hid": ({ navigator }) =>
    typeof (navigator as unknown as { hid?: unknown })?.hid !== "undefined",
  "browser:history": () =>
    typeof history !== "undefined" &&
    typeof (history as unknown as { pushState?: unknown }).pushState === "function",
  "browser:idle-detection": () => typeof IdleDetector === "function",
  "browser:indexeddb": () => typeof indexedDB !== "undefined",
  "browser:media": ({ navigator }) =>
    typeof MediaStream === "function" ||
    typeof (navigator as unknown as { mediaDevices?: unknown })?.mediaDevices !==
      "undefined",
  "browser:media-session": ({ navigator }) =>
    typeof (navigator as unknown as { mediaSession?: unknown })?.mediaSession !==
    "undefined",
  "browser:midi": ({ navigator }) =>
    typeof navigator?.requestMIDIAccess === "function",
  "browser:network-info": ({ navigator }) =>
    typeof (navigator as unknown as { connection?: unknown })?.connection !==
    "undefined",
  "browser:notifications": () => typeof Notification !== "undefined",
  "browser:payment": () => typeof PaymentRequest === "function",
  "browser:payment-handler": () => typeof PaymentInstruments === "function",
  "browser:performance": () => typeof performance !== "undefined",
  "browser:presentation": ({ navigator }) =>
    typeof (navigator as unknown as { presentation?: unknown })?.presentation !==
    "undefined",
  "browser:push": () => typeof PushManager === "function",
  "browser:screen": () => typeof screen !== "undefined",
  "browser:sensor": () =>
    // Base `Sensor` is abstract; the reliable presence check is that at
    // least one concrete sensor class is exposed. `Accelerometer` is the
    // one every implementation ships when the API is present at all.
    typeof Accelerometer === "function",
  "browser:serial": ({ navigator }) =>
    typeof (navigator as unknown as { serial?: unknown })?.serial !==
    "undefined",
  "browser:service-worker": ({ navigator }) =>
    typeof navigator?.serviceWorker !== "undefined",
  "browser:speech-recognition": () =>
    typeof (globalThis as unknown as { SpeechRecognition?: unknown })
      .SpeechRecognition !== "undefined" ||
    typeof (globalThis as unknown as { webkitSpeechRecognition?: unknown })
      .webkitSpeechRecognition !== "undefined",
  "browser:speech-synthesis": () => typeof speechSynthesis !== "undefined",
  "browser:storage": ({ navigator }) => typeof navigator?.storage !== "undefined",
  "browser:usb": ({ navigator }) =>
    typeof (navigator as unknown as { usb?: unknown })?.usb !== "undefined",
  "browser:vibration": ({ navigator }) => typeof navigator?.vibrate === "function",
  "browser:wake-lock": ({ navigator }) =>
    typeof (navigator as unknown as { wakeLock?: unknown })?.wakeLock !==
    "undefined",
  "browser:web-audio": () =>
    typeof AudioContext !== "undefined" ||
    typeof (globalThis as unknown as { webkitAudioContext?: unknown })
      .webkitAudioContext !== "undefined",
  "browser:web-locks": ({ navigator }) => typeof navigator?.locks !== "undefined",
  "browser:web-transport": () => typeof WebTransport === "function",
  "browser:webauthn": () =>
    typeof PublicKeyCredential !== "undefined" &&
    typeof PublicKeyCredential.isConditionalMediationAvailable === "function",
  "browser:webrtc": () =>
    typeof RTCPeerConnection === "function" && typeof RTCDataChannel === "function",
  "browser:websocket": () => typeof WebSocket === "function",
  "browser:worker": () => typeof Worker === "function",
};

function toProbe(check: PresenceCheck): ProbeFn {
  return (env) =>
    check(env) ? { state: "available" } : { state: "browser-missing" };
}

// -------------------------------------------------------------------
// Sub-feature-aware probes for packages whose taxonomy is documented in
// feature-creature's `browser-subfeatures.toml`. Mirrors the
// SUBFEATURE_PROBES table in `web/js/browser-report.js`.
// -------------------------------------------------------------------

type SubState = "available" | "browser-missing";

function forAllSub(names: readonly string[], state: SubState): Record<string, SubState> {
  const out: Record<string, SubState> = {};
  for (const n of names) out[n] = state;
  return out;
}

const SW_SUBS = ["basic", "sync", "periodic-sync", "push"] as const;
function probeServiceWorker(): { state: SubState; subfeatures: Record<string, SubState> } {
  const nav = (globalThis as unknown as { navigator?: Navigator }).navigator;
  if (!nav?.serviceWorker) {
    return { state: "browser-missing", subfeatures: forAllSub(SW_SUBS, "browser-missing") };
  }
  const swrp = (globalThis as unknown as {
    ServiceWorkerRegistration?: { prototype?: Record<string, unknown> };
  }).ServiceWorkerRegistration?.prototype;
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      sync: swrp && "sync" in swrp ? "available" : "browser-missing",
      "periodic-sync": swrp && "periodicSync" in swrp ? "available" : "browser-missing",
      push: swrp && "pushManager" in swrp ? "available" : "browser-missing",
    },
  };
}

const WORKER_SUBS = ["dedicated", "shared", "module"] as const;
function probeWorkerSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  if (typeof Worker !== "function") {
    return { state: "browser-missing", subfeatures: forAllSub(WORKER_SUBS, "browser-missing") };
  }
  const hasShared =
    typeof (globalThis as unknown as { SharedWorker?: unknown }).SharedWorker ===
    "function";
  return {
    state: "available",
    subfeatures: {
      dedicated: "available",
      shared: hasShared ? "available" : "browser-missing",
      // Module workers are supported wherever Worker is on modern engines;
      // detecting for real requires instantiating one.
      module: "available",
    },
  };
}

const STORAGE_SUBS = ["basic", "estimate", "persist", "directory"] as const;
function probeStorageSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const nav = (globalThis as unknown as { navigator?: Navigator }).navigator;
  const s = nav?.storage;
  if (!s) {
    return { state: "browser-missing", subfeatures: forAllSub(STORAGE_SUBS, "browser-missing") };
  }
  const sm = s as unknown as {
    estimate?: unknown;
    persist?: unknown;
    getDirectory?: unknown;
  };
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      estimate: typeof sm.estimate === "function" ? "available" : "browser-missing",
      persist: typeof sm.persist === "function" ? "available" : "browser-missing",
      directory: typeof sm.getDirectory === "function" ? "available" : "browser-missing",
    },
  };
}

const WEBAUTHN_SUBS = [
  "basic",
  "conditional-mediation",
  "platform-auth",
  "client-capabilities",
] as const;
function probeWebauthnSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const PKC = (globalThis as unknown as {
    PublicKeyCredential?: {
      isConditionalMediationAvailable?: unknown;
      isUserVerifyingPlatformAuthenticatorAvailable?: unknown;
      getClientCapabilities?: unknown;
    };
  }).PublicKeyCredential;
  if (typeof PKC === "undefined") {
    return { state: "browser-missing", subfeatures: forAllSub(WEBAUTHN_SUBS, "browser-missing") };
  }
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      "conditional-mediation":
        typeof PKC.isConditionalMediationAvailable === "function"
          ? "available"
          : "browser-missing",
      "platform-auth":
        typeof PKC.isUserVerifyingPlatformAuthenticatorAvailable === "function"
          ? "available"
          : "browser-missing",
      "client-capabilities":
        typeof PKC.getClientCapabilities === "function"
          ? "available"
          : "browser-missing",
    },
  };
}

/**
 * Rich, sub-feature-aware probes. Registered by `registerBuiltinProbes`
 * with priority over the boolean BUILTIN_PROBES table so a package with
 * an entry here gets the per-layer answer instead of the presence-only
 * one. Full-shim probes still win — `register()` overwrites when a
 * shim's own probe is registered after.
 */
export const SUBFEATURE_PROBES: Record<string, () => ProbeResult> = {
  "browser:service-worker": probeServiceWorker,
  "browser:worker": probeWorkerSubs,
  "browser:storage": probeStorageSubs,
  "browser:webauthn": probeWebauthnSubs,
};

interface ProbeResult {
  state: SubState;
  subfeatures?: Record<string, SubState>;
}

/**
 * Register every built-in presence probe on the given registry. Returns
 * the registry for chaining. Later `registry.register(pkg, fn)` calls
 * overwrite any built-in for that package, so a real shim's `probe(env)`
 * always wins.
 */
export function registerBuiltinProbes(registry: ProbeRegistry): ProbeRegistry {
  // Sub-feature-rich probes first — they'll be overwritten by any
  // presence-only entry below, but the presence-only entries are only
  // used when the rich probes don't exist for that package.
  for (const [pkg, check] of Object.entries(BUILTIN_PROBES)) {
    if (SUBFEATURE_PROBES[pkg]) continue;
    registry.register(pkg, toProbe(check));
  }
  for (const [pkg, rich] of Object.entries(SUBFEATURE_PROBES)) {
    registry.register(pkg, () => rich());
  }
  return registry;
}

declare const Accelerometer: unknown;
declare const Animation: unknown;
declare const AudioContext: unknown;
declare const BroadcastChannel: unknown;
declare const caches: unknown;
declare const crypto: { subtle?: unknown } | undefined;
declare const Element: unknown;
declare const EventTarget: unknown;
declare const fetch: unknown;
declare const history: unknown;
declare const HTMLCanvasElement: unknown;
declare const IdentityCredential: unknown;
declare const IdleDetector: unknown;
declare const indexedDB: unknown;
declare const MediaStream: unknown;
declare const Notification: unknown;
declare const OffscreenCanvas: unknown;
declare const PaymentInstruments: unknown;
declare const PaymentRequest: unknown;
declare const performance: unknown;
declare const PublicKeyCredential:
  | { isConditionalMediationAvailable?: unknown }
  | undefined;
declare const PushManager: unknown;
declare const RTCDataChannel: unknown;
declare const RTCPeerConnection: unknown;
declare const screen: unknown;
declare const speechSynthesis: unknown;
declare const WebSocket: unknown;
declare const WebTransport: unknown;
declare const Worker: unknown;
