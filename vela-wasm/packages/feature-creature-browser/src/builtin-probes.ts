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
 * Cache of async-detected sub-feature signals. WIT declares
 * `browser-probe.probe` as sync, so probes that need `await`ing a
 * SubtleCrypto call (Ed25519 today) can't answer directly. Callers
 * pre-run `runAsyncSubfeatureProbes()` and hand the cache to
 * `registerBuiltinProbes` — the crypto probe reads from it.
 */
export interface AsyncSubfeatureCache {
  ed25519: boolean;
}

/**
 * Run every browser-side sub-feature probe whose underlying API is
 * async. Result feeds the sync probes below via
 * `registerBuiltinProbes(registry, cache)`.
 */
export async function runAsyncSubfeatureProbes(): Promise<AsyncSubfeatureCache> {
  const cache: AsyncSubfeatureCache = { ed25519: false };
  const g = globalThis as unknown as {
    crypto?: { subtle?: { generateKey?: (a: unknown, e: boolean, u: string[]) => Promise<unknown> } };
  };
  try {
    if (g.crypto?.subtle?.generateKey) {
      const kp = await g.crypto.subtle.generateKey(
        { name: "Ed25519" },
        false,
        ["sign", "verify"],
      );
      cache.ed25519 = !!kp;
    }
  } catch {
    // fall through — cache.ed25519 stays false
  }
  return cache;
}

const CRYPTO_SUBS = ["basic", "get-random-values", "random-uuid", "ed25519"] as const;
function makeProbeCryptoSubs(asyncCache: AsyncSubfeatureCache) {
  return function probeCryptoSubs(): {
    state: SubState;
    subfeatures: Record<string, SubState>;
  } {
    const c = (globalThis as unknown as {
      crypto?: { subtle?: unknown; getRandomValues?: unknown; randomUUID?: unknown };
    }).crypto;
    if (!c || !c.subtle) {
      return { state: "browser-missing", subfeatures: forAllSub(CRYPTO_SUBS, "browser-missing") };
    }
    return {
      state: "available",
      subfeatures: {
        basic: "available",
        "get-random-values":
          typeof c.getRandomValues === "function" ? "available" : "browser-missing",
        "random-uuid": typeof c.randomUUID === "function" ? "available" : "browser-missing",
        ed25519: asyncCache.ed25519 ? "available" : "browser-missing",
      },
    };
  };
}

const MEDIA_SUBS = ["basic", "recorder", "get-user-media", "device-enumeration"] as const;
function probeMediaSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const g = globalThis as unknown as {
    MediaStream?: unknown;
    MediaRecorder?: unknown;
    navigator?: {
      mediaDevices?: { getUserMedia?: unknown; enumerateDevices?: unknown };
    };
  };
  const hasStream = typeof g.MediaStream === "function";
  const md = g.navigator?.mediaDevices;
  if (!hasStream && !md) {
    return { state: "browser-missing", subfeatures: forAllSub(MEDIA_SUBS, "browser-missing") };
  }
  return {
    state: "available",
    subfeatures: {
      basic: hasStream ? "available" : "browser-missing",
      recorder: typeof g.MediaRecorder === "function" ? "available" : "browser-missing",
      "get-user-media": typeof md?.getUserMedia === "function" ? "available" : "browser-missing",
      "device-enumeration":
        typeof md?.enumerateDevices === "function" ? "available" : "browser-missing",
    },
  };
}

const PERF_SUBS = ["basic", "observer", "memory", "longtask"] as const;
function probePerformanceSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const g = globalThis as unknown as {
    performance?: { now?: unknown; memory?: unknown };
    PerformanceObserver?: { supportedEntryTypes?: unknown } & (new () => unknown);
  };
  const p = g.performance;
  if (!p) {
    return { state: "browser-missing", subfeatures: forAllSub(PERF_SUBS, "browser-missing") };
  }
  const PO = g.PerformanceObserver;
  const supported = (PO?.supportedEntryTypes as string[] | undefined) ?? [];
  return {
    state: "available",
    subfeatures: {
      basic: typeof p.now === "function" ? "available" : "browser-missing",
      observer: typeof PO === "function" ? "available" : "browser-missing",
      memory: typeof p.memory !== "undefined" ? "available" : "browser-missing",
      longtask:
        Array.isArray(supported) && supported.includes("longtask")
          ? "available"
          : "browser-missing",
    },
  };
}

