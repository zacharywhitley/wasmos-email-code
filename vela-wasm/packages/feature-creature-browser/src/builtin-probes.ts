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

const STORAGE_SUBS = [
  "basic",
  "estimate",
  "estimate-values",
  "usage-details",
  "persist",
  "directory",
] as const;
function makeProbeStorageSubs(asyncCache: AsyncSubfeatureCache) {
  return function probeStorageSubs(): {
    state: SubState;
    subfeatures: Record<string, SubState>;
  } {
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
        "estimate-values": asyncCache.storageEstimate ? "available" : "browser-missing",
        "usage-details":
          asyncCache.storageEstimate?.hasUsageDetails ? "available" : "browser-missing",
        persist: typeof sm.persist === "function" ? "available" : "browser-missing",
        directory: typeof sm.getDirectory === "function" ? "available" : "browser-missing",
      },
    };
  };
}

const WEBAUTHN_SUBS = [
  "basic",
  "conditional-mediation",
  "platform-auth",
  "client-capabilities",
] as const;
function makeProbeWebauthnSubs(asyncCache: AsyncSubfeatureCache) {
  return function probeWebauthnSubs(): {
    state: SubState;
    subfeatures: Record<string, SubState>;
  } {
    const PKC = (globalThis as unknown as {
      PublicKeyCredential?: { getClientCapabilities?: unknown };
    }).PublicKeyCredential;
    if (typeof PKC === "undefined") {
      return { state: "browser-missing", subfeatures: forAllSub(WEBAUTHN_SUBS, "browser-missing") };
    }
    return {
      state: "available",
      subfeatures: {
        basic: "available",
        // Async pre-awaited: engine actually reports it's usable.
        "conditional-mediation": asyncCache.webauthnConditionalMediation
          ? "available"
          : "browser-missing",
        // Async pre-awaited: a real platform authenticator is present.
        "platform-auth": asyncCache.webauthnPlatformAuthenticator
          ? "available"
          : "browser-missing",
        "client-capabilities":
          typeof PKC.getClientCapabilities === "function"
            ? "available"
            : "browser-missing",
      },
    };
  };
}

/**
 * Cache of async-detected sub-feature signals. WIT declares
 * `browser-probe.probe` as sync, so probes that need `await`ing a
 * SubtleCrypto call (Ed25519 today) can't answer directly. Callers
 * pre-run `runAsyncSubfeatureProbes()` and hand the cache to
 * `registerBuiltinProbes` — the crypto probe reads from it.
 */
export interface StorageEstimateCache {
  quota: number;
  usage: number;
  hasUsageDetails: boolean;
}

export interface WebgpuAdapterInfoCache {
  vendor: string;
  architecture: string;
  device: string;
  description: string;
  backendType: string;
  adapterType: string;
}

export interface MediaDevicesCache {
  hasAudioInput: boolean;
  hasVideoInput: boolean;
  hasAudioOutput: boolean;
}

export interface AsyncSubfeatureCache {
  ed25519: boolean;
  webauthnPlatformAuthenticator: boolean;
  webauthnConditionalMediation: boolean;
  storageEstimate: StorageEstimateCache | null;
  webgpuAdapterInfo: WebgpuAdapterInfoCache | null;
  mediaDevices: MediaDevicesCache | null;
}

/**
 * Run every browser-side sub-feature probe whose underlying API is
 * async. Result feeds the sync probes below via
 * `registerBuiltinProbes(registry, cache)`. Each probe wraps its own
 * try/catch so a single failure never sinks the batch.
 */