const AUDIO_SUBS = ["basic", "worklet", "offline", "analyser", "spatial"] as const;
function probeWebAudioSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const g = globalThis as unknown as {
    AudioContext?: unknown;
    webkitAudioContext?: unknown;
    AudioWorkletNode?: unknown;
    OfflineAudioContext?: unknown;
    AnalyserNode?: unknown;
    PannerNode?: unknown;
  };
  const AC = g.AudioContext ?? g.webkitAudioContext;
  if (typeof AC !== "function") {
    return { state: "browser-missing", subfeatures: forAllSub(AUDIO_SUBS, "browser-missing") };
  }
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      // `audioWorklet` is a getter with `this` assertion — accessing it
      // on the prototype throws. `AudioWorkletNode` global is the
      // portable presence marker.
      worklet: typeof g.AudioWorkletNode === "function" ? "available" : "browser-missing",
      offline: typeof g.OfflineAudioContext === "function" ? "available" : "browser-missing",
      analyser: typeof g.AnalyserNode === "function" ? "available" : "browser-missing",
      spatial: typeof g.PannerNode === "function" ? "available" : "browser-missing",
    },
  };
}

const WEBRTC_SUBS = ["basic", "data-channel", "media-streams", "insertable-streams"] as const;
function probeWebrtcSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const g = globalThis as unknown as {
    RTCPeerConnection?: { prototype?: { createDataChannel?: unknown } };
    RTCDataChannel?: unknown;
    RTCRtpScriptTransform?: unknown;
    navigator?: { mediaDevices?: { getUserMedia?: unknown } };
  };
  const PC = g.RTCPeerConnection as
    | (Function & { prototype?: { createDataChannel?: unknown } })
    | undefined;
  if (typeof PC !== "function") {
    return { state: "browser-missing", subfeatures: forAllSub(WEBRTC_SUBS, "browser-missing") };
  }
  const md = g.navigator?.mediaDevices;
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      "data-channel":
        typeof g.RTCDataChannel === "function" ||
        typeof PC.prototype?.createDataChannel === "function"
          ? "available"
          : "browser-missing",
      "media-streams":
        typeof md?.getUserMedia === "function" ? "available" : "browser-missing",
      "insertable-streams":
        typeof g.RTCRtpScriptTransform === "function" ? "available" : "browser-missing",
    },
  };
}

const FETCH_SUBS = [
  "basic",
  "abort-signal",
  "streaming-request",
  "keepalive",
  "priority",
] as const;
function probeFetchSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const g = globalThis as unknown as {
    fetch?: unknown;
    AbortController?: unknown;
    AbortSignal?: unknown;
    Request?: new (input: string, init?: unknown) => unknown;
  };
  if (typeof g.fetch !== "function") {
    return { state: "browser-missing", subfeatures: forAllSub(FETCH_SUBS, "browser-missing") };
  }
  let streaming: SubState = "browser-missing";
  try {
    if (g.Request) {
      new g.Request("about:blank", { method: "POST", duplex: "half", body: null });
      streaming = "available";
    }
  } catch {
    // fall through
  }
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      "abort-signal":
        typeof g.AbortController === "function" && typeof g.AbortSignal === "function"
          ? "available"
          : "browser-missing",
      "streaming-request": streaming,
      keepalive: "available",
      priority: "available",
    },
  };
}

const FS_SUBS = [
  "basic",
  "picker",
  "save-picker",
  "directory-picker",
  "sync-access-handle",
] as const;
function probeFileSystemSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const g = globalThis as unknown as {
    navigator?: { storage?: { getDirectory?: unknown } };
    showOpenFilePicker?: unknown;
    showSaveFilePicker?: unknown;
    showDirectoryPicker?: unknown;
    FileSystemFileHandle?: { prototype?: { createSyncAccessHandle?: unknown } };
  };
  const hasBasic = typeof g.navigator?.storage?.getDirectory === "function";
  if (!hasBasic) {
    return { state: "browser-missing", subfeatures: forAllSub(FS_SUBS, "browser-missing") };
  }
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      picker: typeof g.showOpenFilePicker === "function" ? "available" : "browser-missing",
      "save-picker":
        typeof g.showSaveFilePicker === "function" ? "available" : "browser-missing",
      "directory-picker":
        typeof g.showDirectoryPicker === "function" ? "available" : "browser-missing",
      "sync-access-handle":
        typeof g.FileSystemFileHandle?.prototype?.createSyncAccessHandle === "function"
          ? "available"
          : "browser-missing",
    },
  };
}

const IDB_SUBS = ["basic", "explicit-commit", "durability", "observer"] as const;
function probeIndexeddbSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const g = globalThis as unknown as {
    indexedDB?: unknown;
    IDBTransaction?: { prototype?: Record<string, unknown> };
    IDBObserver?: unknown;
  };
  if (typeof g.indexedDB === "undefined") {
    return { state: "browser-missing", subfeatures: forAllSub(IDB_SUBS, "browser-missing") };
  }
  const TX = g.IDBTransaction?.prototype;
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      "explicit-commit": TX && typeof TX["commit"] === "function" ? "available" : "browser-missing",
      durability: TX && "durability" in TX ? "available" : "browser-missing",
      observer: typeof g.IDBObserver === "function" ? "available" : "browser-missing",
    },
  };
}

const NOTIF_SUBS = ["basic", "actions", "badge", "image", "persistent"] as const;
type NotificationLike = Function & { maxActions?: number; prototype?: object };
function probeNotificationsSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const g = globalThis as unknown as {
    Notification?: NotificationLike;
    ServiceWorkerRegistration?: { prototype?: { showNotification?: unknown } };
  };
  const N = g.Notification;
  if (typeof N !== "function") {
    return { state: "browser-missing", subfeatures: forAllSub(NOTIF_SUBS, "browser-missing") };
  }
  const NN = N as NotificationLike;
  const safe = <T>(fn: () => T, fallback: T): T => {
    try {
      return fn();
    } catch {
      return fallback;
    }
  };
  const hasActions = safe(
    () => typeof NN.maxActions === "number" && (NN.maxActions ?? 0) > 0,
    false,
  );
  const hasBadge = safe(
    () =>
      NN.prototype
        ? Object.getOwnPropertyDescriptor(NN.prototype, "badge") !== undefined
        : false,
    false,
  );
  const hasImage = safe(
    () =>
      NN.prototype
        ? Object.getOwnPropertyDescriptor(NN.prototype, "image") !== undefined
        : false,
    false,
  );
  const swrp = g.ServiceWorkerRegistration?.prototype;
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      actions: hasActions ? "available" : "browser-missing",
      badge: hasBadge ? "available" : "browser-missing",
      image: hasImage ? "available" : "browser-missing",
      persistent:
        swrp && typeof swrp.showNotification === "function"
          ? "available"
          : "browser-missing",
    },
  };
}

const WS_SUBS = ["basic", "binary-type", "streams"] as const;
type WebSocketLike = Function & { prototype?: object };
function probeWebsocketSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const g = globalThis as unknown as {
    WebSocket?: WebSocketLike;
    WebSocketStream?: unknown;
  };
  const WS = g.WebSocket;
  if (typeof WS !== "function") {
    return { state: "browser-missing", subfeatures: forAllSub(WS_SUBS, "browser-missing") };
  }
  let hasBinaryType = false;
  try {
    hasBinaryType =
      Object.getOwnPropertyDescriptor((WS as WebSocketLike).prototype as object, "binaryType") !==
      undefined;
  } catch {
    // fall through
  }
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      "binary-type": hasBinaryType ? "available" : "browser-missing",
      streams: typeof g.WebSocketStream === "function" ? "available" : "browser-missing",
    },
  };
}

// -------------------------------------------------------------------
// Chromium-only cluster: Web Bluetooth, WebHID, WebUSB, WebSerial,
// Idle Detection. Firefox and WebKit report the whole package as
// browser-missing; Chromium's per-method presence is the primary
// discriminator.
// -------------------------------------------------------------------

const BT_SUBS = ["basic", "request-device", "get-availability", "get-devices"] as const;
function probeBluetoothSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const bt = (globalThis as unknown as {
    navigator?: {
      bluetooth?: {
        requestDevice?: unknown;
        getAvailability?: unknown;
        getDevices?: unknown;
      };
    };
  }).navigator?.bluetooth;
  if (!bt) return { state: "browser-missing", subfeatures: forAllSub(BT_SUBS, "browser-missing") };
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      "request-device": typeof bt.requestDevice === "function" ? "available" : "browser-missing",
      "get-availability":
        typeof bt.getAvailability === "function" ? "available" : "browser-missing",
      "get-devices": typeof bt.getDevices === "function" ? "available" : "browser-missing",
    },
  };
}