export async function runAsyncSubfeatureProbes(): Promise<AsyncSubfeatureCache> {
  const cache: AsyncSubfeatureCache = {
    ed25519: false,
    webauthnPlatformAuthenticator: false,
    webauthnConditionalMediation: false,
    storageEstimate: null,
    webgpuAdapterInfo: null,
    mediaDevices: null,
  };
  const g = globalThis as unknown as {
    crypto?: { subtle?: { generateKey?: (a: unknown, e: boolean, u: string[]) => Promise<unknown> } };
    PublicKeyCredential?: {
      isUserVerifyingPlatformAuthenticatorAvailable?: () => Promise<boolean>;
      isConditionalMediationAvailable?: () => Promise<boolean>;
    };
    navigator?: {
      storage?: { estimate?: () => Promise<{ quota?: number; usage?: number; usageDetails?: Record<string, unknown> }> };
      gpu?: {
        requestAdapter?: () => Promise<{
          info?: WebgpuAdapterInfoCache;
          getInfo?: () => Promise<WebgpuAdapterInfoCache>;
        } | null>;
      };
      mediaDevices?: {
        enumerateDevices?: () => Promise<Array<{ kind?: string }>>;
      };
    };
  };

  const probes: Array<() => Promise<void>> = [
    async () => {
      const s = g.crypto?.subtle;
      if (!s?.generateKey) return;
      const kp = await s.generateKey({ name: "Ed25519" }, false, ["sign", "verify"]);
      cache.ed25519 = !!kp;
    },
    async () => {
      const PKC = g.PublicKeyCredential;
      if (typeof PKC?.isUserVerifyingPlatformAuthenticatorAvailable !== "function") return;
      cache.webauthnPlatformAuthenticator =
        !!(await PKC.isUserVerifyingPlatformAuthenticatorAvailable());
    },
    async () => {
      const PKC = g.PublicKeyCredential;
      if (typeof PKC?.isConditionalMediationAvailable !== "function") return;
      cache.webauthnConditionalMediation =
        !!(await PKC.isConditionalMediationAvailable());
    },
    async () => {
      const s = g.navigator?.storage;
      if (typeof s?.estimate !== "function") return;
      const est = await s.estimate();
      const details = est?.usageDetails;
      cache.storageEstimate = {
        quota: typeof est?.quota === "number" ? est.quota : 0,
        usage: typeof est?.usage === "number" ? est.usage : 0,
        hasUsageDetails: !!details && Object.keys(details).length > 0,
      };
    },
    async () => {
      const gpu = g.navigator?.gpu;
      if (typeof gpu?.requestAdapter !== "function") return;
      const adapter = await gpu.requestAdapter().catch(() => null);
      if (!adapter) return;
      let info: WebgpuAdapterInfoCache | undefined;
      if (typeof adapter.getInfo === "function") {
        try {
          info = await adapter.getInfo();
        } catch {}
      }
      if (!info && adapter.info) info = adapter.info;
      if (!info) return;
      cache.webgpuAdapterInfo = {
        vendor: String(info.vendor ?? ""),
        architecture: String(info.architecture ?? ""),
        device: String(info.device ?? ""),
        description: String(info.description ?? ""),
        backendType: String(info.backendType ?? ""),
        adapterType: String(info.adapterType ?? ""),
      };
    },
    async () => {
      const md = g.navigator?.mediaDevices;
      if (typeof md?.enumerateDevices !== "function") return;
      const devices = await md.enumerateDevices();
      const kinds = new Set(
        Array.isArray(devices) ? devices.map((d) => d?.kind) : [],
      );
      cache.mediaDevices = {
        hasAudioInput: kinds.has("audioinput"),
        hasVideoInput: kinds.has("videoinput"),
        hasAudioOutput: kinds.has("audiooutput"),
      };
    },
  ];

  await Promise.all(probes.map((fn) => fn().catch(() => {})));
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

const MEDIA_SUBS = [
  "basic",
  "recorder",
  "get-user-media",
  "device-enumeration",
  "audio-input-devices",
  "video-input-devices",
  "audio-output-devices",
] as const;
function makeProbeMediaSubs(asyncCache: AsyncSubfeatureCache) {
  return function probeMediaSubs(): {
    state: SubState;
    subfeatures: Record<string, SubState>;
  } {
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
    const dev = asyncCache.mediaDevices;
    return {
      state: "available",
      subfeatures: {
        basic: hasStream ? "available" : "browser-missing",
        recorder: typeof g.MediaRecorder === "function" ? "available" : "browser-missing",
        "get-user-media":
          typeof md?.getUserMedia === "function" ? "available" : "browser-missing",
        "device-enumeration":
          typeof md?.enumerateDevices === "function" ? "available" : "browser-missing",
        "audio-input-devices": dev?.hasAudioInput ? "available" : "browser-missing",
        "video-input-devices": dev?.hasVideoInput ? "available" : "browser-missing",
        "audio-output-devices": dev?.hasAudioOutput ? "available" : "browser-missing",
      },
    };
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

// -------------------------------------------------------------------
// Second batch of taxonomies. Same shape as the ones above, condensed
// where the API surface is uniform. Each function returns
// { state, subfeatures } — the surrounding `registerBuiltinProbes`
// contract is unchanged.
// -------------------------------------------------------------------

type Sub = Record<string, SubState>;

function sf(names: readonly string[], picks: Sub): { state: SubState; subfeatures: Sub } {
  const out: Sub = {};
  for (const n of names) out[n] = picks[n] ?? "browser-missing";
  return { state: "available", subfeatures: out };
}
const miss = (names: readonly string[]): { state: SubState; subfeatures: Sub } =>
  ({ state: "browser-missing", subfeatures: forAllSub(names, "browser-missing") });

const ANIM_SUBS = ["basic", "timeline", "keyframe-effect", "group-effects"] as const;
function probeAnimation() {
  const g = globalThis as unknown as {
    Element?: { prototype?: { animate?: unknown } };
    DocumentTimeline?: unknown;
    KeyframeEffect?: unknown;
    GroupEffect?: unknown;
  };
  if (typeof g.Element?.prototype?.animate !== "function") return miss(ANIM_SUBS);
  return sf(ANIM_SUBS, {
    basic: "available",
    timeline: typeof g.DocumentTimeline === "function" ? "available" : "browser-missing",
    "keyframe-effect": typeof g.KeyframeEffect === "function" ? "available" : "browser-missing",
    "group-effects": typeof g.GroupEffect === "function" ? "available" : "browser-missing",
  });
}

const CACHE_SUBS = ["basic", "open", "match", "keys", "delete"] as const;
function probeCache() {
  const c = (globalThis as unknown as {
    caches?: { open?: unknown; match?: unknown; keys?: unknown; delete?: unknown };
  }).caches;
  if (!c) return miss(CACHE_SUBS);
  return sf(CACHE_SUBS, {
    basic: "available",
    open: typeof c.open === "function" ? "available" : "browser-missing",
    match: typeof c.match === "function" ? "available" : "browser-missing",
    keys: typeof c.keys === "function" ? "available" : "browser-missing",
    delete: typeof c.delete === "function" ? "available" : "browser-missing",
  });
}

const CANVAS_SUBS = ["basic", "context-2d", "offscreen", "image-data", "blob-export"] as const;
function probeCanvas() {
  const g = globalThis as unknown as {
    HTMLCanvasElement?: Function & { prototype?: { getContext?: unknown; toBlob?: unknown } };
    OffscreenCanvas?: unknown;
    ImageData?: unknown;
  };
  const HC = g.HTMLCanvasElement;
  if (typeof HC !== "function") return miss(CANVAS_SUBS);
  const proto = (HC as { prototype?: { getContext?: unknown; toBlob?: unknown } }).prototype;
  return sf(CANVAS_SUBS, {
    basic: "available",
    "context-2d": typeof proto?.getContext === "function" ? "available" : "browser-missing",
    offscreen: typeof g.OffscreenCanvas === "function" ? "available" : "browser-missing",
    "image-data": typeof g.ImageData === "function" ? "available" : "browser-missing",
    "blob-export": typeof proto?.toBlob === "function" ? "available" : "browser-missing",
  });
}

const CLIP_SUBS = ["basic", "read-text", "write-text", "read-items", "write-items"] as const;
function probeClipboard() {
  const c = (globalThis as unknown as {
    navigator?: { clipboard?: { readText?: unknown; writeText?: unknown; read?: unknown; write?: unknown } };
  }).navigator?.clipboard;
  if (!c) return miss(CLIP_SUBS);
  return sf(CLIP_SUBS, {
    basic: "available",
    "read-text": typeof c.readText === "function" ? "available" : "browser-missing",
    "write-text": typeof c.writeText === "function" ? "available" : "browser-missing",
    "read-items": typeof c.read === "function" ? "available" : "browser-missing",
    "write-items": typeof c.write === "function" ? "available" : "browser-missing",
  });
}

const CONTACTS_SUBS = ["basic", "select", "get-properties"] as const;
function probeContacts() {
  const c = (globalThis as unknown as {
    navigator?: { contacts?: { select?: unknown; getProperties?: unknown } };
  }).navigator?.contacts;
  if (!c) return miss(CONTACTS_SUBS);
  return sf(CONTACTS_SUBS, {
    basic: "available",
    select: typeof c.select === "function" ? "available" : "browser-missing",
    "get-properties": typeof c.getProperties === "function" ? "available" : "browser-missing",
  });
}

const COOKIE_SUBS = ["basic", "get", "set", "delete", "change-events"] as const;
function probeCookieStore() {
  const g = globalThis as unknown as {
    cookieStore?: { get?: unknown; set?: unknown; delete?: unknown };
    CookieStore?: Function & { prototype?: object };
  };
  const cs = g.cookieStore;
  if (!cs) return miss(COOKIE_SUBS);
  let hasChange = false;
  try {
    const CS = g.CookieStore;
    hasChange =
      typeof CS === "function" &&
      CS.prototype != null &&
      Object.getOwnPropertyDescriptor(CS.prototype, "onchange") !== undefined;
  } catch {}
  return sf(COOKIE_SUBS, {
    basic: "available",
    get: typeof cs.get === "function" ? "available" : "browser-missing",
    set: typeof cs.set === "function" ? "available" : "browser-missing",
    delete: typeof cs.delete === "function" ? "available" : "browser-missing",
    "change-events": hasChange ? "available" : "browser-missing",
  });
}

const CM_SUBS = ["basic", "password-credential", "federated-credential", "store", "prevent-silent-access"] as const;
function probeCredentialManagement() {
  const g = globalThis as unknown as {
    navigator?: { credentials?: { store?: unknown; preventSilentAccess?: unknown } };
    PasswordCredential?: unknown;
    FederatedCredential?: unknown;
  };
  const cred = g.navigator?.credentials;
  if (!cred) return miss(CM_SUBS);
  return sf(CM_SUBS, {
    basic: "available",
    "password-credential": typeof g.PasswordCredential === "function" ? "available" : "browser-missing",
    "federated-credential": typeof g.FederatedCredential === "function" ? "available" : "browser-missing",
    store: typeof cred.store === "function" ? "available" : "browser-missing",
    "prevent-silent-access": typeof cred.preventSilentAccess === "function" ? "available" : "browser-missing",
  });
}

const DOM_SUBS = ["basic", "custom-elements", "shadow-dom", "form-associated", "popover", "dialog"] as const;
function probeDom() {
  const g = globalThis as unknown as {
    document?: unknown;
    Element?: { prototype?: { attachShadow?: unknown } };
    customElements?: unknown;
    ElementInternals?: unknown;
    HTMLElement?: { prototype?: { showPopover?: unknown } };
    HTMLDialogElement?: unknown;
  };
  if (!g.document || typeof g.Element === "undefined") return miss(DOM_SUBS);
  return sf(DOM_SUBS, {
    basic: "available",
    "custom-elements": typeof g.customElements !== "undefined" ? "available" : "browser-missing",
    "shadow-dom":
      typeof g.Element?.prototype?.attachShadow === "function" ? "available" : "browser-missing",
    "form-associated":
      typeof g.ElementInternals === "function" ? "available" : "browser-missing",
    popover:
      typeof g.HTMLElement?.prototype?.showPopover === "function" ? "available" : "browser-missing",
    dialog: typeof g.HTMLDialogElement === "function" ? "available" : "browser-missing",
  });
}

const EME_SUBS = ["basic", "hdcp-policy", "persistent-license"] as const;
function probeEme() {
  const g = globalThis as unknown as {
    navigator?: { requestMediaKeySystemAccess?: unknown };
    MediaKeys?: { prototype?: { getStatusForPolicy?: unknown } };
  };
  if (typeof g.navigator?.requestMediaKeySystemAccess !== "function") return miss(EME_SUBS);
  return sf(EME_SUBS, {
    basic: "available",
    "hdcp-policy":
      typeof g.MediaKeys?.prototype?.getStatusForPolicy === "function"
        ? "available"
        : "browser-missing",
    "persistent-license": "available",
  });
}

const EVENTS_SUBS = ["basic", "custom-event", "abort-signal", "options-object"] as const;
function probeEvents() {
  const g = globalThis as unknown as {
    EventTarget?: new () => EventTarget;
    AbortController?: new () => AbortController;
    Event?: new (t: string) => Event;
    CustomEvent?: unknown;
  };
  if (typeof g.EventTarget !== "function") return miss(EVENTS_SUBS);
  let hasSignal = false, hasOptions = false;
  try {
    const et = new g.EventTarget();
    const ctrl = new (g.AbortController as new () => AbortController)();
    let called = false;
    et.addEventListener("x", () => (called = true), { signal: ctrl.signal });
    ctrl.abort();
    et.dispatchEvent(new (g.Event as new (t: string) => Event)("x"));
    hasSignal = !called;
    et.addEventListener("y", () => {}, { once: true, passive: true });
    hasOptions = true;
  } catch {}
  return sf(EVENTS_SUBS, {
    basic: "available",
    "custom-event": typeof g.CustomEvent === "function" ? "available" : "browser-missing",
    "abort-signal": hasSignal ? "available" : "browser-missing",
    "options-object": hasOptions ? "available" : "browser-missing",
  });
}

const FEDCM_SUBS = ["basic", "active-mode", "disconnect"] as const;
function probeFedcm() {
  const g = globalThis as unknown as {
    IdentityCredential?: { disconnect?: unknown };
    IdentityProvider?: unknown;
  };
  const IC = g.IdentityCredential;
  if (typeof IC === "undefined") return miss(FEDCM_SUBS);
  return sf(FEDCM_SUBS, {
    basic: "available",
    "active-mode": typeof g.IdentityProvider !== "undefined" ? "available" : "browser-missing",
    disconnect: typeof IC.disconnect === "function" ? "available" : "browser-missing",
  });
}

const FS_UI_SUBS = ["basic", "request-element", "orientation-lock"] as const;
function probeFullscreen() {
  const g = globalThis as unknown as {
    document?: { exitFullscreen?: unknown };
    Element?: { prototype?: { requestFullscreen?: unknown } };
    screen?: { orientation?: { lock?: unknown } };
  };
  if (typeof g.document?.exitFullscreen !== "function") return miss(FS_UI_SUBS);
  return sf(FS_UI_SUBS, {
    basic: "available",
    "request-element":
      typeof g.Element?.prototype?.requestFullscreen === "function" ? "available" : "browser-missing",
    "orientation-lock":
      typeof g.screen?.orientation?.lock === "function" ? "available" : "browser-missing",
  });
}

const GP_SUBS = ["basic", "vibration-actuator", "haptic-actuators"] as const;
function probeGamepad() {
  const g = globalThis as unknown as {
    navigator?: { getGamepads?: unknown };
    Gamepad?: { prototype?: object };
  };
  if (typeof g.navigator?.getGamepads !== "function") return miss(GP_SUBS);
  const proto = g.Gamepad?.prototype;
  let hasVib = false, hasHap = false;
  try {
    hasVib = proto ? Object.getOwnPropertyDescriptor(proto, "vibrationActuator") !== undefined : false;
    hasHap = proto ? Object.getOwnPropertyDescriptor(proto, "hapticActuators") !== undefined : false;
  } catch {}
  return sf(GP_SUBS, {
    basic: "available",
    "vibration-actuator": hasVib ? "available" : "browser-missing",
    "haptic-actuators": hasHap ? "available" : "browser-missing",
  });
}

const GEO_SUBS = ["basic", "get-current-position", "watch-position", "high-accuracy"] as const;
function probeGeolocation() {
  const geo = (globalThis as unknown as {
    navigator?: { geolocation?: { getCurrentPosition?: unknown; watchPosition?: unknown } };
  }).navigator?.geolocation;
  if (!geo) return miss(GEO_SUBS);
  return sf(GEO_SUBS, {
    basic: "available",
    "get-current-position": typeof geo.getCurrentPosition === "function" ? "available" : "browser-missing",
    "watch-position": typeof geo.watchPosition === "function" ? "available" : "browser-missing",
    "high-accuracy": "available",
  });
}

const HIST_SUBS = ["basic", "push-state", "replace-state", "navigation-api"] as const;
function probeHistory() {
  const g = globalThis as unknown as {
    history?: { pushState?: unknown; replaceState?: unknown };
    navigation?: unknown;
  };
  const h = g.history;
  if (!h) return miss(HIST_SUBS);
  return sf(HIST_SUBS, {
    basic: "available",
    "push-state": typeof h.pushState === "function" ? "available" : "browser-missing",
    "replace-state": typeof h.replaceState === "function" ? "available" : "browser-missing",
    "navigation-api": typeof g.navigation !== "undefined" ? "available" : "browser-missing",
  });
}

const MIDI_SUBS = ["basic", "sysex", "software-synth"] as const;
function probeMidi() {
  const nav = (globalThis as unknown as { navigator?: { requestMIDIAccess?: unknown } }).navigator;
  if (typeof nav?.requestMIDIAccess !== "function") return miss(MIDI_SUBS);
  return sf(MIDI_SUBS, { basic: "available", sysex: "available", "software-synth": "available" });
}

const NI_SUBS = ["basic", "effective-type", "downlink", "rtt", "save-data"] as const;
function probeNetworkInfo() {
  const c = (globalThis as unknown as {
    navigator?: {
      connection?: object;
    };
  }).navigator?.connection;
  if (!c) return miss(NI_SUBS);
  return sf(NI_SUBS, {
    basic: "available",
    "effective-type": "effectiveType" in c ? "available" : "browser-missing",
    downlink: "downlink" in c ? "available" : "browser-missing",
    rtt: "rtt" in c ? "available" : "browser-missing",
    "save-data": "saveData" in c ? "available" : "browser-missing",
  });
}

const PAY_SUBS = ["basic", "can-make-payment", "show", "abort", "update-events"] as const;
function probePayment() {
  const g = globalThis as unknown as {
    PaymentRequest?: Function & { prototype?: { canMakePayment?: unknown; show?: unknown; abort?: unknown } };
    PaymentRequestUpdateEvent?: unknown;
  };
  const PR = g.PaymentRequest;
  if (typeof PR !== "function") return miss(PAY_SUBS);
  const proto = (PR as { prototype?: { canMakePayment?: unknown; show?: unknown; abort?: unknown } }).prototype;
  return sf(PAY_SUBS, {
    basic: "available",
    "can-make-payment": typeof proto?.canMakePayment === "function" ? "available" : "browser-missing",
    show: typeof proto?.show === "function" ? "available" : "browser-missing",
    abort: typeof proto?.abort === "function" ? "available" : "browser-missing",
    "update-events":
      typeof g.PaymentRequestUpdateEvent === "function" ? "available" : "browser-missing",
  });
}

const PH_SUBS = ["basic", "user-hint", "instruments"] as const;
function probePaymentHandler() {
  const g = globalThis as unknown as {
    PaymentManager?: Function & { prototype?: object };
    PaymentInstruments?: unknown;
  };
  const PM = g.PaymentManager;
  if (typeof PM !== "function") return miss(PH_SUBS);
  const proto = (PM as { prototype?: object }).prototype;
  let hasHint = false;
  try {
    hasHint = proto ? Object.getOwnPropertyDescriptor(proto, "userHint") !== undefined : false;
  } catch {}
  return sf(PH_SUBS, {
    basic: "available",
    "user-hint": hasHint ? "available" : "browser-missing",
    instruments: typeof g.PaymentInstruments === "function" ? "available" : "browser-missing",
  });
}

const PRES_SUBS = ["basic", "controller", "receiver", "default-request"] as const;
function probePresentation() {
  const g = globalThis as unknown as {
    navigator?: { presentation?: object };
    PresentationRequest?: unknown;
    PresentationReceiver?: unknown;
  };
  const p = g.navigator?.presentation;
  if (!p) return miss(PRES_SUBS);
  return sf(PRES_SUBS, {
    basic: "available",
    controller: typeof g.PresentationRequest === "function" ? "available" : "browser-missing",
    receiver: typeof g.PresentationReceiver === "function" ? "available" : "browser-missing",
    "default-request": "defaultRequest" in p ? "available" : "browser-missing",
  });
}

const PUSH_SUBS = ["basic", "subscribe", "get-subscription", "permission-state", "supported-encodings"] as const;
function probePush() {
  const PM = (globalThis as unknown as {
    PushManager?: Function & {
      prototype?: { subscribe?: unknown; getSubscription?: unknown; permissionState?: unknown };
      supportedContentEncodings?: unknown;
    };
  }).PushManager;
  if (typeof PM !== "function") return miss(PUSH_SUBS);
  const PMC = PM as {
    prototype?: { subscribe?: unknown; getSubscription?: unknown; permissionState?: unknown };
    supportedContentEncodings?: unknown;
  };
  const proto = PMC.prototype;
  return sf(PUSH_SUBS, {
    basic: "available",
    subscribe: typeof proto?.subscribe === "function" ? "available" : "browser-missing",
    "get-subscription": typeof proto?.getSubscription === "function" ? "available" : "browser-missing",
    "permission-state": typeof proto?.permissionState === "function" ? "available" : "browser-missing",
    "supported-encodings": Array.isArray(PMC.supportedContentEncodings) ? "available" : "browser-missing",
  });
}

const SCREEN_SUBS = ["basic", "orientation", "capture", "multi-screen"] as const;
function probeScreen() {
  const g = globalThis as unknown as {
    screen?: { orientation?: unknown };
    navigator?: { mediaDevices?: { getDisplayMedia?: unknown } };
    getScreenDetails?: unknown;
  };
  const s = g.screen;
  if (!s) return miss(SCREEN_SUBS);
  return sf(SCREEN_SUBS, {
    basic: "available",
    orientation: s.orientation ? "available" : "browser-missing",
    capture:
      typeof g.navigator?.mediaDevices?.getDisplayMedia === "function" ? "available" : "browser-missing",
    "multi-screen": typeof g.getScreenDetails === "function" ? "available" : "browser-missing",
  });
}

const SENSOR_SUBS = [
  "basic",
  "accelerometer",
  "gyroscope",
  "linear-acceleration",
  "orientation",
  "absolute-orientation",
  "magnetometer",
  "ambient-light",
  "gravity",
] as const;
function probeSensor() {
  const g = globalThis as unknown as Record<string, unknown>;
  const hasBasic = typeof g["Sensor"] === "function";
  const hasAccel = typeof g["Accelerometer"] === "function";
  if (!hasBasic && !hasAccel) return miss(SENSOR_SUBS);
  return sf(SENSOR_SUBS, {
    basic: hasBasic ? "available" : "browser-missing",
    accelerometer: hasAccel ? "available" : "browser-missing",
    gyroscope: typeof g["Gyroscope"] === "function" ? "available" : "browser-missing",
    "linear-acceleration":
      typeof g["LinearAccelerationSensor"] === "function" ? "available" : "browser-missing",
    orientation:
      typeof g["RelativeOrientationSensor"] === "function" ? "available" : "browser-missing",
    "absolute-orientation":
      typeof g["AbsoluteOrientationSensor"] === "function" ? "available" : "browser-missing",
    magnetometer: typeof g["Magnetometer"] === "function" ? "available" : "browser-missing",
    "ambient-light": typeof g["AmbientLightSensor"] === "function" ? "available" : "browser-missing",
    gravity: typeof g["GravitySensor"] === "function" ? "available" : "browser-missing",
  });
}

const SR_SUBS = ["basic", "continuous", "interim-results", "grammars"] as const;
function probeSpeechRecognition() {
  const g = globalThis as unknown as Record<string, unknown>;
  const SR = (g["SpeechRecognition"] ?? g["webkitSpeechRecognition"]) as
    | (Function & { prototype?: object })
    | undefined;
  if (typeof SR !== "function") return miss(SR_SUBS);
  const proto = (SR as { prototype?: object }).prototype;
  let hasCont = false, hasInterim = false;
  try {
    hasCont = proto ? Object.getOwnPropertyDescriptor(proto, "continuous") !== undefined : false;
    hasInterim = proto ? Object.getOwnPropertyDescriptor(proto, "interimResults") !== undefined : false;
  } catch {}
  return sf(SR_SUBS, {
    basic: "available",
    continuous: hasCont ? "available" : "browser-missing",
    "interim-results": hasInterim ? "available" : "browser-missing",
    grammars:
      typeof g["SpeechGrammarList"] === "function" || typeof g["webkitSpeechGrammarList"] === "function"
        ? "available"
        : "browser-missing",
  });
}

const WL_SUBS = ["basic", "screen-lock", "system-lock"] as const;
function probeWakeLock() {
  const wl = (globalThis as unknown as {
    navigator?: { wakeLock?: { request?: unknown } };
  }).navigator?.wakeLock;
  if (!wl) return miss(WL_SUBS);
  return sf(WL_SUBS, {
    basic: "available",
    "screen-lock": typeof wl.request === "function" ? "available" : "browser-missing",
    "system-lock": "browser-missing",
  });
}

const WEBLOCK_SUBS = ["basic", "request", "query", "if-available", "steal"] as const;
function probeWebLocks() {
  const l = (globalThis as unknown as {
    navigator?: { locks?: { request?: unknown; query?: unknown } };
  }).navigator?.locks;
  if (!l) return miss(WEBLOCK_SUBS);
  const hasReq = typeof l.request === "function";
  return sf(WEBLOCK_SUBS, {
    basic: "available",
    request: hasReq ? "available" : "browser-missing",
    query: typeof l.query === "function" ? "available" : "browser-missing",
    "if-available": hasReq ? "available" : "browser-missing",
    steal: hasReq ? "available" : "browser-missing",
  });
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
    "browser:storage": makeProbeStorageSubs(asyncCache),
    "browser:webauthn": makeProbeWebauthnSubs(asyncCache),
    "browser:crypto": makeProbeCryptoSubs(asyncCache),
    "browser:media": makeProbeMediaSubs(asyncCache),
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
    "browser:animation": probeAnimation,
    "browser:cache": probeCache,
    "browser:canvas@0.1.0": probeCanvas,
    "browser:clipboard": probeClipboard,
    "browser:contacts": probeContacts,
    "browser:cookie-store": probeCookieStore,
    "browser:credential-management": probeCredentialManagement,
    "browser:dom": probeDom,
    "browser:eme": probeEme,
    "browser:events": probeEvents,
    "browser:fedcm": probeFedcm,
    "browser:fullscreen": probeFullscreen,
    "browser:gamepad": probeGamepad,
    "browser:geolocation": probeGeolocation,
    "browser:history": probeHistory,
    "browser:midi": probeMidi,
    "browser:network-info": probeNetworkInfo,
    "browser:payment": probePayment,
    "browser:payment-handler": probePaymentHandler,
    "browser:presentation": probePresentation,
    "browser:push": probePush,
    "browser:screen": probeScreen,
    "browser:sensor": probeSensor,
    "browser:speech-recognition": probeSpeechRecognition,
    "browser:wake-lock": probeWakeLock,
    "browser:web-locks": probeWebLocks,
  };
}

/**
 * Back-compat static export. Prefer `makeSubfeatureProbes(asyncCache)`
 * for the full sub-feature set (crypto's Ed25519 arm is only accurate
 * with a pre-computed cache); the static one falls back to
 * `browser-missing` for it.
 */
export const SUBFEATURE_PROBES: Record<string, () => ProbeResult> =
  makeSubfeatureProbes({
    ed25519: false,
    webauthnPlatformAuthenticator: false,
    webauthnConditionalMediation: false,
    storageEstimate: null,
    webgpuAdapterInfo: null,
    mediaDevices: null,
  });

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