const HID_SUBS = ["basic", "request-device", "get-devices"] as const;
function probeHidSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const h = (globalThis as unknown as {
    navigator?: { hid?: { requestDevice?: unknown; getDevices?: unknown } };
  }).navigator?.hid;
  if (!h) return { state: "browser-missing", subfeatures: forAllSub(HID_SUBS, "browser-missing") };
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      "request-device": typeof h.requestDevice === "function" ? "available" : "browser-missing",
      "get-devices": typeof h.getDevices === "function" ? "available" : "browser-missing",
    },
  };
}

const USB_SUBS = ["basic", "request-device", "get-devices"] as const;
function probeUsbSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const u = (globalThis as unknown as {
    navigator?: { usb?: { requestDevice?: unknown; getDevices?: unknown } };
  }).navigator?.usb;
  if (!u) return { state: "browser-missing", subfeatures: forAllSub(USB_SUBS, "browser-missing") };
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      "request-device": typeof u.requestDevice === "function" ? "available" : "browser-missing",
      "get-devices": typeof u.getDevices === "function" ? "available" : "browser-missing",
    },
  };
}

const SERIAL_SUBS = ["basic", "request-port", "get-ports"] as const;
function probeSerialSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const s = (globalThis as unknown as {
    navigator?: { serial?: { requestPort?: unknown; getPorts?: unknown } };
  }).navigator?.serial;
  if (!s) return { state: "browser-missing", subfeatures: forAllSub(SERIAL_SUBS, "browser-missing") };
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      "request-port": typeof s.requestPort === "function" ? "available" : "browser-missing",
      "get-ports": typeof s.getPorts === "function" ? "available" : "browser-missing",
    },
  };
}

const IDLE_SUBS = ["basic", "permission"] as const;
function probeIdleDetectionSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const ID = (globalThis as unknown as {
    IdleDetector?: (Function & { requestPermission?: unknown }) | undefined;
  }).IdleDetector;
  if (typeof ID !== "function") {
    return { state: "browser-missing", subfeatures: forAllSub(IDLE_SUBS, "browser-missing") };
  }
  const IDD = ID as Function & { requestPermission?: unknown };
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      permission: typeof IDD.requestPermission === "function" ? "available" : "browser-missing",
    },
  };
}

const MS_SUBS = ["basic", "action-handlers", "position-state"] as const;
function probeMediaSessionSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const ms = (globalThis as unknown as {
    navigator?: {
      mediaSession?: { setActionHandler?: unknown; setPositionState?: unknown };
    };
  }).navigator?.mediaSession;
  if (!ms) return { state: "browser-missing", subfeatures: forAllSub(MS_SUBS, "browser-missing") };
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      "action-handlers":
        typeof ms.setActionHandler === "function" ? "available" : "browser-missing",
      "position-state":
        typeof ms.setPositionState === "function" ? "available" : "browser-missing",
    },
  };
}

const SS_SUBS = ["basic", "voices-available", "boundary-events"] as const;
function probeSpeechSynthesisSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const g = globalThis as unknown as {
    speechSynthesis?: { getVoices?: () => unknown[] };
    SpeechSynthesisUtterance?: Function & { prototype?: object };
  };
  const ss = g.speechSynthesis;
  if (!ss) return { state: "browser-missing", subfeatures: forAllSub(SS_SUBS, "browser-missing") };
  let voiceCount = 0;
  try {
    const list = typeof ss.getVoices === "function" ? ss.getVoices() : [];
    voiceCount = Array.isArray(list) ? list.length : 0;
  } catch {
    // fall through
  }
  let hasBoundary = false;
  try {
    const SSU = g.SpeechSynthesisUtterance;
    hasBoundary =
      typeof SSU === "function" &&
      SSU.prototype != null &&
      Object.getOwnPropertyDescriptor(SSU.prototype, "onboundary") !== undefined;
  } catch {
    // fall through
  }
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      "voices-available": voiceCount > 0 ? "available" : "browser-missing",
      "boundary-events": hasBoundary ? "available" : "browser-missing",
    },
  };
}

const WT_SUBS = [
  "basic",
  "datagrams",
  "unidirectional-streams",
  "bidirectional-streams",
] as const;
function probeWebTransportSubs(): { state: SubState; subfeatures: Record<string, SubState> } {
  const WT = (globalThis as unknown as {
    WebTransport?:
      | (Function & {
          prototype?: {
            createUnidirectionalStream?: unknown;
            createBidirectionalStream?: unknown;
          };
        })
      | undefined;
  }).WebTransport;
  if (typeof WT !== "function") {
    return { state: "browser-missing", subfeatures: forAllSub(WT_SUBS, "browser-missing") };
  }
  const proto = (WT as { prototype?: {
    createUnidirectionalStream?: unknown;
    createBidirectionalStream?: unknown;
  } }).prototype;
  let hasDatagrams = false;
  let hasUni = false;
  let hasBi = false;
  try {
    hasDatagrams =
      proto != null &&
      Object.getOwnPropertyDescriptor(proto, "datagrams") !== undefined;
    hasUni = typeof proto?.createUnidirectionalStream === "function";
    hasBi = typeof proto?.createBidirectionalStream === "function";
  } catch {
    // fall through
  }
  return {
    state: "available",
    subfeatures: {
      basic: "available",
      datagrams: hasDatagrams ? "available" : "browser-missing",
      "unidirectional-streams": hasUni ? "available" : "browser-missing",
      "bidirectional-streams": hasBi ? "available" : "browser-missing",
    },
  };
}

/**
 * Build the rich, sub-feature-aware probe table. Closes over the async
 * cache produced by `runAsyncSubfeatureProbes()` so probes that need
 * an async underlying API (Ed25519 today) can answer authoritatively
 * from a sync WIT call. Callers pass `runAsyncSubfeatureProbes()`'s
 * result through `registerBuiltinProbes(registry, cache)`.
 */
export function makeSubfeatureProbes(
  asyncCache: AsyncSubfeatureCache,
): Record<string, () => ProbeResult> {
  return {
    "browser:service-worker": probeServiceWorker,
    "browser:worker": probeWorkerSubs,
    "browser:storage": probeStorageSubs,
    "browser:webauthn": probeWebauthnSubs,
    "browser:crypto": makeProbeCryptoSubs(asyncCache),
    "browser:media": probeMediaSubs,
    "browser:performance": probePerformanceSubs,
    "browser:web-audio": probeWebAudioSubs,
    "browser:webrtc": probeWebrtcSubs,
    "browser:fetch": probeFetchSubs,
    "browser:file-system": probeFileSystemSubs,
    "browser:indexeddb": probeIndexeddbSubs,
    "browser:notifications": probeNotificationsSubs,
    "browser:websocket": probeWebsocketSubs,
    "browser:bluetooth": probeBluetoothSubs,
    "browser:hid": probeHidSubs,
    "browser:usb": probeUsbSubs,
    "browser:serial": probeSerialSubs,
    "browser:idle-detection": probeIdleDetectionSubs,
    "browser:media-session": probeMediaSessionSubs,
    "browser:speech-synthesis": probeSpeechSynthesisSubs,
    "browser:web-transport": probeWebTransportSubs,
  };
}

/**
 * Back-compat static export. Prefer `makeSubfeatureProbes(asyncCache)`
 * for the full sub-feature set (crypto's Ed25519 arm is only accurate
 * with a pre-computed cache); the static one falls back to
 * `browser-missing` for it.
 */
export const SUBFEATURE_PROBES: Record<string, () => ProbeResult> =
  makeSubfeatureProbes({ ed25519: false });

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
export function registerBuiltinProbes(
  registry: ProbeRegistry,
  asyncCache?: AsyncSubfeatureCache,
): ProbeRegistry {
  // Rich sub-feature probes bound against the async cache so
  // async-only signals (Ed25519 in SubtleCrypto today) answer
  // authoritatively. Falls back to a zero cache when the caller
  // hasn't run `runAsyncSubfeatureProbes()` — those signals then
  // read `browser-missing` rather than throwing.
  const rich = asyncCache
    ? makeSubfeatureProbes(asyncCache)
    : SUBFEATURE_PROBES;
  for (const [pkg, check] of Object.entries(BUILTIN_PROBES)) {
    if (rich[pkg]) continue;
    registry.register(pkg, toProbe(check));
  }
  for (const [pkg, fn] of Object.entries(rich)) {
    registry.register(pkg, () => fn());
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
