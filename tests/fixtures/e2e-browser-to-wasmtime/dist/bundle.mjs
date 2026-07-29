
// Injected by tests/fixtures/e2e-browser-to-wasmtime/src/build.mjs.
// Polyfills process.hrtime.bigint — the shared embedder-callbacks module
// references it statically (via a helper never called on the counter
// workload flow), and bundling for the browser drops `process` unless
// we hand-shim it. performance.now() has ms resolution; we scale to
// nanos so any accidental caller gets a monotonic-ish value.
if (typeof globalThis.process === 'undefined') {
  globalThis.process = { env: {}, hrtime: { bigint: () => BigInt(Math.round(performance.now() * 1e6)) } };
} else if (!globalThis.process.hrtime) {
  globalThis.process.hrtime = { bigint: () => BigInt(Math.round(performance.now() * 1e6)) };
}

var __defProp = Object.defineProperty;
var __getOwnPropNames = Object.getOwnPropertyNames;
var __esm = (fn, res) => function __init() {
  return fn && (res = (0, fn[__getOwnPropNames(fn)[0]])(fn = 0)), res;
};
var __export = (target, all) => {
  for (var name in all)
    __defProp(target, name, { get: all[name], enumerable: true });
};

// src/shims/fs.mjs
function unavailable(name) {
  return () => {
    throw new Error(
      `browser-shim/fs: ${name}() is unavailable in the browser bundle. Load bytes via fetch() instead. This shim aliases node:fs/promises so unused static/dynamic imports in wasi-polyfill and the shared runtime-guest loader don't break bundling.`
    );
  };
}
var readFile, writeFile, stat, readdir, mkdir, open;
var init_fs = __esm({
  "src/shims/fs.mjs"() {
    readFile = unavailable("readFile");
    writeFile = unavailable("writeFile");
    stat = unavailable("stat");
    readdir = unavailable("readdir");
    mkdir = unavailable("mkdir");
    open = unavailable("open");
  }
});

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-4QVLOAOI.js
function interfaceKey(iface) {
  return `${iface.package}/${iface.name}`;
}
function formatInterfaceString(iface) {
  const baseName = iface.package.split(":")[1];
  if (iface.name === baseName) {
    return `${iface.package}@${iface.version}`;
  }
  return `${iface.package}/${iface.name}@${iface.version}`;
}
function interfaceMatches(a, b, checkVersion = false) {
  const packageMatch = a.package === b.package;
  const nameMatch = a.name === b.name;
  if (!checkVersion) {
    return packageMatch && nameMatch;
  }
  return packageMatch && nameMatch && a.version === b.version;
}
var init_chunk_4QVLOAOI = __esm({
  "../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-4QVLOAOI.js"() {
  }
});

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-VNOFCOGG.js
var WasiError, PluginNotFoundError, ImplementationNotFoundError;
var init_chunk_VNOFCOGG = __esm({
  "../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-VNOFCOGG.js"() {
    WasiError = class _WasiError extends Error {
      code;
      constructor(code, message) {
        super(message ?? _WasiError.messageForCode(code));
        this.name = "WasiError";
        this.code = code;
      }
      static messageForCode(code) {
        switch (code) {
          case 0:
            return "Operation succeeded";
          case 1:
            return "Access denied";
          case 2:
            return "Resource would block";
          case 3:
            return "Connection aborted";
          case 4:
            return "Connection refused";
          case 5:
            return "Connection reset";
          case 6:
            return "Resource already exists";
          case 7:
            return "Invalid argument";
          case 8:
            return "Invalid seek";
          case 9:
            return "Is a directory";
          case 10:
            return "Message size";
          case 11:
            return "Name too long";
          case 12:
            return "No such file or directory";
          case 13:
            return "Not a directory";
          case 14:
            return "Directory not empty";
          case 15:
            return "Not recoverable";
          case 16:
            return "Unsupported operation";
          case 17:
            return "Out of memory";
          case 18:
            return "Permission denied";
          case 19:
            return "Broken pipe";
          case 20:
            return "Read-only file system";
          case 21:
            return "Resource busy";
          case 22:
            return "Operation timed out";
          case 23:
            return "Too many links";
          case 24:
            return "Cross-device link";
          default:
            return `Unknown error (${code})`;
        }
      }
    };
    PluginNotFoundError = class extends Error {
      interface;
      constructor(interfaceName) {
        super(`Plugin not found for interface: ${interfaceName}`);
        this.name = "PluginNotFoundError";
        this.interface = interfaceName;
      }
    };
    ImplementationNotFoundError = class extends Error {
      interface;
      implementation;
      constructor(interfaceName, implementationName) {
        super(
          `Implementation "${implementationName}" not found for interface: ${interfaceName}`
        );
        this.name = "ImplementationNotFoundError";
        this.interface = interfaceName;
        this.implementation = implementationName;
      }
    };
  }
});

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-5O3ZERYC.js
var PluginRegistry, globalRegistry;
var init_chunk_5O3ZERYC = __esm({
  "../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-5O3ZERYC.js"() {
    init_chunk_4QVLOAOI();
    init_chunk_VNOFCOGG();
    PluginRegistry = class {
      plugins = /* @__PURE__ */ new Map();
      lazyLoaders = /* @__PURE__ */ new Map();
      /** Cache for version-agnostic lookups (key without version -> plugin) */
      lookupCache = /* @__PURE__ */ new Map();
      /**
       * Register a plugin for a WASI interface
       */
      register(plugin) {
        const key = this.makeKey(plugin.witInterface);
        this.plugins.set(key, plugin);
        this.lazyLoaders.delete(key);
        this.lookupCache.clear();
      }
      /**
       * Register a lazy loader for a plugin
       *
       * The loader will be called when the plugin is first requested.
       * This enables tree-shaking of unused plugins.
       */
      registerLazy(iface, loader) {
        const key = this.makeKey(iface);
        if (!this.plugins.has(key)) {
          this.lazyLoaders.set(key, loader);
        }
      }
      /**
       * Get a plugin for a WASI interface
       *
       * Returns undefined if no plugin is registered for the interface.
       * Will load lazy plugins if a loader is registered.
       *
       * Uses a lookup cache to avoid O(n) iteration for repeated lookups.
       */
      async get(iface) {
        const key = this.makeKey(iface);
        const plugin = this.plugins.get(key);
        if (plugin) {
          return plugin;
        }
        const loader = this.lazyLoaders.get(key);
        if (loader) {
          const loadedPlugin = await loader();
          this.plugins.set(key, loadedPlugin);
          this.lazyLoaders.delete(key);
          this.lookupCache.clear();
          return loadedPlugin;
        }
        return this.resolveVersionAgnostic(iface);
      }
      /**
       * Get a plugin synchronously (only works for already-loaded plugins)
       *
       * Uses a lookup cache to avoid O(n) iteration for repeated lookups.
       */
      getSync(iface) {
        const plugin = this.plugins.get(this.makeKey(iface));
        if (plugin) {
          return plugin;
        }
        return this.resolveVersionAgnostic(iface);
      }
      /**
       * Resolve a plugin ignoring the version suffix, using (and populating) the
       * lookup cache to avoid repeated O(n) scans. Shared by get and getSync.
       */
      resolveVersionAgnostic(iface) {
        const cacheKey = interfaceKey(iface);
        const cached = this.lookupCache.get(cacheKey);
        if (cached) {
          return cached;
        }
        for (const [, registeredPlugin] of this.plugins) {
          if (interfaceMatches(iface, registeredPlugin.witInterface, false)) {
            this.lookupCache.set(cacheKey, registeredPlugin);
            return registeredPlugin;
          }
        }
        return void 0;
      }
      /**
       * Get a plugin or throw if not found
       */
      async getOrThrow(iface) {
        const plugin = await this.get(iface);
        if (!plugin) {
          throw new PluginNotFoundError(formatInterfaceString(iface));
        }
        return plugin;
      }
      /**
       * Check if a plugin is registered for an interface
       */
      has(iface) {
        const key = this.makeKey(iface);
        return this.plugins.has(key) || this.lazyLoaders.has(key);
      }
      /**
       * List all registered plugins
       */
      list() {
        return Array.from(this.plugins.values());
      }
      /**
       * List all registered interface keys (including lazy loaders)
       */
      listInterfaces() {
        const interfaces = [];
        for (const plugin of this.plugins.values()) {
          interfaces.push(plugin.witInterface);
        }
        return interfaces;
      }
      /**
       * Remove a plugin
       */
      unregister(iface) {
        const key = this.makeKey(iface);
        const hadPlugin = this.plugins.delete(key);
        const hadLoader = this.lazyLoaders.delete(key);
        if (hadPlugin || hadLoader) {
          this.lookupCache.clear();
        }
        return hadPlugin || hadLoader;
      }
      /**
       * Clear all registered plugins
       */
      clear() {
        this.plugins.clear();
        this.lazyLoaders.clear();
        this.lookupCache.clear();
      }
      /**
       * Get the number of registered plugins
       */
      get size() {
        return this.plugins.size + this.lazyLoaders.size;
      }
      makeKey(iface) {
        return interfaceKey(iface);
      }
    };
    globalRegistry = new PluginRegistry();
  }
});

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-NBJ2R7AA.js
function contextFromConfig(config) {
  return config.context ?? globalResourceContext;
}
var ResourceContext, globalResourceContext;
var init_chunk_NBJ2R7AA = __esm({
  "../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-NBJ2R7AA.js"() {
    ResourceContext = class {
      resources = /* @__PURE__ */ new Map();
      /**
       * Get the resource for `key`, creating it with `factory` on first access.
       */
      get(key, factory) {
        let value = this.resources.get(key);
        if (value === void 0) {
          value = factory();
          this.resources.set(key, value);
        }
        return value;
      }
      /** Whether a resource has been created for `key`. */
      has(key) {
        return this.resources.has(key);
      }
      /** Remove the resource for `key`, if any. */
      delete(key) {
        this.resources.delete(key);
      }
      /** Remove all resources (e.g. on polyfill teardown). */
      clear() {
        this.resources.clear();
      }
    };
    globalResourceContext = new ResourceContext();
  }
});

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-TV36OMBX.js
var VirtualClock, SeededRandom;
var init_chunk_TV36OMBX = __esm({
  "../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-TV36OMBX.js"() {
    VirtualClock = class {
      monotonic = 0n;
      wall;
      constructor(initialWallTime) {
        const now = initialWallTime ?? /* @__PURE__ */ new Date(0);
        this.wall = {
          seconds: BigInt(Math.floor(now.getTime() / 1e3)),
          nanoseconds: now.getTime() % 1e3 * 1e6
        };
      }
      monotonicNow() {
        return this.monotonic;
      }
      wallNow() {
        return { ...this.wall };
      }
      advance(nanoseconds) {
        this.monotonic += nanoseconds;
        const totalNanos = BigInt(this.wall.nanoseconds) + nanoseconds;
        const additionalSeconds = totalNanos / 1000000000n;
        const remainingNanos = totalNanos % 1000000000n;
        this.wall.seconds += additionalSeconds;
        this.wall.nanoseconds = Number(remainingNanos);
      }
      setWallTime(date) {
        this.wall = {
          seconds: BigInt(Math.floor(date.getTime() / 1e3)),
          nanoseconds: date.getTime() % 1e3 * 1e6
        };
      }
    };
    SeededRandom = class {
      state0;
      state1;
      constructor(seed = 1n) {
        this.state0 = this.splitmix64(seed);
        this.state1 = this.splitmix64(this.state0);
      }
      splitmix64(x) {
        x = x + 0x9e3779b97f4a7c15n & 0xffffffffffffffffn;
        x = (x ^ x >> 30n) * 0xbf58476d1ce4e5b9n & 0xffffffffffffffffn;
        x = (x ^ x >> 27n) * 0x94d049bb133111ebn & 0xffffffffffffffffn;
        return (x ^ x >> 31n) & 0xffffffffffffffffn;
      }
      next() {
        let s1 = this.state0;
        const s0 = this.state1;
        const result = s0 + s1 & 0xffffffffffffffffn;
        this.state0 = s0;
        s1 ^= s1 << 23n;
        s1 &= 0xffffffffffffffffn;
        this.state1 = s1 ^ s0 ^ s1 >> 17n ^ s0 >> 26n;
        return result;
      }
      getRandomBytes(length) {
        const bytes = new Uint8Array(length);
        for (let i = 0; i < length; i += 8) {
          const value = this.next();
          for (let j = 0; j < 8 && i + j < length; j++) {
            bytes[i + j] = Number(value >> BigInt(j * 8) & 0xffn);
          }
        }
        return bytes;
      }
      getRandomU64() {
        return this.next();
      }
    };
  }
});

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-PZ5AY32C.js
var init_chunk_PZ5AY32C = __esm({
  "../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-PZ5AY32C.js"() {
  }
});

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-YLJOWBXP.js
function createPlugin(witInterface, implementations, defaultImplementation) {
  const implMap = new Map(Object.entries(implementations));
  return {
    witInterface,
    implementations: implMap,
    defaultImplementation,
    create(config) {
      const implName = config.implementation ?? defaultImplementation;
      const impl = implMap.get(implName);
      if (!impl) {
        throw new ImplementationNotFoundError(
          formatInterfaceString(witInterface),
          implName
        );
      }
      return impl.create(config);
    }
  };
}
var init_chunk_YLJOWBXP = __esm({
  "../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-YLJOWBXP.js"() {
    init_chunk_4QVLOAOI();
    init_chunk_VNOFCOGG();
  }
});

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-C3I6FKNJ.js
var CryptoRandomInstance, cryptoRandomImplementation, InsecureRandomInstance, insecureRandomImplementation, InsecureSeedInstance, insecureSeedImplementation, SeededRandomInstance, seededRandomImplementation, SeededInsecureRandomInstance, seededInsecureRandomImplementation, SeededInsecureSeedInstance, seededInsecureSeedImplementation, RANDOM_INTERFACE, INSECURE_INTERFACE, INSECURE_SEED_INTERFACE, randomPlugin, insecureRandomPlugin, insecureSeedPlugin;
var init_chunk_C3I6FKNJ = __esm({
  "../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-C3I6FKNJ.js"() {
    init_chunk_YLJOWBXP();
    init_chunk_TV36OMBX();
    CryptoRandomInstance = class {
      getImports() {
        return {
          "get-random-bytes": this.getRandomBytes.bind(this),
          "get-random-u64": this.getRandomU64.bind(this)
        };
      }
      destroy() {
      }
      /**
       * Get cryptographically secure random bytes
       */
      getRandomBytes(len) {
        const length = Number(len);
        if (length < 0) {
          throw new Error(`Invalid length: ${length}`);
        }
        const bytes = new Uint8Array(length);
        const MAX_CHUNK = 65536;
        for (let offset = 0; offset < length; offset += MAX_CHUNK) {
          const end = Math.min(offset + MAX_CHUNK, length);
          crypto.getRandomValues(bytes.subarray(offset, end));
        }
        return bytes;
      }
      /**
       * Get a cryptographically secure random u64
       */
      getRandomU64() {
        const bytes = new Uint8Array(8);
        crypto.getRandomValues(bytes);
        let result = 0n;
        for (let i = 0; i < 8; i++) {
          result |= BigInt(bytes[i]) << BigInt(i * 8);
        }
        return result;
      }
    };
    cryptoRandomImplementation = {
      name: "crypto",
      description: "Secure random using Web Crypto API (crypto.getRandomValues)",
      create(_config) {
        return new CryptoRandomInstance();
      }
    };
    InsecureRandomInstance = class {
      getImports() {
        return {
          "get-insecure-random-bytes": this.getInsecureRandomBytes.bind(this),
          "get-insecure-random-u64": this.getInsecureRandomU64.bind(this)
        };
      }
      destroy() {
      }
      /**
       * Get non-cryptographic random bytes
       */
      getInsecureRandomBytes(len) {
        const length = Number(len);
        if (length < 0) {
          throw new Error(`Invalid length: ${length}`);
        }
        const bytes = new Uint8Array(length);
        for (let i = 0; i < length; i++) {
          bytes[i] = Math.floor(Math.random() * 256);
        }
        return bytes;
      }
      /**
       * Get a non-cryptographic random u64
       */
      getInsecureRandomU64() {
        const high = Math.floor(Math.random() * 4294967296);
        const low = Math.floor(Math.random() * 4294967296);
        return BigInt(high) << 32n | BigInt(low);
      }
    };
    insecureRandomImplementation = {
      name: "math",
      description: "Non-cryptographic random using Math.random()",
      create(_config) {
        return new InsecureRandomInstance();
      }
    };
    InsecureSeedInstance = class {
      seed;
      constructor() {
        const high1 = Math.floor(Math.random() * 4294967296);
        const low1 = Math.floor(Math.random() * 4294967296);
        const high2 = Math.floor(Math.random() * 4294967296);
        const low2 = Math.floor(Math.random() * 4294967296);
        this.seed = [
          BigInt(high1) << 32n | BigInt(low1),
          BigInt(high2) << 32n | BigInt(low2)
        ];
      }
      getImports() {
        return {
          "insecure-seed": this.insecureSeed.bind(this)
        };
      }
      destroy() {
      }
      /**
       * Get an insecure seed for the random number generator
       *
       * Returns a tuple of two u64 values that can be used to seed an RNG.
       */
      insecureSeed() {
        return this.seed;
      }
    };
    insecureSeedImplementation = {
      name: "default",
      description: "Insecure seed generator",
      create(_config) {
        return new InsecureSeedInstance();
      }
    };
    SeededRandomInstance = class {
      rng;
      constructor(seed) {
        this.rng = new SeededRandom(seed);
      }
      getImports() {
        return {
          "get-random-bytes": this.getRandomBytes.bind(this),
          "get-random-u64": this.getRandomU64.bind(this)
        };
      }
      destroy() {
      }
      /**
       * Get deterministic random bytes
       */
      getRandomBytes(len) {
        const length = Number(len);
        if (length < 0) {
          throw new Error(`Invalid length: ${length}`);
        }
        return this.rng.getRandomBytes(length);
      }
      /**
       * Get a deterministic random u64
       */
      getRandomU64() {
        return this.rng.getRandomU64();
      }
    };
    seededRandomImplementation = {
      name: "seeded",
      description: "Deterministic random using seeded xorshift128+",
      create(config) {
        const seededConfig = config;
        const seed = seededConfig.seed !== void 0 ? BigInt(seededConfig.seed) : 0n;
        return new SeededRandomInstance(seed);
      }
    };
    SeededInsecureRandomInstance = class {
      rng;
      constructor(seed) {
        this.rng = new SeededRandom(seed);
      }
      getImports() {
        return {
          "get-insecure-random-bytes": this.getInsecureRandomBytes.bind(this),
          "get-insecure-random-u64": this.getInsecureRandomU64.bind(this)
        };
      }
      destroy() {
      }
      getInsecureRandomBytes(len) {
        const length = Number(len);
        if (length < 0) {
          throw new Error(`Invalid length: ${length}`);
        }
        return this.rng.getRandomBytes(length);
      }
      getInsecureRandomU64() {
        return this.rng.getRandomU64();
      }
    };
    seededInsecureRandomImplementation = {
      name: "seeded",
      description: "Deterministic insecure random using seeded xorshift128+",
      create(config) {
        const seededConfig = config;
        const seed = seededConfig.seed !== void 0 ? BigInt(seededConfig.seed) : 0n;
        return new SeededInsecureRandomInstance(seed);
      }
    };
    SeededInsecureSeedInstance = class {
      seed;
      constructor(seed) {
        const rng = new SeededRandom(seed);
        this.seed = [rng.getRandomU64(), rng.getRandomU64()];
      }
      getImports() {
        return {
          "insecure-seed": this.insecureSeed.bind(this)
        };
      }
      destroy() {
      }
      insecureSeed() {
        return this.seed;
      }
    };
    seededInsecureSeedImplementation = {
      name: "seeded",
      description: "Deterministic insecure seed from initial seed",
      create(config) {
        const seededConfig = config;
        const seed = seededConfig.seed !== void 0 ? BigInt(seededConfig.seed) : 0n;
        return new SeededInsecureSeedInstance(seed);
      }
    };
    RANDOM_INTERFACE = {
      package: "wasi:random",
      name: "random",
      version: "0.2.0"
    };
    INSECURE_INTERFACE = {
      package: "wasi:random",
      name: "insecure",
      version: "0.2.0"
    };
    INSECURE_SEED_INTERFACE = {
      package: "wasi:random",
      name: "insecure-seed",
      version: "0.2.0"
    };
    randomPlugin = createPlugin(
      RANDOM_INTERFACE,
      {
        crypto: cryptoRandomImplementation,
        seeded: seededRandomImplementation
      },
      "crypto"
    );
    insecureRandomPlugin = createPlugin(
      INSECURE_INTERFACE,
      {
        math: insecureRandomImplementation,
        seeded: seededInsecureRandomImplementation
      },
      "math"
    );
    insecureSeedPlugin = createPlugin(
      INSECURE_SEED_INTERFACE,
      {
        default: insecureSeedImplementation,
        seeded: seededInsecureSeedImplementation
      },
      "default"
    );
  }
});

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/wasip2/plugins/random/index.js
var init_random = __esm({
  "../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/wasip2/plugins/random/index.js"() {
    init_chunk_C3I6FKNJ();
    init_chunk_YLJOWBXP();
    init_chunk_TV36OMBX();
    init_chunk_4QVLOAOI();
    init_chunk_VNOFCOGG();
    init_chunk_PZ5AY32C();
  }
});

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-SG75JQQB.js
function createTimerPollable(registry, delayMs) {
  const promise = new Promise((resolve) => {
    setTimeout(resolve, Math.max(0, delayMs));
  });
  return registry.create(promise);
}
function createReadyPollable(registry) {
  return registry.create(Promise.resolve());
}
var Pollable, PollableRegistry, globalPollableRegistry, POLLABLE_REGISTRY_KEY;
var init_chunk_SG75JQQB = __esm({
  "../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-SG75JQQB.js"() {
    init_chunk_NBJ2R7AA();
    Pollable = class {
      promise;
      resolved = false;
      constructor(promise) {
        this.promise = promise;
        this.promise.then(() => {
          this.resolved = true;
        });
      }
      /**
       * Check if this pollable is ready (non-blocking)
       */
      ready() {
        return this.resolved;
      }
      /**
       * Block until this pollable is ready
       */
      async block() {
        await this.promise;
      }
      /**
       * Get the underlying promise
       */
      getPromise() {
        return this.promise;
      }
    };
    PollableRegistry = class {
      nextHandle = 1;
      pollables = /* @__PURE__ */ new Map();
      /**
       * Create a new pollable and return its handle
       */
      create(promise) {
        const handle = this.nextHandle++;
        const pollable = new Pollable(promise);
        this.pollables.set(handle, pollable);
        return handle;
      }
      /**
       * Get a pollable by its handle
       */
      get(handle) {
        return this.pollables.get(handle);
      }
      /**
       * Drop (destroy) a pollable
       */
      drop(handle) {
        return this.pollables.delete(handle);
      }
      /**
       * Check if a pollable is ready
       */
      ready(handle) {
        const pollable = this.pollables.get(handle);
        return pollable?.ready() ?? false;
      }
      /**
       * Block until a pollable is ready
       */
      async block(handle) {
        const pollable = this.pollables.get(handle);
        if (pollable) {
          await pollable.block();
        }
      }
      /**
       * Poll multiple pollables, returning the indices that are ready
       *
       * If none are ready and block is true, waits for at least one.
       */
      async poll(handles, block = true) {
        const ready = [];
        for (let i = 0; i < handles.length; i++) {
          const handle = handles[i];
          if (this.ready(handle)) {
            ready.push(i);
          }
        }
        if (ready.length > 0) {
          return ready;
        }
        if (!block) {
          return [];
        }
        const promises = handles.map((handle, index) => {
          const pollable = this.pollables.get(handle);
          if (!pollable) {
            return Promise.resolve(index);
          }
          return pollable.block().then(() => index);
        });
        const firstReady = await Promise.race(promises);
        const nowReady = [];
        for (let i = 0; i < handles.length; i++) {
          const handle = handles[i];
          if (this.ready(handle)) {
            nowReady.push(i);
          }
        }
        return nowReady.length > 0 ? nowReady : [firstReady];
      }
      /**
       * Clear all pollables
       */
      clear() {
        this.pollables.clear();
      }
      /**
       * Get the number of active pollables
       */
      get size() {
        return this.pollables.size;
      }
    };
    globalPollableRegistry = new PollableRegistry();
    POLLABLE_REGISTRY_KEY = /* @__PURE__ */ Symbol("wasi:io/pollable-registry");
    globalResourceContext.get(POLLABLE_REGISTRY_KEY, () => globalPollableRegistry);
  }
});

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-FGPQZG5N.js
var PerformanceClockInstance, performanceClockImplementation, DateClockInstance, dateClockImplementation, VirtualMonotonicClockInstance, VirtualWallClockInstance, virtualMonotonicClockImplementation, virtualWallClockImplementation, MONOTONIC_CLOCK_INTERFACE, WALL_CLOCK_INTERFACE, monotonicClockPlugin, wallClockPlugin;
var init_chunk_FGPQZG5N = __esm({
  "../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-FGPQZG5N.js"() {
    init_chunk_SG75JQQB();
    init_chunk_YLJOWBXP();
    init_chunk_TV36OMBX();
    PerformanceClockInstance = class {
      pollableRegistry;
      constructor(pollableRegistry) {
        this.pollableRegistry = pollableRegistry;
      }
      getImports() {
        return {
          now: this.now.bind(this),
          resolution: this.resolution.bind(this),
          "subscribe-instant": this.subscribeInstant.bind(this),
          "subscribe-duration": this.subscribeDuration.bind(this)
        };
      }
      destroy() {
      }
      /**
       * Get the current monotonic clock time in nanoseconds
       */
      now() {
        const ms = performance.now();
        return BigInt(Math.floor(ms * 1e6));
      }
      /**
       * Get the resolution of the monotonic clock in nanoseconds
       *
       * Performance.now() typically has microsecond precision,
       * but this varies by browser and security settings.
       */
      resolution() {
        return 1000n;
      }
      /**
       * Subscribe to a specific instant
       *
       * Returns a pollable that resolves when the instant is reached.
       */
      subscribeInstant(when) {
        const now = this.now();
        const delayNs = when - now;
        const delayMs = Math.max(0, Number(delayNs) / 1e6);
        return createTimerPollable(this.pollableRegistry, delayMs);
      }
      /**
       * Subscribe to a duration from now
       */
      subscribeDuration(duration) {
        const delayMs = Math.max(0, Number(duration) / 1e6);
        return createTimerPollable(this.pollableRegistry, delayMs);
      }
    };
    performanceClockImplementation = {
      name: "performance",
      description: "Monotonic clock using performance.now()",
      create(_config) {
        return new PerformanceClockInstance(globalPollableRegistry);
      }
    };
    DateClockInstance = class {
      getImports() {
        return {
          now: this.now.bind(this),
          resolution: this.resolution.bind(this)
        };
      }
      destroy() {
      }
      /**
       * Get the current wall clock time
       *
       * Returns seconds since Unix epoch and nanoseconds within the second.
       */
      now() {
        const ms = Date.now();
        const seconds = BigInt(Math.floor(ms / 1e3));
        const nanoseconds = ms % 1e3 * 1e6;
        return {
          seconds,
          nanoseconds
        };
      }
      /**
       * Get the resolution of the wall clock
       *
       * Date.now() has millisecond precision.
       */
      resolution() {
        return {
          seconds: 0n,
          nanoseconds: 1e6
          // 1 millisecond in nanoseconds
        };
      }
    };
    dateClockImplementation = {
      name: "date",
      description: "Wall clock using Date.now()",
      create(_config) {
        return new DateClockInstance();
      }
    };
    VirtualMonotonicClockInstance = class {
      clock;
      pollableRegistry;
      constructor(clock, pollableRegistry) {
        this.clock = clock;
        this.pollableRegistry = pollableRegistry;
      }
      getImports() {
        return {
          now: this.now.bind(this),
          resolution: this.resolution.bind(this),
          "subscribe-instant": this.subscribeInstant.bind(this),
          "subscribe-duration": this.subscribeDuration.bind(this)
        };
      }
      destroy() {
      }
      /**
       * Get the current monotonic clock time in nanoseconds
       */
      now() {
        return this.clock.monotonicNow();
      }
      /**
       * Get the resolution (report 1 nanosecond since we're virtual)
       */
      resolution() {
        return 1n;
      }
      /**
       * Subscribe to a specific instant
       *
       * In virtual mode, this creates a pollable that resolves when
       * the virtual clock is advanced past the instant.
       */
      subscribeInstant(when) {
        const now = this.now();
        if (when <= now) {
          return createReadyPollable(this.pollableRegistry);
        }
        return this.createVirtualTimerPollable(when);
      }
      /**
       * Subscribe to a duration from now
       */
      subscribeDuration(duration) {
        const when = this.now() + duration;
        return this.subscribeInstant(when);
      }
      /**
       * Create a pollable for a virtual timer
       */
      createVirtualTimerPollable(when) {
        const clock = this.clock;
        const promise = new Promise((resolve) => {
          const checkTime = () => {
            const now = clock.monotonicNow();
            if (now >= when) {
              resolve();
            } else {
              setTimeout(checkTime, 0);
            }
          };
          checkTime();
        });
        return this.pollableRegistry.create(promise);
      }
      /**
       * Advance the virtual clock
       *
       * This is exposed for external control in tests.
       */
      advance(nanoseconds) {
        this.clock.advance(nanoseconds);
      }
    };
    VirtualWallClockInstance = class {
      clock;
      constructor(clock) {
        this.clock = clock;
      }
      getImports() {
        return {
          now: this.now.bind(this),
          resolution: this.resolution.bind(this)
        };
      }
      destroy() {
      }
      /**
       * Get the current wall clock time
       */
      now() {
        return this.clock.wallNow();
      }
      /**
       * Get the resolution (report 1 nanosecond since we're virtual)
       */
      resolution() {
        return {
          seconds: 0n,
          nanoseconds: 1
        };
      }
      /**
       * Set the wall time externally
       */
      setTime(date) {
        this.clock.setWallTime(date);
      }
      /**
       * Advance the virtual clock
       */
      advance(nanoseconds) {
        this.clock.advance(nanoseconds);
      }
    };
    virtualMonotonicClockImplementation = {
      name: "virtual",
      description: "Deterministic monotonic clock for testing",
      create(config) {
        const virtualConfig = config;
        const clock = virtualConfig.clock ?? new VirtualClock(virtualConfig.initialTime);
        return new VirtualMonotonicClockInstance(clock, globalPollableRegistry);
      }
    };
    virtualWallClockImplementation = {
      name: "virtual",
      description: "Deterministic wall clock for testing",
      create(config) {
        const virtualConfig = config;
        const clock = virtualConfig.clock ?? new VirtualClock(virtualConfig.initialTime);
        return new VirtualWallClockInstance(clock);
      }
    };
    MONOTONIC_CLOCK_INTERFACE = {
      package: "wasi:clocks",
      name: "monotonic-clock",
      version: "0.2.0"
    };
    WALL_CLOCK_INTERFACE = {
      package: "wasi:clocks",
      name: "wall-clock",
      version: "0.2.0"
    };
    monotonicClockPlugin = createPlugin(
      MONOTONIC_CLOCK_INTERFACE,
      {
        performance: performanceClockImplementation,
        virtual: virtualMonotonicClockImplementation
      },
      "performance"
    );
    wallClockPlugin = createPlugin(
      WALL_CLOCK_INTERFACE,
      {
        date: dateClockImplementation,
        virtual: virtualWallClockImplementation
      },
      "date"
    );
  }
});

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/wasip2/plugins/clocks/index.js
var init_clocks = __esm({
  "../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/wasip2/plugins/clocks/index.js"() {
    init_chunk_FGPQZG5N();
    init_chunk_SG75JQQB();
    init_chunk_NBJ2R7AA();
    init_chunk_YLJOWBXP();
    init_chunk_TV36OMBX();
    init_chunk_4QVLOAOI();
    init_chunk_VNOFCOGG();
    init_chunk_PZ5AY32C();
  }
});

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-7OPNN76L.js
var StreamRegistry, globalStreamRegistry, STREAM_REGISTRY_KEY;
var init_chunk_7OPNN76L = __esm({
  "../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-7OPNN76L.js"() {
    init_chunk_SG75JQQB();
    init_chunk_NBJ2R7AA();
    init_chunk_VNOFCOGG();
    StreamRegistry = class {
      nextHandle = 1;
      streams = /* @__PURE__ */ new Map();
      /**
       * Register a stream and return its handle
       */
      register(stream) {
        const handle = this.nextHandle++;
        stream.handle = handle;
        this.streams.set(handle, stream);
        return handle;
      }
      /**
       * Get a stream by handle
       */
      get(handle) {
        return this.streams.get(handle);
      }
      /**
       * Get an input stream by handle
       */
      getInput(handle) {
        const stream = this.streams.get(handle);
        if (stream && "read" in stream) {
          return stream;
        }
        return void 0;
      }
      /**
       * Get an output stream by handle
       */
      getOutput(handle) {
        const stream = this.streams.get(handle);
        if (stream && "write" in stream) {
          return stream;
        }
        return void 0;
      }
      /**
       * Drop a stream
       */
      drop(handle) {
        const stream = this.streams.get(handle);
        if (stream) {
          stream.close();
          return this.streams.delete(handle);
        }
        return false;
      }
      /**
       * Clear all streams
       */
      clear() {
        for (const stream of this.streams.values()) {
          stream.close();
        }
        this.streams.clear();
      }
      /**
       * Get the number of active streams
       */
      get size() {
        return this.streams.size;
      }
    };
    globalStreamRegistry = new StreamRegistry();
    STREAM_REGISTRY_KEY = /* @__PURE__ */ Symbol("wasi:io/stream-registry");
    globalResourceContext.get(STREAM_REGISTRY_KEY, () => globalStreamRegistry);
  }
});

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/wasip2/plugins/io/index.js
function resolveErrorRegistry(config) {
  return contextFromConfig(config).get(ERROR_REGISTRY_KEY, () => new ErrorRegistry());
}
function shouldYieldOnEmptyRead() {
  if (_asyncReadYieldOverride !== void 0) return _asyncReadYieldOverride;
  if (typeof process === "undefined") return false;
  return process.env?.["WASI_POLYFILL_ASYNC_READ_YIELD"] === "1";
}
var IoError, ErrorRegistry, globalErrorRegistry, ERROR_REGISTRY_KEY, _asyncReadYieldOverride, yieldToEventLoop, POLL_INTERFACE, STREAMS_INTERFACE, ERROR_INTERFACE, PollInstance, StreamsInstance, ErrorInstance, pollPlugin, streamsPlugin, errorPlugin;
var init_io = __esm({
  "../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/wasip2/plugins/io/index.js"() {
    init_chunk_7OPNN76L();
    init_chunk_7OPNN76L();
    init_chunk_SG75JQQB();
    init_chunk_SG75JQQB();
    init_chunk_NBJ2R7AA();
    init_chunk_YLJOWBXP();
    init_chunk_4QVLOAOI();
    init_chunk_VNOFCOGG();
    init_chunk_PZ5AY32C();
    IoError = class {
      handle;
      error;
      debugMessage;
      constructor(handle, error, debugMessage) {
        this.handle = handle;
        this.error = error;
        this.debugMessage = debugMessage ?? error.message;
      }
      /**
       * Get a human-readable debug message
       */
      toDebugString() {
        return this.debugMessage;
      }
      /**
       * Get the underlying error
       */
      getError() {
        return this.error;
      }
    };
    ErrorRegistry = class {
      nextHandle = 1;
      errors = /* @__PURE__ */ new Map();
      /**
       * Create a new error and return its handle
       */
      create(error, debugMessage) {
        const handle = this.nextHandle++;
        const ioError = new IoError(handle, error, debugMessage);
        this.errors.set(handle, ioError);
        return handle;
      }
      /**
       * Get an error by handle
       */
      get(handle) {
        return this.errors.get(handle);
      }
      /**
       * Get the debug string for an error
       */
      toDebugString(handle) {
        const error = this.errors.get(handle);
        return error?.toDebugString() ?? "Unknown error";
      }
      /**
       * Drop an error
       */
      drop(handle) {
        return this.errors.delete(handle);
      }
      /**
       * Clear all errors
       */
      clear() {
        this.errors.clear();
      }
    };
    globalErrorRegistry = new ErrorRegistry();
    ERROR_REGISTRY_KEY = /* @__PURE__ */ Symbol("wasi:io/error-registry");
    globalResourceContext.get(ERROR_REGISTRY_KEY, () => globalErrorRegistry);
    yieldToEventLoop = typeof setImmediate === "function" ? (cb) => {
      setImmediate(cb);
    } : (cb) => {
      setTimeout(cb, 0);
    };
    POLL_INTERFACE = {
      package: "wasi:io",
      name: "poll",
      version: "0.2.0"
    };
    STREAMS_INTERFACE = {
      package: "wasi:io",
      name: "streams",
      version: "0.2.0"
    };
    ERROR_INTERFACE = {
      package: "wasi:io",
      name: "error",
      version: "0.2.0"
    };
    PollInstance = class {
      registry;
      constructor(registry) {
        this.registry = registry;
      }
      getImports() {
        return {
          poll: this.poll.bind(this),
          "[method]pollable.ready": this.pollableReady.bind(this),
          "[method]pollable.block": this.pollableBlock.bind(this),
          "[resource-drop]pollable": this.dropPollable.bind(this)
        };
      }
      destroy() {
      }
      /**
       * Poll multiple pollables for readiness
       *
       * @param handles - Array of pollable handles
       * @returns Array of indices that are ready
       */
      async poll(handles) {
        return this.registry.poll(handles, true);
      }
      /**
       * Check whether a pollable is ready (non-blocking).
       */
      pollableReady(handle) {
        return this.registry.ready(handle);
      }
      /**
       * Block until a pollable is ready.
       */
      pollableBlock(handle) {
        return this.registry.block(handle);
      }
      /**
       * Drop a pollable resource
       */
      dropPollable(handle) {
        this.registry.drop(handle);
      }
    };
    StreamsInstance = class {
      streamRegistry;
      pollableRegistry;
      constructor(streamRegistry, pollableRegistry) {
        this.streamRegistry = streamRegistry;
        this.pollableRegistry = pollableRegistry;
      }
      getImports() {
        return {
          // Input stream methods
          "[method]input-stream.read": this.inputStreamRead.bind(this),
          "[method]input-stream.blocking-read": this.inputStreamBlockingRead.bind(this),
          "[method]input-stream.skip": this.inputStreamSkip.bind(this),
          "[method]input-stream.blocking-skip": this.inputStreamBlockingSkip.bind(this),
          "[method]input-stream.subscribe": this.inputStreamSubscribe.bind(this),
          "[resource-drop]input-stream": this.dropInputStream.bind(this),
          // Output stream methods
          "[method]output-stream.check-write": this.outputStreamCheckWrite.bind(this),
          "[method]output-stream.write": this.outputStreamWrite.bind(this),
          "[method]output-stream.blocking-write-and-flush": this.outputStreamBlockingWriteAndFlush.bind(this),
          "[method]output-stream.flush": this.outputStreamFlush.bind(this),
          "[method]output-stream.blocking-flush": this.outputStreamBlockingFlush.bind(this),
          "[method]output-stream.subscribe": this.outputStreamSubscribe.bind(this),
          "[method]output-stream.write-zeroes": this.outputStreamWriteZeroes.bind(this),
          "[method]output-stream.blocking-write-zeroes-and-flush": this.outputStreamBlockingWriteZeroesAndFlush.bind(this),
          "[method]output-stream.splice": this.outputStreamSplice.bind(this),
          "[method]output-stream.blocking-splice": this.outputStreamBlockingSplice.bind(this),
          "[resource-drop]output-stream": this.dropOutputStream.bind(this)
        };
      }
      destroy() {
      }
      // Input stream methods
      inputStreamRead(handle, len) {
        const stream = this.streamRegistry.getInput(handle);
        if (!stream) {
          throw new Error(`Invalid input stream handle: ${handle}`);
        }
        const result = stream.read(len);
        if (result instanceof Uint8Array) {
          if (result.length === 0 && shouldYieldOnEmptyRead()) {
            return new Promise(
              (resolve, reject) => yieldToEventLoop(() => {
                const fresh = stream.read(len);
                if (fresh instanceof Uint8Array) return resolve(fresh);
                if (fresh.tag === "closed") return reject({ tag: "closed" });
                return reject(fresh.val);
              })
            );
          }
          return result;
        }
        if (result.tag === "closed") {
          throw { tag: "closed" };
        }
        throw result.val;
      }
      async inputStreamBlockingRead(handle, len) {
        const stream = this.streamRegistry.getInput(handle);
        if (!stream) {
          throw new Error(`Invalid input stream handle: ${handle}`);
        }
        const result = await stream.blockingRead(len);
        if (result instanceof Uint8Array) {
          return result;
        }
        if (result.tag === "closed") {
          throw { tag: "closed" };
        }
        throw result.val;
      }
      inputStreamSkip(handle, len) {
        const stream = this.streamRegistry.getInput(handle);
        if (!stream) {
          throw new Error(`Invalid input stream handle: ${handle}`);
        }
        const result = stream.skip(len);
        if (typeof result === "bigint") {
          return result;
        }
        if (result.tag === "closed") {
          throw { tag: "closed" };
        }
        throw result.val;
      }
      inputStreamBlockingSkip(handle, len) {
        return this.inputStreamSkip(handle, len);
      }
      inputStreamSubscribe(handle) {
        const stream = this.streamRegistry.getInput(handle);
        if (!stream) {
          throw new Error(`Invalid input stream handle: ${handle}`);
        }
        return stream.subscribe(this.pollableRegistry);
      }
      dropInputStream(handle) {
        this.streamRegistry.drop(handle);
      }
      // Output stream methods
      outputStreamCheckWrite(handle) {
        const stream = this.streamRegistry.getOutput(handle);
        if (!stream) {
          throw new Error(`Invalid output stream handle: ${handle}`);
        }
        const result = stream.checkWrite();
        if (typeof result === "bigint") {
          return result;
        }
        if (result.tag === "closed") {
          throw { tag: "closed" };
        }
        throw result.val;
      }
      outputStreamWrite(handle, contents) {
        const stream = this.streamRegistry.getOutput(handle);
        if (!stream) {
          throw new Error(`Invalid output stream handle: ${handle}`);
        }
        const error = stream.write(contents);
        if (error) {
          if (error.tag === "closed") {
            throw { tag: "closed" };
          }
          throw error.val;
        }
      }
      async outputStreamBlockingWriteAndFlush(handle, contents) {
        const stream = this.streamRegistry.getOutput(handle);
        if (!stream) {
          throw new Error(`Invalid output stream handle: ${handle}`);
        }
        const result = await stream.blockingWriteAndFlush(contents);
        if (result) {
          if (result.tag === "closed") {
            throw { tag: "closed" };
          }
          throw result.val;
        }
      }
      outputStreamFlush(handle) {
        const stream = this.streamRegistry.getOutput(handle);
        if (!stream) {
          throw new Error(`Invalid output stream handle: ${handle}`);
        }
        const error = stream.flush();
        if (error) {
          if (error.tag === "closed") {
            throw { tag: "closed" };
          }
          throw error.val;
        }
      }
      async outputStreamBlockingFlush(handle) {
        const stream = this.streamRegistry.getOutput(handle);
        if (!stream) {
          throw new Error(`Invalid output stream handle: ${handle}`);
        }
        const result = await stream.blockingFlush();
        if (result) {
          if (result.tag === "closed") {
            throw { tag: "closed" };
          }
          throw result.val;
        }
      }
      outputStreamSubscribe(handle) {
        const stream = this.streamRegistry.getOutput(handle);
        if (!stream) {
          throw new Error(`Invalid output stream handle: ${handle}`);
        }
        return stream.subscribe(this.pollableRegistry);
      }
      outputStreamWriteZeroes(handle, len) {
        const stream = this.streamRegistry.getOutput(handle);
        if (!stream) {
          throw new Error(`Invalid output stream handle: ${handle}`);
        }
        const error = stream.writeZeroes(len);
        if (error) {
          if (error.tag === "closed") {
            throw { tag: "closed" };
          }
          throw error.val;
        }
      }
      outputStreamBlockingWriteZeroesAndFlush(handle, len) {
        this.outputStreamWriteZeroes(handle, len);
        this.outputStreamBlockingFlush(handle);
      }
      outputStreamSplice(handle, srcHandle, len) {
        const stream = this.streamRegistry.getOutput(handle);
        const src = this.streamRegistry.getInput(srcHandle);
        if (!stream) {
          throw new Error(`Invalid output stream handle: ${handle}`);
        }
        if (!src) {
          throw new Error(`Invalid input stream handle: ${srcHandle}`);
        }
        const result = stream.splice(src, len);
        if (typeof result === "bigint") {
          return result;
        }
        if (result.tag === "closed") {
          throw { tag: "closed" };
        }
        throw result.val;
      }
      outputStreamBlockingSplice(handle, srcHandle, len) {
        return this.outputStreamSplice(handle, srcHandle, len);
      }
      dropOutputStream(handle) {
        this.streamRegistry.drop(handle);
      }
    };
    ErrorInstance = class {
      registry;
      constructor(registry) {
        this.registry = registry;
      }
      getImports() {
        return {
          "[method]error.to-debug-string": this.toDebugString.bind(this),
          "[resource-drop]error": this.dropError.bind(this)
        };
      }
      destroy() {
      }
      toDebugString(handle) {
        return this.registry.toDebugString(handle);
      }
      dropError(handle) {
        this.registry.drop(handle);
      }
    };
    pollPlugin = createPlugin(
      POLL_INTERFACE,
      {
        default: {
          name: "default",
          description: "Default poll implementation using Promises",
          create(_config) {
            return new PollInstance(globalPollableRegistry);
          }
        }
      },
      "default"
    );
    streamsPlugin = createPlugin(
      STREAMS_INTERFACE,
      {
        default: {
          name: "default",
          description: "Default streams implementation",
          create(_config) {
            return new StreamsInstance(globalStreamRegistry, globalPollableRegistry);
          }
        }
      },
      "default"
    );
    errorPlugin = createPlugin(
      ERROR_INTERFACE,
      {
        default: {
          name: "default",
          description: "Default error implementation",
          create(config) {
            return new ErrorInstance(resolveErrorRegistry(config));
          }
        }
      },
      "default"
    );
  }
});

// ../../../../wit-js-bindgen/examples/wasmos-embedder/src/wasmcm-runtime-guest-loader.mjs
init_fs();

// ../../../../wit-js-bindgen/examples/wasmos-embedder/src/transport-impl.mjs
var HOST_ERR_INVALID = 2;
var HOST_ERR_UNLINKABLE = 3;
var HOST_ERR_UNINSTANTIABLE = 4;
var HOST_ERR_COMPILE = 5;
var HOST_ERR_TRAP = 6;
var HOST_ERR_UNSUPPORTED = 7;
var HOST_ERR_INVALID_HANDLE = 8;
var HOST_ERR_IO = 9;
var HOST_TRAP_OTHER = 11;
var HOST_VT_I32 = 0;
var HOST_VT_I64 = 1;
var HOST_VT_F32 = 2;
var HOST_VT_F64 = 3;
var HOST_VT_V128 = 4;
var HOST_VT_FUNCREF = 5;
var HOST_VT_EXTERNREF = 6;
var HOST_EBK_CORE_FUNC = 1;
var HOST_EBK_MEMORY = 2;
var HOST_EBK_TABLE = 3;
var HOST_EBK_GLOBAL = 4;
var ENGINE_CAPABILITIES = 0b111n;
var HandleTable = class {
  #slots = [];
  #free = [];
  insert(value) {
    if (this.#free.length > 0) {
      const idx2 = this.#free.pop();
      this.#slots[idx2] = value;
      return BigInt(idx2 + 1);
    }
    const idx = this.#slots.length;
    this.#slots.push(value);
    return BigInt(idx + 1);
  }
  get(handle) {
    if (typeof handle !== "bigint" || handle <= 0n) return void 0;
    const idx = Number(handle - 1n);
    if (idx < 0 || idx >= this.#slots.length) return void 0;
    const v = this.#slots[idx];
    return v === void 0 ? void 0 : v;
  }
  release(handle) {
    if (typeof handle !== "bigint" || handle <= 0n) return false;
    const idx = Number(handle - 1n);
    if (idx < 0 || idx >= this.#slots.length) return false;
    if (this.#slots[idx] === void 0) return false;
    this.#slots[idx] = void 0;
    this.#free.push(idx);
    return true;
  }
};
var modules = new HandleTable();
var instances = new HandleTable();
var funcs = new HandleTable();
var memories = new HandleTable();
var tables = new HandleTable();
var globals = new HandleTable();
var funcRecs = /* @__PURE__ */ new Map();
var guestMemory = null;
var guestRealloc = null;
var guestDispatchHostFunc = null;
function setGuestMemory(memory, realloc, dispatchHostFunc = null) {
  guestMemory = memory;
  guestRealloc = realloc;
  guestDispatchHostFunc = dispatchHostFunc;
}
function err(tag, message, trapSubtag = 0) {
  return { tag, message, trapSubtag };
}
function guestBuf() {
  if (!guestMemory) {
    throw err(
      HOST_ERR_IO,
      "guest memory not captured \u2014 WebAssembly.instantiate wrapper may have been bypassed"
    );
  }
  return new Uint8Array(guestMemory.buffer);
}
function guestRead(ptr, len) {
  const buf = guestBuf();
  if (ptr + len > buf.length) {
    throw err(HOST_ERR_INVALID, `guest read out of bounds ptr=${ptr} len=${len}`);
  }
  return buf.slice(ptr, ptr + len);
}
function guestReadString(ptr, len) {
  if (len === 0) return "";
  const bytes = guestRead(ptr, len);
  return new TextDecoder("utf-8").decode(bytes);
}
function tagForWasmValType(kind) {
  switch (kind) {
    case "i32":
      return HOST_VT_I32;
    case "i64":
      return HOST_VT_I64;
    case "f32":
      return HOST_VT_F32;
    case "f64":
      return HOST_VT_F64;
    case "v128":
      return HOST_VT_V128;
    case "funcref":
    case "anyfunc":
      return HOST_VT_FUNCREF;
    case "externref":
      return HOST_VT_EXTERNREF;
    default:
      return HOST_VT_I32;
  }
}
function decodeValueFrame(bytes) {
  if (bytes.length === 0) return [];
  if (bytes.length < 4) {
    throw err(HOST_ERR_INVALID, "value frame too short for count header");
  }
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const count = dv.getUint32(0, true);
  const need = 4 + count * 24;
  if (bytes.length < need) {
    throw err(HOST_ERR_INVALID, `value frame truncated: need ${need} got ${bytes.length}`);
  }
  const out = new Array(count);
  for (let i = 0; i < count; i++) {
    const base = 4 + i * 24;
    const tag = dv.getUint32(base, true);
    const lo = dv.getBigUint64(base + 8, true);
    out[i] = { tag, lo };
  }
  return out;
}
function encodeValueFrame(values) {
  const buf = new Uint8Array(4 + values.length * 24);
  const dv = new DataView(buf.buffer);
  dv.setUint32(0, values.length, true);
  for (let i = 0; i < values.length; i++) {
    const base = 4 + i * 24;
    dv.setUint32(base, values[i].tag, true);
    dv.setUint32(base + 4, 0, true);
    dv.setBigUint64(base + 8, values[i].lo, true);
    dv.setBigUint64(base + 16, 0n, true);
  }
  return buf;
}
function jsValueToFrameSlot(val, tag) {
  switch (tag) {
    case HOST_VT_I32: {
      const u = (val | 0) >>> 0;
      return { tag, lo: BigInt(u) };
    }
    case HOST_VT_I64: {
      const b = typeof val === "bigint" ? val : BigInt(val);
      return { tag, lo: BigInt.asUintN(64, b) };
    }
    case HOST_VT_F32: {
      const ab = new ArrayBuffer(4);
      new DataView(ab).setFloat32(0, val, true);
      return { tag, lo: BigInt(new DataView(ab).getUint32(0, true)) };
    }
    case HOST_VT_F64: {
      const ab = new ArrayBuffer(8);
      new DataView(ab).setFloat64(0, val, true);
      return { tag, lo: new DataView(ab).getBigUint64(0, true) };
    }
    default:
      return { tag, lo: 0n };
  }
}
function frameSlotToJsValue({ tag, lo }) {
  switch (tag) {
    case HOST_VT_I32:
      return Number(BigInt.asIntN(32, BigInt.asIntN(64, lo)));
    case HOST_VT_I64:
      return BigInt.asIntN(64, lo);
    case HOST_VT_F32: {
      const ab = new ArrayBuffer(4);
      new DataView(ab).setUint32(0, Number(lo & 0xffffffffn), true);
      return new DataView(ab).getFloat32(0, true);
    }
    case HOST_VT_F64: {
      const ab = new ArrayBuffer(8);
      new DataView(ab).setBigUint64(0, BigInt.asUintN(64, lo), true);
      return new DataView(ab).getFloat64(0, true);
    }
    default:
      return 0;
  }
}
function hostEngineCapabilities() {
  return ENGINE_CAPABILITIES;
}
function hostCompile(bytes) {
  let mod;
  try {
    mod = new WebAssembly.Module(bytes);
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    throw err(HOST_ERR_COMPILE, `host-compile: ${msg}`);
  }
  const imports = WebAssembly.Module.imports(mod);
  const exports = WebAssembly.Module.exports(mod);
  return modules.insert({ module: mod, imports, exports });
}
function hostInstantiate(moduleHandle) {
  const rec = modules.get(moduleHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-instantiate: invalid module handle");
  if (rec.imports.length > 0) {
    const importList = rec.imports.map((i) => `(${i.module}, ${i.name})`).join(", ");
    throw err(
      HOST_ERR_UNLINKABLE,
      `NODE_LANE_CM_RUNTIME_HOST_IMPORT_LOWERING_GAP host-instantiate: module declares ${rec.imports.length} core-level import(s) ${importList} but the wasmcm-runtime called the no-imports fast path; expected host-instantiate-with-imports with a frame binding each import to a handle from host-create-host-func / host-instance-export-*. See src/transport-impl.mjs \xA7 "CM runtime ceiling" for the receipt.`
    );
  }
  let inst;
  try {
    inst = new WebAssembly.Instance(rec.module, {});
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    const tag = e instanceof WebAssembly.LinkError ? HOST_ERR_UNLINKABLE : HOST_ERR_UNINSTANTIABLE;
    throw err(tag, `host-instantiate: ${msg}`);
  }
  return instances.insert({ instance: inst, module: rec.module });
}
function hostInstantiateWithImports(moduleHandle, importsFrame) {
  const rec = modules.get(moduleHandle);
  if (!rec) {
    throw err(HOST_ERR_INVALID_HANDLE, "host-instantiate-with-imports: invalid module handle");
  }
  const frame = importsFrame instanceof Uint8Array ? importsFrame : new Uint8Array(importsFrame);
  if (frame.length === 0) {
    return hostInstantiate(moduleHandle);
  }
  if (frame.length < 4) {
    throw err(HOST_ERR_INVALID, "imports frame too short for count header");
  }
  const dv = new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
  const count = dv.getUint32(0, true);
  const rowLen = 32;
  const rowsEnd = 4 + count * rowLen;
  if (frame.length < rowsEnd) {
    throw err(HOST_ERR_INVALID, `imports frame truncated: need ${rowsEnd} got ${frame.length}`);
  }
  const decoder = new TextDecoder("utf-8");
  let tailOff = rowsEnd;
  const importObject = {};
  for (let i = 0; i < count; i++) {
    const rowBase = 4 + i * rowLen;
    const modLen = dv.getUint32(rowBase + 4, true);
    const nameLen = dv.getUint32(rowBase + 12, true);
    const kind = dv.getUint32(rowBase + 16, true);
    const handleLo = dv.getBigUint64(rowBase + 24, true);
    if (tailOff + modLen + nameLen > frame.length) {
      throw err(
        HOST_ERR_INVALID,
        `imports frame inline-strings tail truncated at row ${i}: need ${tailOff + modLen + nameLen}, have ${frame.length}`
      );
    }
    const module = modLen === 0 ? "" : decoder.decode(frame.subarray(tailOff, tailOff + modLen));
    tailOff += modLen;
    const name = nameLen === 0 ? "" : decoder.decode(frame.subarray(tailOff, tailOff + nameLen));
    tailOff += nameLen;
    let binding;
    switch (kind) {
      case HOST_EBK_CORE_FUNC: {
        const frec = funcs.get(handleLo);
        if (!frec) {
          throw err(
            HOST_ERR_INVALID_HANDLE,
            `imports frame references unknown func handle ${handleLo} for (${module}, ${name})`
          );
        }
        binding = frec.callable;
        break;
      }
      case HOST_EBK_MEMORY: {
        const mrec = memories.get(handleLo);
        if (!mrec) {
          throw err(
            HOST_ERR_INVALID_HANDLE,
            `imports frame references unknown memory handle ${handleLo} for (${module}, ${name})`
          );
        }
        binding = mrec.memory;
        break;
      }
      case HOST_EBK_TABLE: {
        const trec = tables.get(handleLo);
        if (!trec) {
          throw err(HOST_ERR_INVALID_HANDLE, `unknown table handle ${handleLo}`);
        }
        binding = trec.table;
        break;
      }
      case HOST_EBK_GLOBAL: {
        const grec = globals.get(handleLo);
        if (!grec) {
          throw err(HOST_ERR_INVALID_HANDLE, `unknown global handle ${handleLo}`);
        }
        binding = grec.global;
        break;
      }
      default:
        throw err(HOST_ERR_INVALID, `unknown binding kind ${kind}`);
    }
    if (!importObject[module]) importObject[module] = {};
    importObject[module][name] = binding;
  }
  let inst;
  try {
    inst = new WebAssembly.Instance(rec.module, importObject);
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    if (count < rec.imports.length) {
      const tag2 = e instanceof WebAssembly.LinkError ? HOST_ERR_UNLINKABLE : HOST_ERR_UNINSTANTIABLE;
      const declaredList = rec.imports.map((i) => `(${i.module}, ${i.name})`).join(", ");
      throw err(
        tag2,
        `NODE_LANE_WASMCM_RUNTIME_EMPTY_IMPORTS_FRAME_GAP host-instantiate-with-imports: frame supplied ${count} binding(s) but module declares ${rec.imports.length} core-level import(s) ${declaredList}. wasmcm-runtime crate populated an under-sized ExternImport list before calling engine.instantiate \u2014 the canon-lower \u21D2 core-import ExternBinding chain in wasmcm_runtime::lib.rs (around the args.is_empty() branch at ~L822) did not fire for this shape. Wall is upstream of the transport surface. underlying: ${msg}`
      );
    }
    const tag = e instanceof WebAssembly.LinkError ? HOST_ERR_UNLINKABLE : HOST_ERR_UNINSTANTIABLE;
    throw err(tag, `host-instantiate-with-imports: ${msg}`);
  }
  return instances.insert({ instance: inst, module: rec.module });
}
function hostInstanceExportFunc(instanceHandle, name) {
  const rec = instances.get(instanceHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-instance-export-func: invalid handle");
  const fn = rec.instance.exports[name];
  if (typeof fn !== "function") {
    return 0n;
  }
  let paramTags = [];
  let resultTags = [];
  if (typeof WebAssembly.Function === "function" && typeof fn.type === "function") {
    try {
      const t = fn.type();
      paramTags = (t.parameters || []).map(tagForWasmValType);
      resultTags = (t.results || []).map(tagForWasmValType);
    } catch (_) {
    }
  }
  const funcRec = {
    kind: "core",
    callable: fn,
    instanceHandle,
    name,
    paramTags,
    resultTags
  };
  const handle = funcs.insert(funcRec);
  funcRecs.set(handle, funcRec);
  return handle;
}
function hostInstanceExportMemory(instanceHandle, name) {
  const rec = instances.get(instanceHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-instance-export-memory: invalid handle");
  const mem = rec.instance.exports[name];
  if (!(mem instanceof WebAssembly.Memory)) return 0n;
  return memories.insert({ memory: mem });
}
function hostInstanceExportTable(instanceHandle, name) {
  const rec = instances.get(instanceHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-instance-export-table: invalid handle");
  const tbl = rec.instance.exports[name];
  if (!(tbl instanceof WebAssembly.Table)) return 0n;
  return tables.insert({ table: tbl });
}
function hostInstanceExportGlobal(instanceHandle, name) {
  const rec = instances.get(instanceHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-instance-export-global: invalid handle");
  const g = rec.instance.exports[name];
  if (!(g instanceof WebAssembly.Global)) return 0n;
  return globals.insert({ global: g });
}
function hostFuncTypeOf(funcHandle) {
  const rec = funcs.get(funcHandle);
  if (!rec) return new Uint8Array();
  const need = 8 + rec.paramTags.length + rec.resultTags.length;
  const buf = new Uint8Array(need);
  const dv = new DataView(buf.buffer);
  dv.setUint32(0, rec.paramTags.length, true);
  dv.setUint32(4, rec.resultTags.length, true);
  let off = 8;
  for (const t of rec.paramTags) buf[off++] = t & 255;
  for (const t of rec.resultTags) buf[off++] = t & 255;
  return buf;
}
function hostFuncTypeSize(funcHandle) {
  const rec = funcs.get(funcHandle);
  if (!rec) return 0;
  return 8 + rec.paramTags.length + rec.resultTags.length;
}
function hostCall(funcHandle, argsFrame) {
  const rec = funcs.get(funcHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-call: invalid func handle");
  const args = decodeValueFrame(
    argsFrame instanceof Uint8Array ? argsFrame : new Uint8Array(argsFrame)
  );
  const jsArgs = args.map((a, i) => {
    const tag = rec.paramTags[i] ?? a.tag;
    return frameSlotToJsValue({ tag, lo: a.lo });
  });
  let result;
  try {
    result = rec.callable(...jsArgs);
  } catch (e) {
    if (e && typeof e === "object" && "tag" in e && "message" in e) throw e;
    const msg = e && e.message ? String(e.message) : String(e);
    throw err(HOST_ERR_TRAP, `host-call: ${msg}`, HOST_TRAP_OTHER);
  }
  let resultArr;
  if (result === void 0) resultArr = [];
  else if (Array.isArray(result)) resultArr = result;
  else resultArr = [result];
  const slots = resultArr.map((v, i) => {
    const tag = rec.resultTags[i] ?? inferValTagFromJs(v);
    return jsValueToFrameSlot(v, tag);
  });
  return encodeValueFrame(slots);
}
function inferValTagFromJs(v) {
  if (typeof v === "bigint") return HOST_VT_I64;
  if (typeof v === "number") {
    if (Number.isInteger(v)) return HOST_VT_I32;
    return HOST_VT_F64;
  }
  return HOST_VT_I32;
}
function decodeFuncType(ty) {
  const bytes = ty instanceof Uint8Array ? ty : new Uint8Array(ty);
  if (bytes.length < 8) {
    throw err(HOST_ERR_INVALID, "host-create-host-func: type buffer too short");
  }
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const nParams = dv.getUint32(0, true);
  const nResults = dv.getUint32(4, true);
  if (bytes.length < 8 + nParams + nResults) {
    throw err(HOST_ERR_INVALID, "host-create-host-func: type buffer truncated");
  }
  const paramTags = Array.from(bytes.subarray(8, 8 + nParams));
  const resultTags = Array.from(bytes.subarray(8 + nParams, 8 + nParams + nResults));
  return { paramTags, resultTags };
}
var dispatchHostCallbackCm = null;
function registerDispatchHostCallback(fn) {
  if (typeof fn !== "function") {
    throw new Error(
      "registerDispatchHostCallback: expected the wrapped wasmos:host/embedder-api@0.1.0#dispatch-host-callback closure"
    );
  }
  dispatchHostCallbackCm = fn;
}
function invokeViaCmDispatch(callbackId, argsFrame, paramTags, resultTags) {
  let resultBytes;
  try {
    resultBytes = dispatchHostCallbackCm(
      BigInt.asUintN(64, callbackId),
      argsFrame
    );
  } catch (e) {
    const payload = e && e.payload ? e.payload : e;
    const code = payload && payload.code ? payload.code : "other";
    const msg = payload && payload.message ? payload.message : String(payload);
    throw new Error(
      `host-create-host-func trampoline (CM dispatch): ${code}: ${msg}`
    );
  }
  const bytes = resultBytes instanceof Uint8Array ? resultBytes : new Uint8Array(resultBytes);
  if (bytes.length === 0) return void 0;
  const results = decodeValueFrame(bytes);
  const jsResults = results.map(
    (s, i) => frameSlotToJsValue({ tag: resultTags[i] ?? s.tag, lo: s.lo })
  );
  if (jsResults.length === 0) return void 0;
  if (jsResults.length === 1) return jsResults[0];
  return jsResults;
}
function invokeViaRawDispatch(callbackId, argsFrame, resultTags) {
  if (!guestDispatchHostFunc || !guestRealloc || !guestMemory) {
    throw new Error(
      "host-create-host-func trampoline: no dispatch channel available \u2014 neither the CM-native dispatch-host-callback (loader should call registerDispatchHostCallback at attach time) nor the raw-extern wasmcm_dispatch_host_func export (loader wires via setGuestMemory) is bound"
    );
  }
  const argsLen = argsFrame.length;
  const argsPtr = argsLen === 0 ? 0 : guestRealloc(0, 0, 8, argsLen);
  if (argsLen !== 0 && argsPtr === 0) {
    throw new Error("host-create-host-func trampoline: guest cabi_realloc failed");
  }
  if (argsLen !== 0) {
    new Uint8Array(guestMemory.buffer).set(argsFrame, argsPtr);
  }
  const scratchLen = 4 + 4 + 16;
  const scratchPtr = guestRealloc(0, 0, 4, scratchLen);
  if (scratchPtr === 0) {
    throw new Error(
      "host-create-host-func trampoline: guest cabi_realloc failed for scratch slots"
    );
  }
  new Uint8Array(guestMemory.buffer, scratchPtr, scratchLen).fill(0);
  const outResultPtrSlot = scratchPtr;
  const outResultLenSlot = scratchPtr + 4;
  const outErrPtr = scratchPtr + 8;
  try {
    guestDispatchHostFunc(
      BigInt.asUintN(64, callbackId),
      argsPtr,
      argsLen,
      outResultPtrSlot,
      outResultLenSlot,
      outErrPtr
    );
  } catch (e) {
    throw new Error(
      `host-create-host-func trampoline: wasmcm_dispatch_host_func trap: ${e && e.message ? e.message : e}`
    );
  }
  const guestDv = new DataView(guestMemory.buffer);
  const errTag = guestDv.getUint32(outErrPtr, true);
  if (errTag !== 0) {
    const msgPtr = guestDv.getUint32(outErrPtr + 4, true);
    const msgLen = guestDv.getUint32(outErrPtr + 8, true);
    const trapSub = guestDv.getUint32(outErrPtr + 12, true);
    const msg = msgLen === 0 ? "" : guestReadString(msgPtr, msgLen);
    throw new Error(
      `host-create-host-func trampoline: guest returned err tag=${errTag} trap=${trapSub} msg=${msg}`
    );
  }
  const resPtr = guestDv.getUint32(outResultPtrSlot, true);
  const resLen = guestDv.getUint32(outResultLenSlot, true);
  if (resLen === 0) return void 0;
  const bytes = new Uint8Array(guestMemory.buffer, resPtr, resLen).slice();
  const results = decodeValueFrame(bytes);
  const jsResults = results.map(
    (s, i) => frameSlotToJsValue({ tag: resultTags[i] ?? s.tag, lo: s.lo })
  );
  if (jsResults.length === 0) return void 0;
  if (jsResults.length === 1) return jsResults[0];
  return jsResults;
}
function hostCreateHostFunc(callbackId, ty) {
  const { paramTags, resultTags } = decodeFuncType(ty);
  const callable = (...args) => {
    const slots = args.map(
      (v, i) => jsValueToFrameSlot(v, paramTags[i] ?? HOST_VT_I32)
    );
    const argsFrame = encodeValueFrame(slots);
    if (dispatchHostCallbackCm !== null) {
      return invokeViaCmDispatch(callbackId, argsFrame, paramTags, resultTags);
    }
    return invokeViaRawDispatch(callbackId, argsFrame, resultTags);
  };
  const funcRec = {
    kind: "callback",
    callable,
    paramTags,
    resultTags,
    callbackId
  };
  const handle = funcs.insert(funcRec);
  funcRecs.set(handle, funcRec);
  return handle;
}
function hostMemoryTypeOf(memoryHandle) {
  const rec = memories.get(memoryHandle);
  if (!rec) return new Uint8Array();
  const buf = new Uint8Array(24);
  const dv = new DataView(buf.buffer);
  const pages = BigInt(rec.memory.buffer.byteLength / 65536);
  dv.setBigUint64(0, pages, true);
  dv.setBigUint64(8, 0n, true);
  buf[16] = 0;
  buf[17] = typeof SharedArrayBuffer !== "undefined" && rec.memory.buffer instanceof SharedArrayBuffer ? 1 : 0;
  buf[18] = 0;
  return buf;
}
function hostMemorySizePages(memoryHandle) {
  const rec = memories.get(memoryHandle);
  if (!rec) return 0n;
  return BigInt(rec.memory.buffer.byteLength / 65536);
}
function hostMemoryGrow(memoryHandle, deltaPages) {
  const rec = memories.get(memoryHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-memory-grow: invalid handle");
  try {
    const prev = rec.memory.grow(Number(deltaPages));
    return BigInt(prev);
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    throw err(HOST_ERR_IO, `host-memory-grow: ${msg}`);
  }
}
function hostMemoryRead(memoryHandle, offset, length) {
  const rec = memories.get(memoryHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-memory-read: invalid handle");
  const off = Number(offset);
  const len = Number(length);
  const buf = new Uint8Array(rec.memory.buffer);
  if (off < 0 || off + len > buf.length) {
    throw err(HOST_ERR_INVALID, `host-memory-read: out of bounds off=${off} len=${len}`);
  }
  return buf.slice(off, off + len);
}
function hostMemoryWrite(memoryHandle, offset, src) {
  const rec = memories.get(memoryHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-memory-write: invalid handle");
  const off = Number(offset);
  const bytes = src instanceof Uint8Array ? src : new Uint8Array(src);
  const buf = new Uint8Array(rec.memory.buffer);
  if (off < 0 || off + bytes.length > buf.length) {
    throw err(HOST_ERR_INVALID, `host-memory-write: out of bounds off=${off} len=${bytes.length}`);
  }
  buf.set(bytes, off);
}
function memRead(memoryHandle, offset, size) {
  const rec = memories.get(memoryHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-memory-read-*: invalid handle");
  const off = Number(offset);
  const buf = rec.memory.buffer;
  if (off < 0 || off + size > buf.byteLength) {
    throw err(HOST_ERR_INVALID, `host-memory-read-*: out of bounds off=${off}`);
  }
  return new DataView(buf, off, size);
}
function memWrite(memoryHandle, offset, size) {
  const rec = memories.get(memoryHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-memory-write-*: invalid handle");
  const off = Number(offset);
  const buf = rec.memory.buffer;
  if (off < 0 || off + size > buf.byteLength) {
    throw err(HOST_ERR_INVALID, `host-memory-write-*: out of bounds off=${off}`);
  }
  return new DataView(buf, off, size);
}
function hostMemoryReadU8(memoryHandle, offset) {
  return memRead(memoryHandle, offset, 1).getUint8(0);
}
function hostMemoryReadU16(memoryHandle, offset) {
  return memRead(memoryHandle, offset, 2).getUint16(0, true);
}
function hostMemoryReadU32(memoryHandle, offset) {
  return memRead(memoryHandle, offset, 4).getUint32(0, true);
}
function hostMemoryReadU64(memoryHandle, offset) {
  return memRead(memoryHandle, offset, 8).getBigUint64(0, true);
}
function hostMemoryReadF32(memoryHandle, offset) {
  return memRead(memoryHandle, offset, 4).getFloat32(0, true);
}
function hostMemoryReadF64(memoryHandle, offset) {
  return memRead(memoryHandle, offset, 8).getFloat64(0, true);
}
function hostMemoryWriteU8(memoryHandle, offset, v) {
  memWrite(memoryHandle, offset, 1).setUint8(0, v & 255);
}
function hostMemoryWriteU16(memoryHandle, offset, v) {
  memWrite(memoryHandle, offset, 2).setUint16(0, v & 65535, true);
}
function hostMemoryWriteU32(memoryHandle, offset, v) {
  memWrite(memoryHandle, offset, 4).setUint32(0, v >>> 0, true);
}
function hostMemoryWriteU64(memoryHandle, offset, v) {
  memWrite(memoryHandle, offset, 8).setBigUint64(0, BigInt.asUintN(64, v), true);
}
function hostMemoryWriteF32(memoryHandle, offset, v) {
  memWrite(memoryHandle, offset, 4).setFloat32(0, v, true);
}
function hostMemoryWriteF64(memoryHandle, offset, v) {
  memWrite(memoryHandle, offset, 8).setFloat64(0, v, true);
}
function hostTableTypeOf(tableHandle) {
  const rec = tables.get(tableHandle);
  if (!rec) return new Uint8Array();
  const buf = new Uint8Array(12);
  const dv = new DataView(buf.buffer);
  buf[0] = HOST_VT_FUNCREF;
  buf[1] = 0;
  dv.setUint32(4, rec.table.length >>> 0, true);
  dv.setUint32(8, 0, true);
  return buf;
}
function hostTableSize(tableHandle) {
  const rec = tables.get(tableHandle);
  if (!rec) return 0;
  return rec.table.length >>> 0;
}
function hostTableGrow(tableHandle, delta, initTag, _lo, _hi) {
  const rec = tables.get(tableHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-table-grow: invalid handle");
  try {
    const prev = rec.table.grow(delta >>> 0, null);
    return prev >>> 0;
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    throw err(HOST_ERR_IO, `host-table-grow: ${msg}`);
  }
}
function hostTableGet(tableHandle, index) {
  const rec = tables.get(tableHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-table-get: invalid handle");
  try {
    const el = rec.table.get(index >>> 0);
    const slot = { tag: HOST_VT_FUNCREF, lo: el ? 0n : 0n };
    return encodeValueFrame([slot]);
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    throw err(HOST_ERR_INVALID, `host-table-get: ${msg}`);
  }
}
function hostTableSet(tableHandle, index, valTag, valLo, _valHi) {
  const rec = tables.get(tableHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-table-set: invalid handle");
  if (valTag !== HOST_VT_FUNCREF && valTag !== HOST_VT_EXTERNREF) {
    throw err(HOST_ERR_UNSUPPORTED, "host-table-set: value tag not supported");
  }
  const rec2 = funcs.get(valLo);
  const cell = rec2 ? rec2.callable : null;
  try {
    rec.table.set(index >>> 0, cell);
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    throw err(HOST_ERR_INVALID, `host-table-set: ${msg}`);
  }
}
function hostGlobalTypeOf(globalHandle) {
  const rec = globals.get(globalHandle);
  if (!rec) return 0n;
  const v = rec.global.value;
  let tag = HOST_VT_I32;
  if (typeof v === "bigint") tag = HOST_VT_I64;
  else if (typeof v === "number" && !Number.isInteger(v)) tag = HOST_VT_F64;
  return BigInt(tag);
}
function hostGlobalGet(globalHandle) {
  const rec = globals.get(globalHandle);
  if (!rec) return new Uint8Array();
  const v = rec.global.value;
  let tag = HOST_VT_I32;
  if (typeof v === "bigint") tag = HOST_VT_I64;
  else if (typeof v === "number" && !Number.isInteger(v)) tag = HOST_VT_F64;
  return encodeValueFrame([jsValueToFrameSlot(v, tag)]);
}
function hostGlobalSet(globalHandle, valTag, valLo, _hi) {
  const rec = globals.get(globalHandle);
  if (!rec) throw err(HOST_ERR_INVALID_HANDLE, "host-global-set: invalid handle");
  try {
    rec.global.value = frameSlotToJsValue({ tag: valTag, lo: valLo });
  } catch (e) {
    const msg = e && e.message ? String(e.message) : String(e);
    throw err(HOST_ERR_INVALID, `host-global-set: ${msg}`);
  }
}
function hostReleaseModule(h) {
  if (!modules.release(h)) {
    throw err(HOST_ERR_INVALID_HANDLE, "host-release-module: invalid handle");
  }
}
function hostReleaseInstance(h) {
  if (!instances.release(h)) {
    throw err(HOST_ERR_INVALID_HANDLE, "host-release-instance: invalid handle");
  }
}
function hostReleaseFunc(h) {
  funcRecs.delete(h);
  if (!funcs.release(h)) {
    throw err(HOST_ERR_INVALID_HANDLE, "host-release-func: invalid handle");
  }
}
function hostReleaseMemory(h) {
  if (!memories.release(h)) {
    throw err(HOST_ERR_INVALID_HANDLE, "host-release-memory: invalid handle");
  }
}
function hostReleaseTable(h) {
  if (!tables.release(h)) {
    throw err(HOST_ERR_INVALID_HANDLE, "host-release-table: invalid handle");
  }
}
function hostReleaseGlobal(h) {
  if (!globals.release(h)) {
    throw err(HOST_ERR_INVALID_HANDLE, "host-release-global: invalid handle");
  }
}
function hostModuleImportsCount(moduleHandle) {
  const rec = modules.get(moduleHandle);
  if (!rec) return 0;
  return rec.imports.length >>> 0;
}
function hostModuleExportsCount(moduleHandle) {
  const rec = modules.get(moduleHandle);
  if (!rec) return 0;
  return rec.exports.length >>> 0;
}
function encodeDescriptor(mod, name, kindTag) {
  const modBytes = new TextEncoder().encode(mod);
  const nameBytes = new TextEncoder().encode(name);
  const total = 16 + modBytes.length + nameBytes.length;
  const buf = new Uint8Array(total);
  const dv = new DataView(buf.buffer);
  dv.setUint32(0, modBytes.length, true);
  dv.setUint32(4, nameBytes.length, true);
  dv.setUint32(8, kindTag, true);
  dv.setUint32(12, 0, true);
  buf.set(modBytes, 16);
  buf.set(nameBytes, 16 + modBytes.length);
  return buf;
}
var KIND_TAG = { function: 0, memory: 1, table: 2, global: 3, tag: 4 };
function hostModuleImportAt(moduleHandle, index) {
  const rec = modules.get(moduleHandle);
  if (!rec) return new Uint8Array();
  const imp = rec.imports[index];
  if (!imp) return new Uint8Array();
  return encodeDescriptor(imp.module, imp.name, KIND_TAG[imp.kind] ?? 0);
}
function hostModuleExportAt(moduleHandle, index) {
  const rec = modules.get(moduleHandle);
  if (!rec) return new Uint8Array();
  const exp = rec.exports[index];
  if (!exp) return new Uint8Array();
  return encodeDescriptor("", exp.name, KIND_TAG[exp.kind] ?? 0);
}

// ../../../../wit-js-bindgen/examples/wasmos-embedder/src/embedder-callbacks-impl.mjs
var embedder_callbacks_impl_exports = {};
__export(embedder_callbacks_impl_exports, {
  NODE_EMBEDDER_CALLBACKS_NOT_IMPLEMENTED_TAG: () => NODE_EMBEDDER_CALLBACKS_NOT_IMPLEMENTED_TAG,
  clearRouters: () => clearRouters,
  encodeSingleU64Frame: () => encodeSingleU64Frame,
  hostCall: () => hostCall2,
  nowMonotonicNs: () => nowMonotonicNs,
  readRandom: () => readRandom,
  registerRouter: () => registerRouter
});

// src/shims/crypto.mjs
function randomFillSync(buf, offset = 0, size) {
  if (!(buf instanceof Uint8Array)) {
    throw new TypeError(
      "browser-shim/crypto: randomFillSync expects a Uint8Array buffer"
    );
  }
  const view = size === void 0 ? new Uint8Array(buf.buffer, buf.byteOffset + offset, buf.length - offset) : new Uint8Array(buf.buffer, buf.byteOffset + offset, size);
  const CHUNK = 65536;
  for (let i = 0; i < view.length; i += CHUNK) {
    crypto.getRandomValues(
      new Uint8Array(view.buffer, view.byteOffset + i, Math.min(CHUNK, view.length - i))
    );
  }
  return buf;
}

// ../../../../wit-js-bindgen/examples/wasmos-embedder/src/embedder-callbacks-impl.mjs
var HOST_VT_U64 = 8;
var routers = /* @__PURE__ */ new Map();
function registerRouter(providerHandle, router) {
  routers.set(providerHandle >>> 0, router);
}
function clearRouters() {
  routers.clear();
}
function hostCall2(providerHandle, funcIdx, args) {
  const router = routers.get(providerHandle >>> 0);
  if (!router) {
    throw `no ProviderRouter registered for providerHandle=${providerHandle}`;
  }
  return router(funcIdx >>> 0, args instanceof Uint8Array ? args : new Uint8Array(args));
}
function encodeSingleU64Frame(value) {
  const buf = new Uint8Array(20);
  const dv = new DataView(buf.buffer);
  dv.setUint32(0, 20, true);
  dv.setUint32(4, 1, true);
  dv.setUint32(8, HOST_VT_U64, true);
  dv.setBigUint64(12, BigInt.asUintN(64, BigInt(value)), true);
  return buf;
}
function nowMonotonicNs() {
  return process.hrtime.bigint();
}
function readRandom(len) {
  const buf = new Uint8Array(len >>> 0);
  if (buf.length > 0) randomFillSync(buf);
  return buf;
}
var NODE_EMBEDDER_CALLBACKS_NOT_IMPLEMENTED_TAG = "NODE_EMBEDDER_CALLBACKS_NOT_IMPLEMENTED";

// ../../../../wit-js-bindgen/examples/wasmos-embedder/src/wasmcm-runtime-guest-loader.mjs
var HOST_OK = 0;
var HOST_ERR_INVALID2 = 2;
var GuestMemory = class {
  constructor(memory, realloc) {
    this.memory = memory;
    this.realloc = realloc;
  }
  view() {
    return new DataView(this.memory.buffer);
  }
  u8() {
    return new Uint8Array(this.memory.buffer);
  }
  readBytes(ptr, len) {
    return this.u8().slice(ptr, ptr + len);
  }
  readString(ptr, len) {
    if (len === 0) return "";
    return new TextDecoder("utf-8").decode(this.u8().subarray(ptr, ptr + len));
  }
  writeBytes(ptr, src) {
    this.u8().set(src, ptr);
  }
  writeString(str) {
    const bytes = new TextEncoder().encode(str);
    if (bytes.length === 0) return [0, 0];
    const ptr = this.realloc(0, 0, 1, bytes.length);
    this.writeBytes(ptr, bytes);
    return [ptr, bytes.length];
  }
  /** Allocate `len` bytes inside the guest and copy `src` in. Returns ptr. */
  copyIntoGuest(src, align = 1) {
    if (src.length === 0) return 0;
    const ptr = this.realloc(0, 0, align, src.length);
    this.writeBytes(ptr, src);
    return ptr;
  }
};
function writeErrorRecord(mem, recordPtr, tag, message, trapSubtag = 0) {
  let msgPtr = 0;
  let msgLen = 0;
  if (message && message.length > 0) {
    const [p, n] = mem.writeString(message);
    msgPtr = p;
    msgLen = n;
  }
  const dv = mem.view();
  dv.setUint32(recordPtr, tag >>> 0, true);
  dv.setUint32(recordPtr + 4, msgPtr, true);
  dv.setUint32(recordPtr + 8, msgLen, true);
  dv.setUint32(recordPtr + 12, trapSubtag >>> 0, true);
}
function writeOkDisc(mem, retPtr) {
  mem.view().setUint32(retPtr, 0, true);
}
function writeErrDisc(mem, retPtr, bodyOffset, err2) {
  mem.view().setUint32(retPtr, 1, true);
  const tag = err2 && typeof err2.tag === "number" ? err2.tag : HOST_ERR_INVALID2;
  const msg = err2 && err2.message ? String(err2.message) : String(err2 ?? "");
  const trapSub = err2 && typeof err2.trapSubtag === "number" ? err2.trapSubtag : 0;
  writeErrorRecord(mem, retPtr + bodyOffset, tag, msg, trapSub);
}
function writeResultU64(mem, retPtr, fn) {
  try {
    const value = fn();
    writeOkDisc(mem, retPtr);
    mem.view().setBigUint64(retPtr + 8, BigInt.asUintN(64, value), true);
  } catch (err2) {
    writeErrDisc(mem, retPtr, 8, err2);
  }
}
function writeResultUnit(mem, retPtr, fn) {
  try {
    fn();
    writeOkDisc(mem, retPtr);
  } catch (err2) {
    writeErrDisc(mem, retPtr, 4, err2);
  }
}
function writeResultListU8(mem, retPtr, fn) {
  try {
    const bytes = fn();
    writeOkDisc(mem, retPtr);
    const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
    const ptr = mem.copyIntoGuest(src, 1);
    const dv = mem.view();
    dv.setUint32(retPtr + 4, ptr, true);
    dv.setUint32(retPtr + 8, src.length, true);
  } catch (err2) {
    writeErrDisc(mem, retPtr, 4, err2);
  }
}
function writeResultListU8OrString(mem, retPtr, fn) {
  try {
    const bytes = fn();
    const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
    const ptr = mem.copyIntoGuest(src, 1);
    const dv = mem.view();
    dv.setUint32(retPtr, 0, true);
    dv.setUint32(retPtr + 4, ptr, true);
    dv.setUint32(retPtr + 8, src.length, true);
  } catch (err2) {
    const msg = err2 && err2.message ? String(err2.message) : String(err2 ?? "");
    const [ptr, len] = mem.writeString(msg);
    const dv = mem.view();
    dv.setUint32(retPtr, 1, true);
    dv.setUint32(retPtr + 4, ptr, true);
    dv.setUint32(retPtr + 8, len, true);
  }
}
function makeResourceTable() {
  const slots = [null];
  const free = [];
  return {
    newHandle(rep) {
      if (free.length > 0) {
        const slot2 = free.pop();
        slots[slot2] = rep;
        return slot2;
      }
      const slot = slots.length;
      slots.push(rep);
      return slot;
    },
    drop(handle) {
      if (handle < 1 || handle >= slots.length) return;
      if (slots[handle] === null) return;
      slots[handle] = null;
      free.push(handle);
    }
  };
}
async function bootRuntimeGuest(rawBytes) {
  const module = await WebAssembly.compile(rawBytes);
  const hostProviderTable = makeResourceTable();
  const runtimeInstanceTable = makeResourceTable();
  const decl = WebAssembly.Module.imports(module);
  const need = /* @__PURE__ */ new Map();
  for (const imp of decl) {
    if (!need.has(imp.module)) need.set(imp.module, /* @__PURE__ */ new Set());
    need.get(imp.module).add(imp.name);
  }
  let mem = null;
  const transport = {
    // host-engine-capabilities: func() -> u64 (no ret area; scalar)
    "host-engine-capabilities": () => hostEngineCapabilities(),
    // host-module-imports-count: func(mh: u64) -> u32
    "host-module-imports-count": (mh) => hostModuleImportsCount(mh) >>> 0,
    // host-module-exports-count: func(mh: u64) -> u32
    "host-module-exports-count": (mh) => hostModuleExportsCount(mh) >>> 0,
    // host-module-import-at: func(mh: u64, index: u32) -> list<u8>
    // wire: (i64 mh, i32 idx, i32 ret_ptr) — ret area 8B (ptr+len)
    "host-module-import-at": (mh, index, retPtr) => {
      const bytes = hostModuleImportAt(mh, index >>> 0);
      const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
      const ptr = mem.copyIntoGuest(src, 1);
      const dv = mem.view();
      dv.setUint32(retPtr, ptr, true);
      dv.setUint32(retPtr + 4, src.length, true);
    },
    // host-module-export-at: same shape
    "host-module-export-at": (mh, index, retPtr) => {
      const bytes = hostModuleExportAt(mh, index >>> 0);
      const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
      const ptr = mem.copyIntoGuest(src, 1);
      const dv = mem.view();
      dv.setUint32(retPtr, ptr, true);
      dv.setUint32(retPtr + 4, src.length, true);
    },
    // host-compile: func(bytes: list<u8>) -> result<u64, error>
    // wire: (i32 bytes_ptr, i32 bytes_len, i32 ret_ptr) — ret 24B
    "host-compile": (bytesPtr, bytesLen, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const bytes = mem.readBytes(bytesPtr, bytesLen >>> 0);
        return hostCompile(bytes);
      });
    },
    // host-instantiate: func(mh: u64) -> result<u64, error>
    // wire: (i64 mh, i32 ret_ptr) — ret 24B
    "host-instantiate": (mh, retPtr) => {
      writeResultU64(mem, retPtr, () => hostInstantiate(mh));
    },
    // host-instantiate-with-imports:
    //   func(mh: u64, frame: list<u8>) -> result<u64, error>
    // wire: (i64 mh, i32 frame_ptr, i32 frame_len, i32 ret_ptr) — ret 24B
    "host-instantiate-with-imports": (mh, framePtr, frameLen, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const frame = mem.readBytes(framePtr, frameLen >>> 0);
        return hostInstantiateWithImports(mh, frame);
      });
    },
    // host-instance-export-func: func(ih: u64, name: string) -> result<u64, error>
    // wire: (i64 ih, i32 name_ptr, i32 name_len, i32 ret_ptr) — ret 24B
    "host-instance-export-func": (ih, namePtr, nameLen, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const name = mem.readString(namePtr, nameLen >>> 0);
        return hostInstanceExportFunc(ih, name);
      });
    },
    "host-instance-export-memory": (ih, namePtr, nameLen, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const name = mem.readString(namePtr, nameLen >>> 0);
        return hostInstanceExportMemory(ih, name);
      });
    },
    "host-instance-export-table": (ih, namePtr, nameLen, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const name = mem.readString(namePtr, nameLen >>> 0);
        return hostInstanceExportTable(ih, name);
      });
    },
    "host-instance-export-global": (ih, namePtr, nameLen, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const name = mem.readString(namePtr, nameLen >>> 0);
        return hostInstanceExportGlobal(ih, name);
      });
    },
    // host-func-type-of: func(fh: u64) -> list<u8>
    // wire: (i64 fh, i32 ret_ptr) — ret area 8B (ptr+len)
    "host-func-type-of": (fh, retPtr) => {
      const bytes = hostFuncTypeOf(fh);
      const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
      const ptr = mem.copyIntoGuest(src, 1);
      const dv = mem.view();
      dv.setUint32(retPtr, ptr, true);
      dv.setUint32(retPtr + 4, src.length, true);
    },
    // host-func-type-size: func(fh: u64) -> u32
    "host-func-type-size": (fh) => hostFuncTypeSize(fh) >>> 0,
    // host-call: func(fh: u64, args: list<u8>) -> result<list<u8>, error>
    // wire: (i64 fh, i32 args_ptr, i32 args_len, i32 ret_ptr) — ret 20B
    "host-call": (fh, argsPtr, argsLen, retPtr) => {
      writeResultListU8(mem, retPtr, () => {
        const args = mem.readBytes(argsPtr, argsLen >>> 0);
        return hostCall(fh, args);
      });
    },
    // host-create-host-func: func(cb: u64, ty: list<u8>) -> result<u64, error>
    // wire: (i64 cb, i32 ty_ptr, i32 ty_len, i32 ret_ptr) — ret 24B
    "host-create-host-func": (cbId, tyPtr, tyLen, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const ty = mem.readBytes(tyPtr, tyLen >>> 0);
        return hostCreateHostFunc(cbId, ty);
      });
    },
    // host-memory-type-of: func(mh: u64) -> list<u8>
    // wire: (i64 mh, i32 ret_ptr) — ret area 8B (ptr+len)
    "host-memory-type-of": (mh, retPtr) => {
      const bytes = hostMemoryTypeOf(mh);
      const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
      const ptr = mem.copyIntoGuest(src, 1);
      const dv = mem.view();
      dv.setUint32(retPtr, ptr, true);
      dv.setUint32(retPtr + 4, src.length, true);
    },
    "host-memory-size-pages": (mh) => hostMemorySizePages(mh),
    "host-memory-grow": (mh, deltaPages, retPtr) => {
      writeResultU64(mem, retPtr, () => hostMemoryGrow(mh, deltaPages));
    },
    // host-memory-read: func(mh: u64, offset: u64, length: u64) -> result<list<u8>, error>
    // wire: (i64 mh, i64 offset, i64 length, i32 ret_ptr) — ret 20B
    "host-memory-read": (mh, offset, length, retPtr) => {
      writeResultListU8(mem, retPtr, () => {
        return hostMemoryRead(mh, offset, length);
      });
    },
    // host-memory-write: func(mh: u64, offset: u64, src: list<u8>) -> result<_, error>
    // wire: (i64 mh, i64 offset, i32 src_ptr, i32 src_len, i32 ret_ptr) — ret 20B
    "host-memory-write": (mh, offset, srcPtr, srcLen, retPtr) => {
      writeResultUnit(mem, retPtr, () => {
        const bytes = mem.readBytes(srcPtr, srcLen >>> 0);
        return hostMemoryWrite(mh, offset, bytes);
      });
    },
    // Scalar memory read/write helpers. Each returns the raw scalar
    // or writes result<_, error> at ret_ptr, per the WIT signature.
    // For read: `func(mh: u64, offset: u64) -> result<uN, error>`;
    // for write: `func(mh: u64, offset: u64, v: uN) -> result<_, error>`.
    "host-memory-read-u8": (mh, offset, retPtr) => {
      writeResultU64(mem, retPtr, () => BigInt(hostMemoryReadU8(mh, offset)));
    },
    "host-memory-read-u16": (mh, offset, retPtr) => {
      writeResultU64(mem, retPtr, () => BigInt(hostMemoryReadU16(mh, offset)));
    },
    "host-memory-read-u32": (mh, offset, retPtr) => {
      writeResultU64(mem, retPtr, () => BigInt(hostMemoryReadU32(mh, offset)));
    },
    "host-memory-read-u64": (mh, offset, retPtr) => {
      writeResultU64(mem, retPtr, () => hostMemoryReadU64(mh, offset));
    },
    "host-memory-read-f32": (mh, offset, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const v = hostMemoryReadF32(mh, offset);
        const ab = new ArrayBuffer(4);
        new DataView(ab).setFloat32(0, v, true);
        return BigInt(new DataView(ab).getUint32(0, true));
      });
    },
    "host-memory-read-f64": (mh, offset, retPtr) => {
      writeResultU64(mem, retPtr, () => {
        const v = hostMemoryReadF64(mh, offset);
        const ab = new ArrayBuffer(8);
        new DataView(ab).setFloat64(0, v, true);
        return new DataView(ab).getBigUint64(0, true);
      });
    },
    "host-memory-write-u8": (mh, offset, v, retPtr) => {
      writeResultUnit(mem, retPtr, () => hostMemoryWriteU8(mh, offset, v & 255));
    },
    "host-memory-write-u16": (mh, offset, v, retPtr) => {
      writeResultUnit(mem, retPtr, () => hostMemoryWriteU16(mh, offset, v & 65535));
    },
    "host-memory-write-u32": (mh, offset, v, retPtr) => {
      writeResultUnit(mem, retPtr, () => hostMemoryWriteU32(mh, offset, v >>> 0));
    },
    "host-memory-write-u64": (mh, offset, v, retPtr) => {
      writeResultUnit(mem, retPtr, () => hostMemoryWriteU64(mh, offset, v));
    },
    "host-memory-write-f32": (mh, offset, vBits, retPtr) => {
      writeResultUnit(mem, retPtr, () => {
        const ab = new ArrayBuffer(4);
        new DataView(ab).setUint32(0, vBits >>> 0, true);
        hostMemoryWriteF32(mh, offset, new DataView(ab).getFloat32(0, true));
      });
    },
    "host-memory-write-f64": (mh, offset, vBits, retPtr) => {
      writeResultUnit(mem, retPtr, () => {
        const ab = new ArrayBuffer(8);
        new DataView(ab).setBigUint64(0, BigInt.asUintN(64, vBits), true);
        hostMemoryWriteF64(mh, offset, new DataView(ab).getFloat64(0, true));
      });
    },
    // Tables + globals — same shape as memory scalars.
    "host-table-type-of": (th, retPtr) => {
      const bytes = hostTableTypeOf(th);
      const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
      const ptr = mem.copyIntoGuest(src, 1);
      const dv = mem.view();
      dv.setUint32(retPtr, ptr, true);
      dv.setUint32(retPtr + 4, src.length, true);
    },
    "host-table-size": (th) => hostTableSize(th) >>> 0,
    "host-table-grow": (th, delta, initTag, initLo, initHi, retPtr) => {
      writeResultU64(mem, retPtr, () => BigInt(hostTableGrow(th, delta, initTag, initLo, initHi)));
    },
    "host-table-get": (th, index, retPtr) => {
      writeResultListU8(mem, retPtr, () => hostTableGet(th, index));
    },
    "host-table-set": (th, index, valTag, valLo, valHi, retPtr) => {
      writeResultUnit(mem, retPtr, () => hostTableSet(th, index, valTag, valLo, valHi));
    },
    "host-global-type-of": (gh) => hostGlobalTypeOf(gh),
    "host-global-get": (gh, retPtr) => {
      const bytes = hostGlobalGet(gh);
      const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
      const ptr = mem.copyIntoGuest(src, 1);
      const dv = mem.view();
      dv.setUint32(retPtr, ptr, true);
      dv.setUint32(retPtr + 4, src.length, true);
    },
    "host-global-set": (gh, valTag, valLo, valHi, retPtr) => {
      writeResultUnit(mem, retPtr, () => hostGlobalSet(gh, valTag, valLo, valHi));
    },
    // Release primitives — each returns result<_, error> (20B).
    "host-release-module": (h, retPtr) => writeResultUnit(mem, retPtr, () => hostReleaseModule(h)),
    "host-release-instance": (h, retPtr) => writeResultUnit(mem, retPtr, () => hostReleaseInstance(h)),
    "host-release-func": (h, retPtr) => writeResultUnit(mem, retPtr, () => hostReleaseFunc(h)),
    "host-release-memory": (h, retPtr) => writeResultUnit(mem, retPtr, () => hostReleaseMemory(h)),
    "host-release-table": (h, retPtr) => writeResultUnit(mem, retPtr, () => hostReleaseTable(h)),
    "host-release-global": (h, retPtr) => writeResultUnit(mem, retPtr, () => hostReleaseGlobal(h))
  };
  const embedderCallbacks = {
    // host-call: func(provider: u32, func: u32, args: list<u8>)
    //   -> result<list<u8>, string>
    // wire: (i32 provider, i32 func, i32 args_ptr, i32 args_len, i32 ret_ptr) — 12B ret
    "host-call": (providerHandle, funcIdx, argsPtr, argsLen, retPtr) => {
      writeResultListU8OrString(mem, retPtr, () => {
        const argBytes = mem.readBytes(argsPtr, argsLen >>> 0);
        return hostCall2(providerHandle >>> 0, funcIdx >>> 0, argBytes);
      });
    }
  };
  function pickDeclared(moduleName, table) {
    const declared = need.get(moduleName);
    if (!declared) return {};
    const out = {};
    for (const key of declared) {
      if (!(key in table)) {
        throw new Error(
          `wasmcm-runtime-guest-loader: module declares ${moduleName}::${key} which is not implemented by transport/embedder-callbacks bindings`
        );
      }
      out[key] = table[key];
    }
    return out;
  }
  const importsObject = {
    "wasmos:host/transport@0.1.0": pickDeclared("wasmos:host/transport@0.1.0", transport),
    "wasmos:host/embedder-callbacks@0.1.0": pickDeclared(
      "wasmos:host/embedder-callbacks@0.1.0",
      embedderCallbacks
    ),
    // wit-bindgen resource-lifecycle stubs for the guest's exported
    // WIT resources (host-provider, runtime-instance). Never invoked
    // on the raw-C-ABI path this loader drives, but they must link.
    "[export]wasmos:host/embedder-api@0.1.0": {
      "[resource-new]host-provider": (rep) => hostProviderTable.newHandle(rep >>> 0),
      "[resource-drop]host-provider": (handle) => hostProviderTable.drop(handle >>> 0),
      "[resource-new]runtime-instance": (rep) => runtimeInstanceTable.newHandle(rep >>> 0),
      "[resource-drop]runtime-instance": (handle) => runtimeInstanceTable.drop(handle >>> 0)
    }
  };
  const instance = new WebAssembly.Instance(module, importsObject);
  const ex = instance.exports;
  const memory = ex.memory;
  if (!(memory instanceof WebAssembly.Memory)) {
    throw new Error("wasmcm-runtime-guest-loader: guest did not export `memory`");
  }
  const realloc = ex.cabi_realloc;
  if (typeof realloc !== "function") {
    throw new Error("wasmcm-runtime-guest-loader: guest did not export `cabi_realloc`");
  }
  mem = new GuestMemory(memory, realloc);
  const dispatchHostFunc = typeof ex.wasmcm_dispatch_host_func === "function" ? ex.wasmcm_dispatch_host_func : null;
  setGuestMemory(memory, realloc, dispatchHostFunc);
  const dispatchCallbackName = "wasmos:host/embedder-api@0.1.0#dispatch-host-callback";
  const dispatchCallbackPostName = "cabi_post_wasmos:host/embedder-api@0.1.0#dispatch-host-callback";
  if (typeof ex[dispatchCallbackName] === "function") {
    const rawFn = ex[dispatchCallbackName];
    const postFn = typeof ex[dispatchCallbackPostName] === "function" ? ex[dispatchCallbackPostName] : null;
    registerDispatchHostCallback((callbackId, argsFrame) => {
      const argsPtr = argsFrame.length === 0 ? 0 : mem.copyIntoGuest(argsFrame, 4);
      const retPtr = rawFn(
        BigInt.asUintN(64, callbackId),
        argsPtr,
        argsFrame.length
      ) >>> 0;
      try {
        const dv = new DataView(memory.buffer);
        const disc = dv.getUint32(retPtr, true);
        if (disc === 0) {
          const listPtr = dv.getUint32(retPtr + 4, true);
          const listLen = dv.getUint32(retPtr + 8, true);
          return new Uint8Array(memory.buffer, listPtr, listLen).slice();
        }
        const codeIdx = dv.getUint8(retPtr + 4);
        const msgPtr = dv.getUint32(retPtr + 8, true);
        const msgLen = dv.getUint32(retPtr + 12, true);
        const message = msgLen === 0 ? "" : new TextDecoder("utf-8").decode(
          new Uint8Array(memory.buffer, msgPtr, msgLen)
        );
        const wrapped = new Error(message || `dispatch-host-callback code=${codeIdx}`);
        wrapped.payload = { code: `enum#${codeIdx}`, message };
        throw wrapped;
      } finally {
        if (postFn && retPtr !== 0) postFn(retPtr);
      }
    });
  }
  return {
    module,
    instance,
    memory,
    ex,
    driver: new RuntimeGuestDriver(ex, mem)
  };
}
var RuntimeGuestError = class extends Error {
  constructor(site, tag, message, trapSubtag = 0) {
    super(`${site}: guest err tag=${tag} trap=${trapSubtag}${message ? ` msg=${message}` : ""}`);
    this.name = "RuntimeGuestError";
    this.site = site;
    this.tag = tag;
    this.rawMessage = message;
    this.trapSubtag = trapSubtag;
  }
};
var RuntimeGuestDriver = class {
  constructor(ex, mem) {
    const need = [
      "wasmcm_alloc",
      "wasmcm_free",
      "wasmcm_parse_v2",
      "wasmcm_register_host_provider",
      "wasmcm_instantiate_with_imports_v2",
      "wasmcm_call_export_v2",
      "memory"
    ];
    for (const n of need) {
      if (typeof ex[n] === "undefined") {
        throw new Error(`RuntimeGuestDriver: guest missing raw export ${n}`);
      }
    }
    this.ex = ex;
    this.mem = mem;
  }
  alloc(size, align = 4) {
    if (size === 0) return 0;
    return this.ex.wasmcm_alloc(size >>> 0, align >>> 0) >>> 0;
  }
  free(ptr, size) {
    if (ptr === 0 || size === 0) return;
    this.ex.wasmcm_free(ptr >>> 0, size >>> 0);
  }
  #checkErr(errPtr, site) {
    const dv = new DataView(this.mem.memory.buffer);
    const tag = dv.getUint32(errPtr, true);
    if (tag === HOST_OK) return;
    const msgLen = dv.getUint32(errPtr + 4, true);
    const msgPtr = dv.getUint32(errPtr + 8, true);
    const trapSub = dv.getUint32(errPtr + 12, true);
    let message = "";
    if (msgLen > 0 && msgPtr !== 0) {
      message = new TextDecoder("utf-8").decode(
        new Uint8Array(this.mem.memory.buffer, msgPtr, msgLen)
      );
      this.free(msgPtr, msgLen);
    }
    throw new RuntimeGuestError(site, tag, message, trapSub);
  }
  parseComponent(bytes) {
    const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    const bytesPtr = this.alloc(Math.max(src.length, 1), 1);
    const errPtr = this.alloc(16, 4);
    try {
      new Uint8Array(this.mem.memory.buffer, bytesPtr, src.length).set(src);
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      const handle = this.ex.wasmcm_parse_v2(bytesPtr, src.length, errPtr) >>> 0;
      if (handle === 0) this.#checkErr(errPtr, "wasmcm_parse_v2");
      return handle;
    } finally {
      this.free(errPtr, 16);
      this.free(bytesPtr, src.length);
    }
  }
  registerHostProvider(interfaceName, numFuncs) {
    const nameBytes = new TextEncoder().encode(interfaceName);
    const namePtr = this.alloc(Math.max(nameBytes.length, 1), 1);
    const errPtr = this.alloc(16, 4);
    try {
      new Uint8Array(this.mem.memory.buffer, namePtr, nameBytes.length).set(nameBytes);
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      const handle = this.ex.wasmcm_register_host_provider(
        namePtr,
        nameBytes.length,
        numFuncs >>> 0,
        errPtr
      ) >>> 0;
      if (handle === 0) this.#checkErr(errPtr, "wasmcm_register_host_provider");
      return handle;
    } finally {
      this.free(errPtr, 16);
      this.free(namePtr, nameBytes.length);
    }
  }
  /**
   * Drive wasmcm_instantiate_with_imports_v2.
   *
   * @param {number} componentHandle
   * @param {Array<{interfaceName: string, providerHandle: number}>} imports
   */
  instantiateWithImports(componentHandle, imports) {
    if (imports.length === 0) {
      const errPtr2 = this.alloc(16, 4);
      try {
        new Uint8Array(this.mem.memory.buffer, errPtr2, 16).fill(0);
        const h = this.ex.wasmcm_instantiate_with_imports_v2(
          componentHandle >>> 0,
          0,
          0,
          errPtr2
        ) >>> 0;
        if (h === 0) this.#checkErr(errPtr2, "wasmcm_instantiate_with_imports_v2");
        return h;
      } finally {
        this.free(errPtr2, 16);
      }
    }
    const namesAllocated = [];
    const frameLen = 4 + 12 * imports.length;
    const framePtr = this.alloc(frameLen, 4);
    const errPtr = this.alloc(16, 4);
    try {
      const dv = new DataView(this.mem.memory.buffer);
      dv.setUint32(framePtr, imports.length, true);
      for (let i = 0; i < imports.length; i++) {
        const { interfaceName, providerHandle } = imports[i];
        const nameBytes = new TextEncoder().encode(interfaceName);
        const np = this.alloc(Math.max(nameBytes.length, 1), 1);
        namesAllocated.push([np, nameBytes.length]);
        new Uint8Array(this.mem.memory.buffer, np, nameBytes.length).set(nameBytes);
        const rowBase = framePtr + 4 + i * 12;
        const dv2 = new DataView(this.mem.memory.buffer);
        dv2.setUint32(rowBase, np, true);
        dv2.setUint32(rowBase + 4, nameBytes.length, true);
        dv2.setUint32(rowBase + 8, providerHandle >>> 0, true);
      }
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      const h = this.ex.wasmcm_instantiate_with_imports_v2(
        componentHandle >>> 0,
        framePtr,
        frameLen,
        errPtr
      ) >>> 0;
      if (h === 0) this.#checkErr(errPtr, "wasmcm_instantiate_with_imports_v2");
      return h;
    } finally {
      this.free(errPtr, 16);
      for (let j = namesAllocated.length - 1; j >= 0; j--) {
        const [np, nl] = namesAllocated[j];
        this.free(np, nl);
      }
      this.free(framePtr, frameLen);
    }
  }
  /**
   * Drive wasmcm_call_export_v2.
   *
   * @returns {Uint8Array} the raw result frame bytes (or empty)
   */
  callExport(instanceHandle, name, argFrame) {
    const args = argFrame instanceof Uint8Array ? argFrame : new Uint8Array(argFrame ?? 0);
    const nameBytes = new TextEncoder().encode(name);
    const namePtr = this.alloc(Math.max(nameBytes.length, 1), 1);
    const argsPtr = args.length > 0 ? this.alloc(args.length, 4) : 0;
    const errPtr = this.alloc(16, 4);
    try {
      new Uint8Array(this.mem.memory.buffer, namePtr, nameBytes.length).set(nameBytes);
      if (argsPtr !== 0) {
        new Uint8Array(this.mem.memory.buffer, argsPtr, args.length).set(args);
      }
      new Uint8Array(this.mem.memory.buffer, errPtr, 16).fill(0);
      const resultPtr = this.ex.wasmcm_call_export_v2(
        instanceHandle >>> 0,
        namePtr,
        nameBytes.length,
        argsPtr,
        args.length,
        errPtr
      ) >>> 0;
      this.#checkErr(errPtr, "wasmcm_call_export_v2");
      if (resultPtr === 0) return new Uint8Array(0);
      const dv = new DataView(this.mem.memory.buffer);
      const totalBytes = dv.getUint32(resultPtr, true);
      const out = new Uint8Array(this.mem.memory.buffer, resultPtr, totalBytes).slice();
      this.free(resultPtr, totalBytes);
      return out;
    } finally {
      this.free(errPtr, 16);
      if (argsPtr !== 0) this.free(argsPtr, args.length);
      this.free(namePtr, nameBytes.length);
    }
  }
};

// ../../../../wasmos-host-js/dist/chunk-LAT5ZY6A.js
var CTRL_SLOTS = 8;
var DATA_OFFSET = CTRL_SLOTS * 4;
var DEFAULT_BUFFER_BYTES = 4 * 1024 * 1024;
var MIN_BUFFER_BYTES = DATA_OFFSET + 64;
var _enc = new TextEncoder();
var _dec = new TextDecoder();
var WS_CTRL_SLOTS = 8;
var WS_DATA_OFFSET = WS_CTRL_SLOTS * 4;
var WS_DEFAULT_BUFFER_BYTES = 4 * 1024 * 1024;
var WS_MIN_BUFFER_BYTES = WS_DATA_OFFSET + 64;
var _enc2 = new TextEncoder();
var _dec2 = new TextDecoder();

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-W4CC5KGW.js
init_chunk_5O3ZERYC();
init_chunk_NBJ2R7AA();
init_chunk_4QVLOAOI();
init_chunk_VNOFCOGG();

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/chunk-F25NEBH7.js
init_chunk_4QVLOAOI();
init_chunk_VNOFCOGG();
var COMPONENT_MAGIC = new Uint8Array([0, 97, 115, 109]);
var COMPONENT_VERSION = new Uint8Array([13, 0, 1, 0]);
var ResourceTable = class {
  entries = /* @__PURE__ */ new Map();
  nextHandle = 1;
  freeHandles = [];
  stats = {
    totalAllocated: 0,
    activeCount: 0,
    byType: {},
    peakCount: 0
  };
  /**
   * Allocate a new handle for a resource
   */
  allocate(type, value, metadata) {
    let handle;
    if (this.freeHandles.length > 0) {
      handle = this.freeHandles.pop();
    } else {
      handle = this.nextHandle++;
    }
    const entry = {
      type,
      value,
      createdAt: Date.now(),
      closed: false
    };
    if (metadata !== void 0) {
      entry.metadata = metadata;
    }
    this.entries.set(handle, entry);
    this.stats.totalAllocated++;
    this.stats.activeCount++;
    this.stats.byType[type] = (this.stats.byType[type] ?? 0) + 1;
    if (this.stats.activeCount > this.stats.peakCount) {
      this.stats.peakCount = this.stats.activeCount;
    }
    return handle;
  }
  /**
   * Get a resource by handle
   *
   * @throws WasiError if handle is invalid or resource is closed
   */
  get(handle, expectedType) {
    const entry = this.entries.get(handle);
    if (!entry) {
      throw new WasiError(7, `Invalid handle: ${handle}`);
    }
    if (entry.closed) {
      throw new WasiError(7, `Handle already closed: ${handle}`);
    }
    if (expectedType && entry.type !== expectedType) {
      throw new WasiError(
        7,
        `Handle type mismatch: expected ${expectedType}, got ${entry.type}`
      );
    }
    return entry.value;
  }
  /**
   * Try to get a resource by handle
   *
   * Returns undefined if handle is invalid or resource is closed
   */
  tryGet(handle, expectedType) {
    try {
      return this.get(handle, expectedType);
    } catch {
      return void 0;
    }
  }
  /**
   * Get the entry for a handle
   */
  getEntry(handle) {
    return this.entries.get(handle);
  }
  /**
   * Check if a handle is valid and not closed
   */
  isValid(handle, expectedType) {
    const entry = this.entries.get(handle);
    if (!entry || entry.closed) {
      return false;
    }
    if (expectedType && entry.type !== expectedType) {
      return false;
    }
    return true;
  }
  /**
   * Get the type of a handle
   */
  getType(handle) {
    return this.entries.get(handle)?.type;
  }
  /**
   * Close a resource handle
   *
   * After closing, the handle is marked as invalid and will be recycled.
   * Closing an already-closed handle is safe (no-op).
   *
   * @returns true if the resource was closed, false if already closed
   */
  close(handle) {
    const entry = this.entries.get(handle);
    if (!entry) {
      return false;
    }
    if (entry.closed) {
      return false;
    }
    entry.closed = true;
    this.stats.activeCount--;
    this.stats.byType[entry.type] = (this.stats.byType[entry.type] ?? 1) - 1;
    this.freeHandles.push(handle);
    return true;
  }
  /**
   * Close a resource and call its cleanup function
   */
  async closeWithCleanup(handle, cleanup) {
    const entry = this.entries.get(handle);
    if (!entry || entry.closed) {
      return false;
    }
    try {
      await cleanup(entry.value);
    } finally {
      this.close(handle);
    }
    return true;
  }
  /**
   * Update the value of a resource
   */
  update(handle, value) {
    const entry = this.entries.get(handle);
    if (!entry) {
      throw new WasiError(7, `Invalid handle: ${handle}`);
    }
    if (entry.closed) {
      throw new WasiError(7, `Handle already closed: ${handle}`);
    }
    entry.value = value;
  }
  /**
   * Update metadata for a resource
   */
  updateMetadata(handle, metadata) {
    const entry = this.entries.get(handle);
    if (!entry) {
      throw new WasiError(7, `Invalid handle: ${handle}`);
    }
    entry.metadata = { ...entry.metadata, ...metadata };
  }
  /**
   * Set the parent handle for a resource
   */
  setParent(handle, parent) {
    const entry = this.entries.get(handle);
    if (!entry) {
      throw new WasiError(7, `Invalid handle: ${handle}`);
    }
    entry.parent = parent;
  }
  /**
   * Get all handles of a specific type
   */
  getHandlesByType(type) {
    const handles = [];
    for (const [handle, entry] of this.entries) {
      if (entry.type === type && !entry.closed) {
        handles.push(handle);
      }
    }
    return handles;
  }
  /**
   * Get all child handles of a parent
   */
  getChildren(parent) {
    const children = [];
    for (const [handle, entry] of this.entries) {
      if (entry.parent === parent && !entry.closed) {
        children.push(handle);
      }
    }
    return children;
  }
  /**
   * Close all child handles of a parent
   */
  closeChildren(parent) {
    const children = this.getChildren(parent);
    for (const child of children) {
      this.close(child);
    }
  }
  /**
   * Get statistics about the resource table
   */
  getStats() {
    return { ...this.stats };
  }
  /**
   * Get all active handles (for debugging)
   */
  getActiveHandles() {
    const active = [];
    for (const [handle, entry] of this.entries) {
      if (!entry.closed) {
        active.push({
          handle,
          type: entry.type,
          createdAt: entry.createdAt
        });
      }
    }
    return active;
  }
  /**
   * Close all resources
   */
  closeAll() {
    for (const handle of this.entries.keys()) {
      this.close(handle);
    }
  }
  /**
   * Clear the table completely (for testing)
   */
  clear() {
    this.entries.clear();
    this.freeHandles = [];
    this.nextHandle = 1;
    this.stats = {
      totalAllocated: 0,
      activeCount: 0,
      byType: {},
      peakCount: 0
    };
  }
};
var globalResourceTable = new ResourceTable();
var DEFAULT_LATENCY_BUCKETS = [0.1, 0.5, 1, 2.5, 5, 10, 25, 50, 100, 250, 500, 1e3, 2500, 5e3, 1e4];
var SimpleCounter = class {
  value = 0;
  inc(amount = 1) {
    this.value += amount;
  }
  reset() {
    this.value = 0;
  }
};
var SimpleGauge = class {
  value = 0;
  set(value) {
    this.value = value;
  }
  inc(amount = 1) {
    this.value += amount;
  }
  dec(amount = 1) {
    this.value -= amount;
  }
};
var SimpleHistogram = class {
  count = 0;
  sum = 0;
  buckets;
  values = [];
  maxValues = 1e4;
  constructor(bucketBoundaries = DEFAULT_LATENCY_BUCKETS) {
    this.buckets = bucketBoundaries.map((le) => ({ le, count: 0 }));
    this.buckets.push({ le: Infinity, count: 0 });
  }
  observe(value) {
    this.count++;
    this.sum += value;
    for (const bucket of this.buckets) {
      if (value <= bucket.le) {
        bucket.count++;
      }
    }
    this.values.push(value);
    if (this.values.length > this.maxValues) {
      this.values.shift();
    }
  }
  percentile(p) {
    if (this.values.length === 0) return 0;
    const first = this.values[0];
    const last = this.values[this.values.length - 1];
    if (first === void 0 || last === void 0) return 0;
    if (p <= 0) return first;
    if (p >= 100) return last;
    const sorted = [...this.values].sort((a, b) => a - b);
    const index = Math.ceil(p / 100 * sorted.length) - 1;
    return sorted[Math.max(0, index)] ?? 0;
  }
  reset() {
    this.count = 0;
    this.sum = 0;
    this.values = [];
    for (const bucket of this.buckets) {
      bucket.count = 0;
    }
  }
};
var InMemoryMetricsCollector = class {
  counters = /* @__PURE__ */ new Map();
  gauges = /* @__PURE__ */ new Map();
  histograms = /* @__PURE__ */ new Map();
  makeKey(name, labels) {
    if (!labels || Object.keys(labels).length === 0) {
      return name;
    }
    const labelStr = Object.entries(labels).sort(([a], [b]) => a.localeCompare(b)).map(([k, v]) => `${k}="${v}"`).join(",");
    return `${name}{${labelStr}}`;
  }
  counter(name, labels) {
    const key = this.makeKey(name, labels);
    let counter = this.counters.get(key);
    if (!counter) {
      counter = new SimpleCounter();
      this.counters.set(key, counter);
    }
    return counter;
  }
  gauge(name, labels) {
    const key = this.makeKey(name, labels);
    let gauge = this.gauges.get(key);
    if (!gauge) {
      gauge = new SimpleGauge();
      this.gauges.set(key, gauge);
    }
    return gauge;
  }
  histogram(name, buckets, labels) {
    const key = this.makeKey(name, labels);
    let histogram = this.histograms.get(key);
    if (!histogram) {
      histogram = new SimpleHistogram(buckets);
      this.histograms.set(key, histogram);
    }
    return histogram;
  }
  snapshot() {
    const metrics = [];
    for (const [key, counter] of this.counters) {
      const { name, labels } = this.parseKey(key);
      metrics.push({
        name,
        type: "counter",
        labels,
        value: counter.value
      });
    }
    for (const [key, gauge] of this.gauges) {
      const { name, labels } = this.parseKey(key);
      metrics.push({
        name,
        type: "gauge",
        labels,
        value: gauge.value
      });
    }
    for (const [key, histogram] of this.histograms) {
      const { name, labels } = this.parseKey(key);
      metrics.push({
        name,
        type: "histogram",
        labels,
        count: histogram.count,
        sum: histogram.sum,
        buckets: histogram.buckets
      });
    }
    return {
      timestamp: Date.now(),
      metrics
    };
  }
  reset() {
    for (const counter of this.counters.values()) {
      counter.reset();
    }
    for (const gauge of this.gauges.values()) {
      gauge.set(0);
    }
    for (const histogram of this.histograms.values()) {
      histogram.reset();
    }
  }
  parseKey(key) {
    const match = key.match(/^([^{]+)(?:\{(.+)\})?$/);
    if (!match) {
      return { name: key, labels: {} };
    }
    const name = match[1] ?? key;
    const labels = {};
    if (match[2]) {
      const labelPairs = match[2].split(",");
      for (const pair of labelPairs) {
        const [k, v] = pair.split("=");
        if (k && v) {
          labels[k] = v.replace(/"/g, "");
        }
      }
    }
    return { name, labels };
  }
};
var globalMetricsCollector = new InMemoryMetricsCollector();

// ../../../../wasmos-host-js/node_modules/@tegmentum/wasi-polyfill/dist/wasip2/index.js
init_chunk_5O3ZERYC();
init_chunk_NBJ2R7AA();
init_chunk_TV36OMBX();
init_chunk_4QVLOAOI();
init_chunk_VNOFCOGG();
init_chunk_PZ5AY32C();

// ../../../../wasmos-host-js/dist/chunk-ZZDPSDAM.js
init_random();
init_clocks();
init_io();
var _enc3 = new TextEncoder();
var _dec3 = new TextDecoder();
function committed(previous) {
  return { tag: "committed", val: { previous } };
}
function rejected(reason) {
  return { tag: "rejected", val: { reason } };
}
var uncertain = { tag: "uncertain" };
function unknownNamespaceError(name) {
  return { tag: "unknown-namespace", val: name };
}
function internalError(message) {
  return { tag: "internal", val: message };
}
var KvProtocol = class {
  namespaces = /* @__PURE__ */ new Map();
  journal = /* @__PURE__ */ new Map();
  opOrder = [];
  armedFailure;
  /**
   * Declare a namespace. Idempotent — redeclaring is a no-op
   * (matches the WIT contract).
   */
  createNamespace(namespace) {
    if (!this.namespaces.has(namespace)) {
      this.namespaces.set(namespace, /* @__PURE__ */ new Map());
    }
    return { tag: "ok" };
  }
  /**
   * Read `key` from `namespace`. The `operationId` is journalled so
   * a replay returns the same recorded outcome; reads are journalled
   * so a caller can reconcile a `get` whose response was lost.
   * `idempotencyKey` is opaque metadata echoed into the journal for
   * profile-layer bookkeeping (currently unused by the primitive).
   */
  get(namespace, key, operationId, idempotencyKey) {
    return this.applyMutation(namespace, operationId, () => {
      const bucket = this.namespaces.get(namespace);
      const value = bucket.get(key);
      return committed(value === void 0 ? void 0 : copyBytes(value));
    });
  }
  /**
   * Write `value` at `key` in `namespace`. Returns the previous
   * value under `committed.previous` (or `undefined` if the key was
   * unset). Value bytes are copied on ingress so the caller can
   * reuse / mutate their buffer freely.
   */
  put(namespace, key, value, operationId, idempotencyKey) {
    return this.applyMutation(namespace, operationId, () => {
      const bucket = this.namespaces.get(namespace);
      const prior = bucket.get(key);
      bucket.set(key, copyBytes(value));
      return committed(prior === void 0 ? void 0 : copyBytes(prior));
    });
  }
  /**
   * Delete `key` from `namespace`. Returns the removed value under
   * `committed.previous` (or `undefined` if the key was unset).
   */
  delete(namespace, key, operationId, idempotencyKey) {
    return this.applyMutation(namespace, operationId, () => {
      const bucket = this.namespaces.get(namespace);
      const prior = bucket.get(key);
      bucket.delete(key);
      return committed(prior === void 0 ? void 0 : copyBytes(prior));
    });
  }
  /**
   * Look up the recorded outcome of a previously-issued operation
   * by `operationId`. Returns `undefined` if the host has no record
   * of that id — either it was never issued or the journal has been
   * pruned. Used by profile code to reconcile
   * `effect-status::indeterminate` after a handoff.
   */
  lookupOp(operationId) {
    const rec = this.journal.get(operationId);
    if (rec === void 0) return void 0;
    return cloneOutcome(rec);
  }
  /**
   * Snapshot `namespace` (data map + operation journal) to an opaque
   * byte blob. The encoding is host-defined; guests MUST treat the
   * bytes as opaque.
   *
   * This impl serialises as UTF-8 JSON of the [`KvSnapshotPayload`]
   * shape — the journal is snapshot-scoped globally (the journal is
   * shared across namespaces in this impl, matching the Rust
   * reference) so a snapshot of *any* namespace carries the full
   * journal. That mirrors the Rust `snapshot()` semantics; a future
   * per-namespace scoping would require partitioning the journal
   * during apply which is out of scope for the MVP.
   */
  snapshotNamespace(namespace) {
    if (!this.namespaces.has(namespace)) {
      return { tag: "err", val: unknownNamespaceError(namespace) };
    }
    const payload = {
      version: 1,
      namespaces: namespacesToJson(this.namespaces),
      journal: journalToJson(this.journal),
      opOrder: [...this.opOrder]
    };
    let bytes;
    try {
      bytes = _enc3.encode(JSON.stringify(payload));
    } catch (e) {
      return { tag: "err", val: internalError(`snapshot encode: ${errText(e)}`) };
    }
    return { tag: "ok", val: bytes };
  }
  /**
   * Restore `namespace` from `snapshot` bytes previously produced by
   * `snapshotNamespace`. Overwrites any existing data + journal for
   * the entire store (see snapshotNamespace's namespace-scoping note).
   *
   * Returns `internal` error if the bytes aren't valid UTF-8 JSON,
   * don't match the [`KvSnapshotPayload`] shape, or reference a
   * `version` this host does not recognise.
   */
  restoreNamespace(namespace, snapshot) {
    let payload;
    try {
      const text = _dec3.decode(snapshot);
      payload = JSON.parse(text);
    } catch (e) {
      return {
        tag: "err",
        val: internalError(`restore decode: ${errText(e)}`)
      };
    }
    if (typeof payload !== "object" || payload === null || payload.version !== 1 || typeof payload.namespaces !== "object" || typeof payload.journal !== "object" || !Array.isArray(payload.opOrder)) {
      return {
        tag: "err",
        val: internalError(`restore: malformed snapshot payload`)
      };
    }
    this.namespaces.clear();
    for (const [name, entries] of Object.entries(payload.namespaces)) {
      const bucket = /* @__PURE__ */ new Map();
      for (const [key, byteArr] of Object.entries(entries)) {
        bucket.set(key, new Uint8Array(byteArr));
      }
      this.namespaces.set(name, bucket);
    }
    this.journal.clear();
    for (const [opId, journalled] of Object.entries(payload.journal)) {
      this.journal.set(opId, journalOutcomeFromJson(journalled));
    }
    this.opOrder.length = 0;
    for (const id of payload.opOrder) {
      if (typeof id === "string") this.opOrder.push(id);
    }
    return { tag: "ok" };
  }
  // -------------------------------------------------------------------------
  // Test hooks — matches the Rust reference impl's `inject_failure` /
  // `journal_ids` surface so cross-impl parity tests can share the
  // same test vectors.
  // -------------------------------------------------------------------------
  /**
   * Arm the next mutating [`get`](Self::get) / [`put`](Self::put) /
   * [`delete`](Self::delete) call to simulate a failure at `point`.
   * Consumed on use; replays that hit the journal do not consume it.
   */
  injectFailure(point) {
    this.armedFailure = point;
  }
  /** Op ids in the order they were first applied. Test / reconciliation aid. */
  journalIds() {
    return [...this.opOrder];
  }
  // -------------------------------------------------------------------------
  // Internal helpers
  // -------------------------------------------------------------------------
  /**
   * Shared entry point for the three mutating verbs. Handles the
   * journal short-circuit, namespace-existence check, and armed
   * failure injection — the caller's closure is only invoked when
   * the store is about to be consulted / mutated.
   */
  applyMutation(namespace, operationId, apply) {
    const existing = this.journal.get(operationId);
    if (existing !== void 0) {
      return { tag: "ok", val: cloneOutcome(existing) };
    }
    if (!this.namespaces.has(namespace)) {
      return { tag: "err", val: unknownNamespaceError(namespace) };
    }
    const armed = this.armedFailure;
    this.armedFailure = void 0;
    if (armed === "before-commit") {
      return {
        tag: "err",
        val: internalError("injected pre-commit failure")
      };
    }
    const outcome = apply();
    this.journal.set(operationId, cloneOutcome(outcome));
    this.opOrder.push(operationId);
    if (armed === "after-commit-before-ack") {
      return { tag: "ok", val: uncertain };
    }
    return { tag: "ok", val: cloneOutcome(outcome) };
  }
};
function namespacesToJson(nsMap) {
  const out = {};
  for (const [name, bucket] of nsMap) {
    const inner = {};
    for (const [key, value] of bucket) {
      inner[key] = Array.from(value);
    }
    out[name] = inner;
  }
  return out;
}
function journalToJson(journal) {
  const out = {};
  for (const [opId, outcome] of journal) {
    out[opId] = journalOutcomeToJson(outcome);
  }
  return out;
}
function journalOutcomeToJson(o) {
  switch (o.tag) {
    case "committed":
      return {
        tag: "committed",
        previous: o.val.previous === void 0 ? null : Array.from(o.val.previous)
      };
    case "rejected":
      return { tag: "rejected", reason: o.val.reason };
    case "uncertain":
      return { tag: "uncertain" };
  }
}
function journalOutcomeFromJson(j) {
  switch (j.tag) {
    case "committed":
      return committed(j.previous === null ? void 0 : new Uint8Array(j.previous));
    case "rejected":
      return rejected(j.reason);
    case "uncertain":
      return uncertain;
  }
}
function cloneOutcome(o) {
  switch (o.tag) {
    case "committed":
      return committed(o.val.previous === void 0 ? void 0 : copyBytes(o.val.previous));
    case "rejected":
      return rejected(o.val.reason);
    case "uncertain":
      return uncertain;
  }
}
function copyBytes(b) {
  const out = new Uint8Array(b.length);
  out.set(b);
  return out;
}
function errText(e) {
  if (e instanceof Error) return e.message;
  return String(e);
}
var FenceError = class _FenceError extends Error {
  info;
  constructor(info) {
    super(_FenceError.message(info));
    this.name = "FenceError";
    this.info = info;
  }
  static message(info) {
    switch (info.kind) {
      case "quiescing":
        return `workload is quiescing at generation ${info.sinceGeneration.value}; no mutations permitted`;
      case "fenced":
        return `workload was fenced at generation ${info.atGeneration.value}; authority has been released`;
      case "invalid-transition":
        return `invalid transition from ${info.from.tag} to ${info.to}`;
    }
  }
};
var FenceGuard = class {
  state;
  _workloadId;
  /**
   * Construct a fresh guard in the [`active`] state at `generation`.
   */
  constructor(workloadId, generation) {
    this._workloadId = workloadId;
    this.state = { tag: "active", generation };
  }
  /** The workload this guard belongs to. Stable across every transition. */
  workloadId() {
    return this._workloadId;
  }
  /** Current state. Cheap snapshot — the returned value is not live-updated. */
  currentState() {
    return this.state;
  }
  /**
   * `Active → Quiescing`. Called by the substrate at the start of
   * freeze. Any other starting state throws an `invalid-transition`
   * [`FenceError`].
   */
  quiesce() {
    if (this.state.tag !== "active") {
      throw new FenceError({
        kind: "invalid-transition",
        from: this.state,
        to: "quiesce"
      });
    }
    this.state = { tag: "quiescing", sinceGeneration: this.state.generation };
  }
  /**
   * `Quiescing → Active`. Called by the substrate when a handoff
   * aborts before commit (transport failure, destination rejection).
   * Any other starting state throws an `invalid-transition`
   * [`FenceError`].
   */
  resume() {
    if (this.state.tag !== "quiescing") {
      throw new FenceError({
        kind: "invalid-transition",
        from: this.state,
        to: "resume"
      });
    }
    this.state = { tag: "active", generation: this.state.sinceGeneration };
  }
  /**
   * `Quiescing → Fenced`. Called by the substrate on receipt of the
   * destination's activation ack. The generation carried in `Fenced`
   * is the CURRENT generation (the one the source held) — the
   * destination's activated generation is `source + 1` and lives on
   * the destination's own guard, not this one. Any other starting
   * state throws an `invalid-transition` [`FenceError`].
   *
   * On success the caller (SubstrateProtocol) is responsible for
   * emitting the `SourceFenced` audit event; this class deliberately
   * has no coupling to the audit sink.
   */
  commitFence() {
    if (this.state.tag !== "quiescing") {
      throw new FenceError({
        kind: "invalid-transition",
        from: this.state,
        to: "commit-fence"
      });
    }
    this.state = { tag: "fenced", atGeneration: this.state.sinceGeneration };
  }
  /**
   * Called by the workload before every mutation. Returns the
   * current active generation on success, or throws a [`FenceError`]
   * describing why the mutation must not proceed.
   *
   * Never returns `invalid-transition` — that variant is reserved
   * for transition attempts, not query attempts.
   */
  verifyActive() {
    switch (this.state.tag) {
      case "active":
        return this.state.generation;
      case "quiescing":
        throw new FenceError({
          kind: "quiescing",
          sinceGeneration: this.state.sinceGeneration
        });
      case "fenced":
        throw new FenceError({
          kind: "fenced",
          atGeneration: this.state.atGeneration
        });
    }
  }
};
var SubstrateProtocol = class {
  fence;
  onAudit;
  _auditLog = [];
  constructor(options) {
    this.fence = options.fence;
    this.onAudit = options.onAuditEvent;
  }
  /**
   * Live view of the audit-event log. Mutations by the substrate
   * driver (`.length = 0` to clear between tests) are visible to
   * every holder because this returns the backing array itself.
   * Test callers that want an immutable snapshot should `slice()`.
   */
  get auditLog() {
    return this._auditLog;
  }
  /** Fence guard the protocol consults. Exposed so tests can drive transitions. */
  get fenceGuard() {
    return this.fence;
  }
  /**
   * `emit-audit-event(event)` — WIT signature is void (fire-and-forget).
   * Pushes the event into the in-memory log and forwards to
   * `onAuditEvent` if configured. Forwarder throws are swallowed so
   * the guest never observes an audit-path failure.
   */
  emitAuditEvent(event) {
    this._auditLog.push(event);
    if (this.onAudit) {
      try {
        this.onAudit(event);
      } catch {
      }
    }
  }
  /**
   * `verify-active() -> result<generation, continuity-error>`.
   *
   * Consults the fence guard. `Active` returns
   * `{ tag: 'ok', val: <generation> }`; `Quiescing` /  `Fenced` map
   * to `{ tag: 'err', val: <continuity-error> }`. Never throws — the
   * guest MUST be able to observe the error variant deterministically
   * so it can cease side effects.
   *
   * Mapping (matches Rust's semantic-model collapse from
   * `FenceError` to `ContinuityError`):
   *
   *   - `active(g)`      → `ok(g)`
   *   - `quiescing(g)`   → `err(rejected(reason))` — the workload is
   *     mid-freeze; a mutation attempt is a policy rejection.
   *   - `fenced(g)`      → `err(generation-regression(...))` — the
   *     source has been superseded by a later destination; carry
   *     the source's last-held generation as both envelope and
   *     destination so the guest can see the boundary without a
   *     separate destination-generation lookup.
   */
  verifyActive() {
    try {
      const gen = this.fence.verifyActive();
      return { tag: "ok", val: gen };
    } catch (e) {
      if (e instanceof FenceError) {
        return { tag: "err", val: fenceErrorToContinuityError(e) };
      }
      return {
        tag: "err",
        val: {
          tag: "internal",
          val: `verify-active: unexpected error: ${errText2(e)}`
        }
      };
    }
  }
};
function fenceErrorToContinuityError(err2) {
  switch (err2.info.kind) {
    case "quiescing":
      return {
        tag: "rejected",
        val: `workload is quiescing at generation ${err2.info.sinceGeneration.value}; no mutations permitted`
      };
    case "fenced":
      return {
        tag: "generation-regression",
        val: {
          envelope: err2.info.atGeneration,
          destination: err2.info.atGeneration
        }
      };
    case "invalid-transition":
      return {
        tag: "internal",
        val: `verify-active: unexpected invalid-transition from FenceGuard`
      };
  }
}
var ContinuityKvProtocol = class {
  kv;
  constructor(options) {
    this.kv = options.kv;
  }
  /**
   * `create-namespace(namespace) -> result<_, kv-error>`.
   *
   * Delegates to the primitive. Primitive-level errors are re-tagged
   * into the profile's narrower `ContinuityKvError` variant.
   */
  createNamespace(namespace) {
    const primitiveResult = this.kv.createNamespace(namespace);
    if (primitiveResult.tag === "ok") return { tag: "ok" };
    return {
      tag: "err",
      val: primitiveErrorToProfileError(primitiveResult.val)
    };
  }
  /**
   * `apply(op) -> result<kv-op-outcome, kv-error>`.
   *
   * Journalled by the primitive — replays of a previously-seen
   * `op.id` return the recorded outcome without re-mutating.
   */
  apply(op) {
    const primitiveResult = dispatchKvOp(this.kv, op);
    if (primitiveResult.tag === "err") {
      return {
        tag: "err",
        val: primitiveErrorToProfileError(primitiveResult.val)
      };
    }
    return { tag: "ok", val: primitiveOutcomeToProfileOutcome(primitiveResult.val) };
  }
  /**
   * `lookup-op(op-id) -> option<kv-op-outcome>`.
   *
   * `undefined` maps to WIT `option::none`; a recorded outcome maps
   * to `option::some(kv-op-outcome)` after re-tagging through the
   * profile's variant surface.
   */
  lookupOp(opId) {
    const rec = this.kv.lookupOp(opId);
    if (rec === void 0) return void 0;
    return primitiveOutcomeToProfileOutcome(rec);
  }
};
function dispatchKvOp(kv, op) {
  switch (op.kind.tag) {
    case "get":
      return kv.get(op.kind.val.namespace, op.kind.val.key, op.id, op.idempotencyKey);
    case "put":
      return kv.put(
        op.kind.val.namespace,
        op.kind.val.key,
        op.kind.val.value,
        op.id,
        op.idempotencyKey
      );
    case "delete":
      return kv.delete(op.kind.val.namespace, op.kind.val.key, op.id, op.idempotencyKey);
  }
}
function primitiveErrorToProfileError(err2) {
  switch (err2.tag) {
    case "unknown-namespace":
      return { tag: "unknown-namespace", val: err2.val };
    case "internal":
      return { tag: "internal", val: err2.val };
    case "key-not-found":
      return { tag: "internal", val: `key-not-found: ${err2.val}` };
  }
}
function primitiveOutcomeToProfileOutcome(outcome) {
  switch (outcome.tag) {
    case "committed":
      return { tag: "committed", val: { previous: outcome.val.previous } };
    case "rejected":
      return { tag: "rejected", val: { reason: outcome.val.reason } };
    case "uncertain":
      return { tag: "uncertain" };
  }
}
function errText2(e) {
  if (e instanceof Error) return e.message;
  return String(e);
}
var _epochMs = (() => {
  if (typeof performance !== "undefined" && typeof performance.now === "function") {
    return performance.now();
  }
  return Date.now();
})();

// ../e2e-node-to-wasmtime/src/codec.mjs
var TAG_BOOL = 0;
var TAG_S8 = 1;
var TAG_U8 = 2;
var TAG_S16 = 3;
var TAG_U16 = 4;
var TAG_S32 = 5;
var TAG_U32 = 6;
var TAG_S64 = 7;
var TAG_U64 = 8;
var TAG_F32 = 9;
var TAG_F64 = 10;
var TAG_CHAR = 11;
var TAG_STRING = 12;
var TAG_LIST = 13;
var TAG_RECORD = 14;
var TAG_TUPLE = 15;
var TAG_VARIANT = 16;
var TAG_OPTION = 17;
var TAG_RESULT = 18;
var TAG_FLAGS = 19;
var TAG_ENUM = 20;
var TAG_OWN = 21;
var TAG_BORROW = 22;
var utf8Encoder = new TextEncoder();
var utf8Decoder = new TextDecoder("utf-8", { fatal: true });
function encodeFrame(values) {
  if (!Array.isArray(values)) {
    throw new TypeError(`encodeFrame: values must be an array, got ${typeof values}`);
  }
  if (values.length === 0) return new Uint8Array(0);
  const w = new Writer();
  w.reserveHeader();
  w.writeU32(values.length);
  for (const v of values) encodeValue(w, v);
  return w.finish();
}
function decodeFrame(bytes) {
  if (!(bytes instanceof Uint8Array)) {
    throw new TypeError("decodeFrame: expected Uint8Array");
  }
  if (bytes.byteLength === 0) return [];
  if (bytes.byteLength < 8) {
    throw new CodecError(`frame smaller than 8-byte header: ${bytes.byteLength}`);
  }
  const r = new Reader(bytes);
  const total = r.readU32();
  if (total > bytes.byteLength) {
    throw new CodecError(`frame total_bytes=${total} exceeds buffer len=${bytes.byteLength}`);
  }
  const count = r.readU32();
  const out = new Array(count);
  for (let i = 0; i < count; i++) out[i] = decodeValue(r);
  return out;
}
function encodeValue(w, v) {
  if (!v || typeof v !== "object" || typeof v.tag !== "string") {
    throw new TypeError(`encodeValue: expected {tag, ...} object, got ${JSON.stringify(v)}`);
  }
  switch (v.tag) {
    case "bool":
      w.writeU32(TAG_BOOL);
      w.writeU8(v.val ? 1 : 0);
      return;
    case "s8":
      w.writeU32(TAG_S8);
      w.writeU8(v.val & 255);
      return;
    case "u8":
      w.writeU32(TAG_U8);
      w.writeU8(v.val & 255);
      return;
    case "s16":
      w.writeU32(TAG_S16);
      w.writeI16(v.val);
      return;
    case "u16":
      w.writeU32(TAG_U16);
      w.writeU16(v.val);
      return;
    case "s32":
      w.writeU32(TAG_S32);
      w.writeI32(v.val);
      return;
    case "u32":
      w.writeU32(TAG_U32);
      w.writeU32(v.val);
      return;
    case "s64":
      w.writeU32(TAG_S64);
      w.writeI64(BigInt(v.val));
      return;
    case "u64":
      w.writeU32(TAG_U64);
      w.writeU64(BigInt(v.val));
      return;
    case "f32":
      w.writeU32(TAG_F32);
      w.writeF32(v.val);
      return;
    case "f64":
      w.writeU32(TAG_F64);
      w.writeF64(v.val);
      return;
    case "char":
      w.writeU32(TAG_CHAR);
      w.writeU32(typeof v.val === "string" ? v.val.codePointAt(0) ?? 0 : v.val >>> 0);
      return;
    case "string":
      w.writeU32(TAG_STRING);
      w.writeString(v.val);
      return;
    case "list":
      w.writeU32(TAG_LIST);
      w.writeU32(v.items.length);
      for (const item of v.items) encodeValue(w, item);
      return;
    case "record":
      w.writeU32(TAG_RECORD);
      w.writeU32(v.fields.length);
      for (const [name, value] of v.fields) {
        w.writeString(name);
        encodeValue(w, value);
      }
      return;
    case "tuple":
      w.writeU32(TAG_TUPLE);
      w.writeU32(v.items.length);
      for (const item of v.items) encodeValue(w, item);
      return;
    case "variant":
      w.writeU32(TAG_VARIANT);
      w.writeU32(v.caseIndex >>> 0);
      w.writeString(v.case);
      if (v.payload === void 0 || v.payload === null) {
        w.writeU8(0);
      } else {
        w.writeU8(1);
        encodeValue(w, v.payload);
      }
      return;
    case "option":
      w.writeU32(TAG_OPTION);
      if (v.payload === void 0 || v.payload === null) {
        w.writeU8(0);
      } else {
        w.writeU8(1);
        encodeValue(w, v.payload);
      }
      return;
    case "result":
      w.writeU32(TAG_RESULT);
      w.writeU8(v.ok ? 1 : 0);
      if (v.payload === void 0 || v.payload === null) {
        w.writeU8(0);
      } else {
        w.writeU8(1);
        encodeValue(w, v.payload);
      }
      return;
    case "flags":
      w.writeU32(TAG_FLAGS);
      w.writeU32(v.labels.length);
      for (const label of v.labels) w.writeString(label);
      return;
    case "enum":
      w.writeU32(TAG_ENUM);
      w.writeU32(v.caseIndex >>> 0);
      w.writeString(v.case);
      return;
    case "own":
      w.writeU32(TAG_OWN);
      w.writeU32(v.handle >>> 0);
      return;
    case "borrow":
      w.writeU32(TAG_BORROW);
      w.writeU32(v.handle >>> 0);
      return;
    default:
      throw new CodecError(`encodeValue: unknown value tag ${JSON.stringify(v.tag)}`);
  }
}
function decodeValue(r) {
  const tag = r.readU32();
  switch (tag) {
    case TAG_BOOL: {
      const b = r.readU8();
      if (b !== 0 && b !== 1) throw new CodecError(`bad bool disc ${b}`);
      return { tag: "bool", val: b === 1 };
    }
    case TAG_S8:
      return { tag: "s8", val: r.readU8() << 24 >> 24 };
    case TAG_U8:
      return { tag: "u8", val: r.readU8() };
    case TAG_S16:
      return { tag: "s16", val: r.readI16() };
    case TAG_U16:
      return { tag: "u16", val: r.readU16() };
    case TAG_S32:
      return { tag: "s32", val: r.readI32() };
    case TAG_U32:
      return { tag: "u32", val: r.readU32() };
    case TAG_S64:
      return { tag: "s64", val: r.readI64() };
    case TAG_U64:
      return { tag: "u64", val: r.readU64() };
    case TAG_F32:
      return { tag: "f32", val: r.readF32() };
    case TAG_F64:
      return { tag: "f64", val: r.readF64() };
    case TAG_CHAR:
      return { tag: "char", val: String.fromCodePoint(r.readU32()) };
    case TAG_STRING:
      return { tag: "string", val: r.readString() };
    case TAG_LIST: {
      const count = r.readU32();
      const items = new Array(count);
      for (let i = 0; i < count; i++) items[i] = decodeValue(r);
      return { tag: "list", items };
    }
    case TAG_RECORD: {
      const count = r.readU32();
      const fields = new Array(count);
      for (let i = 0; i < count; i++) {
        const name = r.readString();
        const value = decodeValue(r);
        fields[i] = [name, value];
      }
      return { tag: "record", fields };
    }
    case TAG_TUPLE: {
      const count = r.readU32();
      const items = new Array(count);
      for (let i = 0; i < count; i++) items[i] = decodeValue(r);
      return { tag: "tuple", items };
    }
    case TAG_VARIANT: {
      const caseIndex = r.readU32();
      const caseName = r.readString();
      const hasPayload = r.readU8();
      let payload;
      if (hasPayload === 0) payload = void 0;
      else if (hasPayload === 1) payload = decodeValue(r);
      else throw new CodecError(`variant has_payload bad disc ${hasPayload}`);
      return { tag: "variant", case: caseName, caseIndex, payload };
    }
    case TAG_OPTION: {
      const disc = r.readU8();
      if (disc === 0) return { tag: "option", payload: void 0 };
      if (disc === 1) return { tag: "option", payload: decodeValue(r) };
      throw new CodecError(`option has_value bad disc ${disc}`);
    }
    case TAG_RESULT: {
      const isOk = r.readU8();
      const hasPayload = r.readU8();
      let payload;
      if (hasPayload === 0) payload = void 0;
      else if (hasPayload === 1) payload = decodeValue(r);
      else throw new CodecError(`result has_payload bad disc ${hasPayload}`);
      if (isOk !== 0 && isOk !== 1) throw new CodecError(`result is_ok bad disc ${isOk}`);
      return { tag: "result", ok: isOk === 1, payload };
    }
    case TAG_FLAGS: {
      const count = r.readU32();
      const labels = new Array(count);
      for (let i = 0; i < count; i++) labels[i] = r.readString();
      return { tag: "flags", labels };
    }
    case TAG_ENUM: {
      const caseIndex = r.readU32();
      const caseName = r.readString();
      return { tag: "enum", case: caseName, caseIndex };
    }
    case TAG_OWN:
      return { tag: "own", handle: r.readU32() };
    case TAG_BORROW:
      return { tag: "borrow", handle: r.readU32() };
    default:
      throw new CodecError(`unknown value tag ${tag}`);
  }
}
var CodecError = class extends Error {
  constructor(message) {
    super(`codec: ${message}`);
    this.name = "CodecError";
  }
};
var Reader = class {
  constructor(bytes) {
    this.bytes = bytes;
    this.pos = 0;
  }
  #dv() {
    return new DataView(this.bytes.buffer, this.bytes.byteOffset, this.bytes.byteLength);
  }
  #need(n) {
    if (this.pos + n > this.bytes.byteLength) {
      throw new CodecError(`truncated: need ${n} at pos ${this.pos}, have ${this.bytes.byteLength}`);
    }
  }
  readU8() {
    this.#need(1);
    const v = this.bytes[this.pos];
    this.pos += 1;
    return v;
  }
  readU16() {
    this.#need(2);
    const v = this.#dv().getUint16(this.pos, true);
    this.pos += 2;
    return v;
  }
  readI16() {
    this.#need(2);
    const v = this.#dv().getInt16(this.pos, true);
    this.pos += 2;
    return v;
  }
  readU32() {
    this.#need(4);
    const v = this.#dv().getUint32(this.pos, true);
    this.pos += 4;
    return v;
  }
  readI32() {
    this.#need(4);
    const v = this.#dv().getInt32(this.pos, true);
    this.pos += 4;
    return v;
  }
  readU64() {
    this.#need(8);
    const v = this.#dv().getBigUint64(this.pos, true);
    this.pos += 8;
    return v;
  }
  readI64() {
    this.#need(8);
    const v = this.#dv().getBigInt64(this.pos, true);
    this.pos += 8;
    return v;
  }
  readF32() {
    this.#need(4);
    const v = this.#dv().getFloat32(this.pos, true);
    this.pos += 4;
    return v;
  }
  readF64() {
    this.#need(8);
    const v = this.#dv().getFloat64(this.pos, true);
    this.pos += 8;
    return v;
  }
  readString() {
    const len = this.readU32();
    this.#need(len);
    const s = len === 0 ? "" : utf8Decoder.decode(this.bytes.subarray(this.pos, this.pos + len));
    this.pos += len;
    return s;
  }
};
var Writer = class {
  constructor() {
    this.chunks = [];
    this.length = 0;
    this.headerReserved = false;
  }
  reserveHeader() {
    this.chunks.push(new Uint8Array(4));
    this.length += 4;
    this.headerReserved = true;
  }
  #push(bytes) {
    this.chunks.push(bytes);
    this.length += bytes.byteLength;
  }
  writeU8(v) {
    const b = new Uint8Array(1);
    b[0] = v & 255;
    this.#push(b);
  }
  writeU16(v) {
    const b = new Uint8Array(2);
    new DataView(b.buffer).setUint16(0, v & 65535, true);
    this.#push(b);
  }
  writeI16(v) {
    const b = new Uint8Array(2);
    new DataView(b.buffer).setInt16(0, v, true);
    this.#push(b);
  }
  writeU32(v) {
    const b = new Uint8Array(4);
    new DataView(b.buffer).setUint32(0, v >>> 0, true);
    this.#push(b);
  }
  writeI32(v) {
    const b = new Uint8Array(4);
    new DataView(b.buffer).setInt32(0, v | 0, true);
    this.#push(b);
  }
  writeU64(v) {
    const b = new Uint8Array(8);
    new DataView(b.buffer).setBigUint64(0, BigInt.asUintN(64, v), true);
    this.#push(b);
  }
  writeI64(v) {
    const b = new Uint8Array(8);
    new DataView(b.buffer).setBigInt64(0, BigInt.asIntN(64, v), true);
    this.#push(b);
  }
  writeF32(v) {
    const b = new Uint8Array(4);
    new DataView(b.buffer).setFloat32(0, v, true);
    this.#push(b);
  }
  writeF64(v) {
    const b = new Uint8Array(8);
    new DataView(b.buffer).setFloat64(0, v, true);
    this.#push(b);
  }
  writeString(s) {
    const bytes = utf8Encoder.encode(s);
    this.writeU32(bytes.byteLength);
    if (bytes.byteLength > 0) this.#push(bytes);
  }
  finish() {
    const out = new Uint8Array(this.length);
    let off = 0;
    for (const c of this.chunks) {
      out.set(c, off);
      off += c.byteLength;
    }
    if (this.headerReserved) {
      new DataView(out.buffer).setUint32(0, this.length >>> 0, true);
    }
    return out;
  }
};

// ../e2e-node-to-wasmtime/src/continuity-provider.mjs
var SUBSTRATE_IFACE = "wasmos:continuity/substrate@0.1.0";
var KV_IFACE = "wasmos:continuity/kv@0.1.0";
var TYPES_IFACE = "wasmos:continuity/types@0.1.0";
var CNS_OK = 0;
var CNS_UNKNOWN_NAMESPACE = 1;
var CNS_INTERNAL = 2;
var APPLY_COMMITTED = 0;
var APPLY_REJECTED = 1;
var APPLY_UNCERTAIN = 2;
var APPLY_ERROR = 3;
var VA_NOT_ACTIVE = 0n;
var V = {
  u32: (n) => ({ tag: "u32", val: n >>> 0 }),
  u64: (n) => ({ tag: "u64", val: typeof n === "bigint" ? n : BigInt(n) }),
  string: (s) => ({ tag: "string", val: s }),
  list: (items) => ({ tag: "list", items }),
  option: (payload) => ({ tag: "option", payload }),
  record: (fields) => ({ tag: "record", fields }),
  variant: (cases, caseName, payload) => {
    const caseIndex = cases.indexOf(caseName);
    if (caseIndex < 0) throw new Error(`variant: unknown case '${caseName}' (cases: ${cases.join(", ")})`);
    return { tag: "variant", case: caseName, caseIndex, payload };
  }
};
function expect(v, tag) {
  if (!v || v.tag !== tag) {
    throw new Error(`expected value tag '${tag}', got ${JSON.stringify(v?.tag)}`);
  }
  return v;
}
function getRecordField(recordVal, name) {
  const rec = expect(recordVal, "record");
  const entry = rec.fields.find(([n]) => n === name);
  if (!entry) throw new Error(`record missing field '${name}' (have: ${rec.fields.map(([n]) => n).join(", ")})`);
  return entry[1];
}
function readOption(optVal) {
  const opt = expect(optVal, "option");
  return opt.payload;
}
function readString(v) {
  return expect(v, "string").val;
}
function readListOfU8(v) {
  const l = expect(v, "list");
  const out = new Uint8Array(l.items.length);
  for (let i = 0; i < l.items.length; i++) {
    const item = l.items[i];
    if (item.tag === "u8") out[i] = item.val & 255;
    else if (item.tag === "s8") out[i] = item.val & 255;
    else throw new Error(`list<u8>: item ${i} tag=${item.tag}, expected 'u8'`);
  }
  return out;
}
function decodeKvOp(opVal) {
  const rec = expect(opVal, "record");
  const id = readString(getRecordField(rec, "id"));
  const idempotencyOpt = readOption(getRecordField(rec, "idempotency-key"));
  const idempotencyKey = idempotencyOpt === void 0 ? void 0 : readString(idempotencyOpt);
  const kindVar = expect(getRecordField(rec, "kind"), "variant");
  let kind;
  switch (kindVar.case) {
    case "get":
      kind = {
        tag: "get",
        val: {
          namespace: readString(getRecordField(kindVar.payload, "namespace")),
          key: readString(getRecordField(kindVar.payload, "key"))
        }
      };
      break;
    case "put":
      kind = {
        tag: "put",
        val: {
          namespace: readString(getRecordField(kindVar.payload, "namespace")),
          key: readString(getRecordField(kindVar.payload, "key")),
          value: readListOfU8(getRecordField(kindVar.payload, "value"))
        }
      };
      break;
    case "delete":
      kind = {
        tag: "delete",
        val: {
          namespace: readString(getRecordField(kindVar.payload, "namespace")),
          key: readString(getRecordField(kindVar.payload, "key"))
        }
      };
      break;
    default:
      throw new Error(`kv-op.kind: unknown case '${kindVar.case}'`);
  }
  return { id, idempotencyKey, kind };
}
function classifyCreateNamespace(result) {
  if (result.tag === "ok") return CNS_OK;
  if (result.val?.tag === "unknown-namespace") return CNS_UNKNOWN_NAMESPACE;
  return CNS_INTERNAL;
}
function classifyApply(result) {
  if (result.tag === "err") return APPLY_ERROR;
  const outcome = result.val;
  switch (outcome.tag) {
    case "committed":
      return APPLY_COMMITTED;
    case "rejected":
      return APPLY_REJECTED;
    case "uncertain":
      return APPLY_UNCERTAIN;
    default:
      return APPLY_ERROR;
  }
}
function encodeVerifyActive(result) {
  if (result.tag !== "ok") return VA_NOT_ACTIVE;
  const raw = BigInt(result.val.value);
  const MAX_U64 = (1n << 64n) - 1n;
  if (raw === MAX_U64) return VA_NOT_ACTIVE;
  return raw + 1n;
}
function makeSubstrateRouter(substrate) {
  return (funcIdx, argBytes) => {
    const args = decodeFrame(argBytes);
    switch (funcIdx) {
      case 0: {
        const result = substrate.verifyActive();
        return encodeFrame([V.u64(encodeVerifyActive(result))]);
      }
      default:
        throw new Error(`substrate: no function at slot ${funcIdx}`);
    }
  };
}
function makeContinuityKvRouter(kvProtocol) {
  return (funcIdx, argBytes) => {
    const args = decodeFrame(argBytes);
    switch (funcIdx) {
      case 0: {
        const ns = readString(args[0]);
        const result = kvProtocol.createNamespace(ns);
        return encodeFrame([V.u32(classifyCreateNamespace(result))]);
      }
      case 1: {
        const op = decodeKvOp(args[0]);
        const result = kvProtocol.apply(op);
        return encodeFrame([V.u32(classifyApply(result))]);
      }
      default:
        throw new Error(`continuity/kv: no function at slot ${funcIdx}`);
    }
  };
}
var STRING_ENCODING_UTF8 = 0;
var SENTINEL_MEMORY_HANDLE = 1n;
var SENTINEL_REALLOC_HANDLE = 1n;
function attachHostProviderMemory(driver, providerHandle) {
  const errPtr = driver.alloc(16, 4);
  try {
    new Uint8Array(driver.mem.memory.buffer, errPtr, 16).fill(0);
    const ok = driver.ex.wasmcm_host_provider_attach_memory(
      providerHandle >>> 0,
      SENTINEL_MEMORY_HANDLE,
      SENTINEL_REALLOC_HANDLE,
      STRING_ENCODING_UTF8,
      errPtr
    );
    if (ok === 0) {
      const dv = new DataView(driver.mem.memory.buffer);
      const tag = dv.getUint32(errPtr, true);
      const msgLen = dv.getUint32(errPtr + 4, true);
      const msgPtr = dv.getUint32(errPtr + 8, true);
      const msg = msgLen > 0 && msgPtr !== 0 ? new TextDecoder("utf-8").decode(new Uint8Array(driver.mem.memory.buffer, msgPtr, msgLen)) : "(no message)";
      throw new Error(`wasmcm_host_provider_attach_memory failed (tag=${tag}): ${msg}`);
    }
  } finally {
    driver.free(errPtr, 16);
  }
}
function registerContinuityProviders({
  driver,
  embedderCallbacks,
  workloadId,
  initialGeneration = { value: 0n }
}) {
  const kvBackend = new KvProtocol();
  const fence = new FenceGuard(workloadId, initialGeneration);
  const substrate = new SubstrateProtocol({ fence });
  const kvProtocol = new ContinuityKvProtocol({ kv: kvBackend });
  const substrateHandle = driver.registerHostProvider(SUBSTRATE_IFACE, 1);
  const kvHandle = driver.registerHostProvider(KV_IFACE, 2);
  const typesHandle = driver.registerHostProvider(TYPES_IFACE, 0);
  attachHostProviderMemory(driver, kvHandle);
  embedderCallbacks.registerRouter(substrateHandle, makeSubstrateRouter(substrate));
  embedderCallbacks.registerRouter(kvHandle, makeContinuityKvRouter(kvProtocol));
  return {
    imports: [
      { interfaceName: SUBSTRATE_IFACE, providerHandle: substrateHandle },
      { interfaceName: KV_IFACE, providerHandle: kvHandle },
      { interfaceName: TYPES_IFACE, providerHandle: typesHandle }
    ],
    substrate,
    kvProtocol,
    kvBackend,
    fence,
    substrateHandle,
    kvHandle,
    typesHandle
  };
}

// src/browser-main.mjs
var statusEl = () => document.getElementById("status");
function setStatus(text, extra) {
  const el = statusEl();
  if (el) el.textContent = text;
  window.__demoStatus = {
    text,
    at: Date.now(),
    ...extra || {}
  };
}
function fail(msg, extra) {
  const line = `FAILED: ${msg}`;
  console.error(`[browser-main] ${line}`, extra || "");
  setStatus(line, { error: msg, ...extra || {} });
}
var GUEST_WORKLOAD_ID_BYTES = new Uint8Array([
  1,
  143,
  74,
  43,
  199,
  17,
  124,
  15,
  154,
  62,
  27,
  136,
  212,
  94,
  96,
  171
]);
function workloadIdFromBytes(bytes) {
  if (bytes.length !== 16) throw new Error("workload-id must be 16 bytes");
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  return {
    high: dv.getBigUint64(0, false),
    low: dv.getBigUint64(8, false)
  };
}
async function main() {
  setStatus("BOOTING");
  const params = new URLSearchParams(location.search);
  const handoffUrl = params.get("handoff");
  const expectedRaw = params.get("expected");
  if (!handoffUrl) return fail("missing 'handoff' query param");
  if (!expectedRaw) return fail("missing 'expected' query param");
  const expectedValue = Number(expectedRaw);
  if (!Number.isInteger(expectedValue) || expectedValue < 0) {
    return fail(`'expected' must be a non-negative integer, got '${expectedRaw}'`);
  }
  const started = performance.now();
  setStatus("FETCH_WASM");
  let runtimeGuestBytes;
  let guestBytes;
  try {
    const [rg, g] = await Promise.all([
      fetch("./wasm/wasmcm_runtime_guest.wasm").then(assertOk("runtime-guest .wasm")),
      fetch("./wasm/guest_continuity_counter.wasm").then(assertOk("guest counter .wasm"))
    ]);
    runtimeGuestBytes = new Uint8Array(await rg.arrayBuffer());
    guestBytes = new Uint8Array(await g.arrayBuffer());
  } catch (err2) {
    return fail(`fetch wasm blobs: ${errText3(err2)}`);
  }
  setStatus("BOOT_RUNTIME_GUEST");
  let boot;
  try {
    boot = await bootRuntimeGuest(runtimeGuestBytes);
  } catch (err2) {
    return fail(`bootRuntimeGuest failed: ${errText3(err2)}`);
  }
  setStatus("REGISTER_PROVIDERS");
  const workloadId = workloadIdFromBytes(GUEST_WORKLOAD_ID_BYTES);
  let providers;
  try {
    providers = registerContinuityProviders({
      driver: boot.driver,
      embedderCallbacks: embedder_callbacks_impl_exports,
      workloadId,
      initialGeneration: { value: 0n }
    });
  } catch (err2) {
    return fail(`registerContinuityProviders failed: ${errText3(err2)}`);
  }
  setStatus("PARSE_COMPONENT");
  let componentHandle;
  try {
    componentHandle = parseComponentLarge(boot, guestBytes);
  } catch (err2) {
    return fail(`runtime-guest parseComponent(counter) failed: ${errText3(err2)}`);
  }
  setStatus("INSTANTIATE_COMPONENT");
  let instanceHandle;
  try {
    instanceHandle = boot.driver.instantiateWithImports(
      componentHandle,
      providers.imports
    );
  } catch (err2) {
    return fail(`runtime-guest instantiateWithImports(counter) failed: ${errText3(err2)}`);
  }
  setStatus("DRIVE_COUNTER");
  const COUNTER_IFACE = "wasmos:continuity/counter@0.1.0";
  const FREEZE_IFACE = "wasmos:continuity/freeze@0.1.0";
  function callExport(iface, fn, argValues) {
    const argFrame = argValues.length === 0 ? encodeFrame([]) : encodeFrame(argValues);
    const rawResult = boot.driver.callExport(instanceHandle, `${iface}#${fn}`, argFrame);
    if (rawResult.byteLength === 0) return [];
    return decodeFrame(rawResult);
  }
  try {
    for (let i = 1; i <= expectedValue; i++) {
      const out = callExport(COUNTER_IFACE, "increment", []);
      if (out.length !== 1) throw new Error(`increment step ${i} expected 1 result value, got ${out.length}`);
      const r = out[0];
      if (r.tag !== "result") throw new Error(`increment step ${i} expected result, got ${r.tag}`);
      if (!r.ok) throw new Error(`increment step ${i} returned err: ${JSON.stringify(r.payload)}`);
      const observed = r.payload.val;
      if (observed !== BigInt(i)) {
        throw new Error(`increment step ${i} returned ${observed}, expected ${i}n`);
      }
    }
    const valOut = callExport(COUNTER_IFACE, "value", []);
    if (valOut.length !== 1 || valOut[0].tag !== "u64") {
      throw new Error(`counter.value expected u64, got ${JSON.stringify(valOut)}`);
    }
    if (valOut[0].val !== BigInt(expectedValue)) {
      throw new Error(`counter.value returned ${valOut[0].val}, expected ${BigInt(expectedValue)}`);
    }
  } catch (err2) {
    return fail(`drive counter: ${errText3(err2)}`);
  }
  setStatus("FREEZE");
  const freezeCtxRecord = {
    tag: "record",
    fields: [
      ["reason", { tag: "option", payload: { tag: "string", val: "browser-to-wasmtime-demo" } }]
    ]
  };
  let freezeOut;
  try {
    freezeOut = callExport(FREEZE_IFACE, "freeze", [freezeCtxRecord]);
  } catch (err2) {
    return fail(`freeze() threw: ${errText3(err2)}`);
  }
  if (freezeOut.length !== 1 || freezeOut[0].tag !== "result") {
    return fail(`freeze() expected 1 result value, got ${JSON.stringify(freezeOut)}`);
  }
  if (!freezeOut[0].ok) {
    return fail(`freeze() returned err: ${describeContinuityErrorPayload(freezeOut[0].payload)}`);
  }
  setStatus("BUILD_ENVELOPE");
  let wireEnvelope;
  try {
    const witEnvelope = decodeContinuityEnvelope(freezeOut[0].payload);
    wireEnvelope = envelopeWitToWire(witEnvelope);
    const MAX_SAFE_BIGINT = BigInt(Number.MAX_SAFE_INTEGER);
    assertBigIntSafe(wireEnvelope, "envelope", MAX_SAFE_BIGINT);
  } catch (err2) {
    return fail(`build wire envelope: ${errText3(err2)}`);
  }
  setStatus("POST_HANDOFF");
  let resp;
  try {
    resp = await fetch(handoffUrl, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ envelope: wireEnvelope })
    });
  } catch (err2) {
    return fail(`fetch(${handoffUrl}) threw: ${errText3(err2)}`);
  }
  if (!resp.ok) {
    let body;
    try {
      body = await resp.text();
    } catch {
      body = "<unreadable>";
    }
    return fail(`POST /handoff -> HTTP ${resp.status}: ${body}`);
  }
  let ack;
  try {
    ack = await resp.json();
  } catch (err2) {
    return fail(`ack JSON parse: ${errText3(err2)}`);
  }
  if (ack.ack !== "activated") {
    return fail(`ack.ack !== 'activated': ${JSON.stringify(ack)}`);
  }
  const activated = ack.activated_generation;
  if (activated !== 1 && activated !== "1" && activated !== 1n) {
    return fail(`activated_generation !== 1: ${JSON.stringify(ack)}`);
  }
  const elapsedMs = Math.round(performance.now() - started);
  setStatus("DONE", {
    elapsedMs,
    expectedValue,
    ack
  });
  console.log(`[browser-main] handoff activated in ${elapsedMs}ms`);
}
main().catch((err2) => fail(`unhandled top-level: ${errText3(err2)}`));
function parseComponentLarge(boot_, bytes) {
  const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  const ex = boot_.ex;
  const memory = boot_.memory;
  const cabiRealloc = ex.cabi_realloc;
  if (typeof cabiRealloc !== "function") {
    throw new Error("runtime-guest missing cabi_realloc export");
  }
  const bytesPtr = src.length === 0 ? 0 : cabiRealloc(0, 0, 1, src.length) >>> 0;
  if (src.length > 0 && bytesPtr === 0) {
    throw new Error("cabi_realloc failed to allocate component-bytes buffer");
  }
  const errPtr = ex.wasmcm_alloc(16, 4) >>> 0;
  try {
    new Uint8Array(memory.buffer, bytesPtr, src.length).set(src);
    new Uint8Array(memory.buffer, errPtr, 16).fill(0);
    const handle = ex.wasmcm_parse_v2(bytesPtr, src.length, errPtr) >>> 0;
    if (handle === 0) {
      const dv = new DataView(memory.buffer);
      const tag = dv.getUint32(errPtr, true);
      const msgLen = dv.getUint32(errPtr + 4, true);
      const msgPtr = dv.getUint32(errPtr + 8, true);
      let msg = `wasmcm_parse_v2 tag=${tag}`;
      if (msgLen > 0 && msgPtr !== 0) {
        msg += `: ${new TextDecoder().decode(new Uint8Array(memory.buffer, msgPtr, msgLen))}`;
      }
      throw new Error(msg);
    }
    return handle;
  } finally {
    ex.wasmcm_free(errPtr, 16);
    if (bytesPtr !== 0) cabiRealloc(bytesPtr, src.length, 1, 0);
  }
}
function errText3(e) {
  if (e instanceof Error) {
    let out = e.message;
    if (e.stack) out += `
${e.stack}`;
    if ("payload" in e) out += `
payload=${JSON.stringify(e.payload)}`;
    return out;
  }
  return String(e);
}
function assertOk(what) {
  return (resp) => {
    if (!resp.ok) {
      throw new Error(`fetch ${what}: HTTP ${resp.status} ${resp.statusText}`);
    }
    return resp;
  };
}
function describeContinuityErrorPayload(payloadVal) {
  try {
    return JSON.stringify(payloadVal, (_, v) => typeof v === "bigint" ? v.toString() + "n" : v);
  } catch {
    return String(payloadVal);
  }
}
function workloadIdToUuid(w) {
  const bytes = new Uint8Array(16);
  const dv = new DataView(bytes.buffer);
  dv.setBigUint64(0, BigInt(w.high), false);
  dv.setBigUint64(8, BigInt(w.low), false);
  return bytesToUuid(bytes);
}
function bytesToUuid(bytes) {
  const hex = Array.from(bytes).map((b) => b.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20, 32)}`;
}
function bytesToHex(bytes) {
  return Array.from(bytes).map((b) => b.toString(16).padStart(2, "0")).join("");
}
function decodeContinuityEnvelope(env) {
  expectTag(env, "record");
  return {
    body: decodeEnvelopeBody(getField(env, "body")),
    integrity: decodeIntegrity(getField(env, "integrity"))
  };
}
function decodeEnvelopeBody(body) {
  expectTag(body, "record");
  return {
    envelopeVersion: readU32(getField(body, "envelope-version")),
    profileVersion: { value: readU32(getField(getField(body, "profile-version"), "value")) },
    workloadId: decodeWorkloadId(getField(body, "workload-id")),
    sourceGeneration: { value: readU64(getField(getField(body, "source-generation"), "value")) },
    component: decodeComponentIdentity(getField(body, "component")),
    graphId: decodeOptionString(getField(body, "graph-id")),
    logicalState: decodeLogicalState(getField(body, "logical-state")),
    resourceState: decodeListOf(getField(body, "resource-state"), decodeResourceState),
    effectState: decodeListOf(getField(body, "effect-state"), decodeEffectState),
    capabilityRequirements: decodeListOf(getField(body, "capability-requirements"), decodeCapabilityRequirement),
    compatibilityRequirements: decodeListOf(getField(body, "compatibility-requirements"), decodeCompatibilityRequirement)
  };
}
function decodeWorkloadId(v) {
  return {
    high: readU64(getField(v, "high")),
    low: readU64(getField(v, "low"))
  };
}
function decodeComponentIdentity(v) {
  return {
    name: readString2(getField(v, "name")),
    version: readString2(getField(v, "version")),
    digest: decodeComponentDigest(getField(v, "digest"))
  };
}
function decodeComponentDigest(v) {
  expectTag(v, "variant");
  if (v.case === "blake3") return { tag: "blake3", val: readListOfU82(v.payload) };
  throw new Error(`component-digest: unknown case '${v.case}'`);
}
function decodeIntegrity(v) {
  expectTag(v, "variant");
  if (v.case === "blake3") return { tag: "blake3", val: readListOfU82(v.payload) };
  throw new Error(`integrity: unknown case '${v.case}'`);
}
function decodeLogicalState(v) {
  return {
    encoding: decodeLogicalEncoding(getField(v, "encoding")),
    bytes: readListOfU82(getField(v, "bytes"))
  };
}
function decodeLogicalEncoding(v) {
  expectTag(v, "variant");
  switch (v.case) {
    case "opaque":
    case "json":
    case "postcard":
    case "bincode":
    case "cbor":
      return { tag: v.case };
    case "custom":
      return { tag: "custom", val: readString2(v.payload) };
    default:
      throw new Error(`logical-encoding: unknown case '${v.case}'`);
  }
}
function decodeResourceState(v) {
  return {
    profile: readString2(getField(v, "profile")),
    logicalId: readString2(getField(v, "logical-id")),
    disposition: decodeDisposition(getField(v, "disposition")),
    profileState: readListOfU82(getField(v, "profile-state"))
  };
}
function decodeDisposition(v) {
  expectTag(v, "enum");
  return v.case;
}
function decodeEffectState(v) {
  return {
    operationId: readString2(getField(v, "operation-id")),
    profile: readString2(getField(v, "profile")),
    resourceId: readString2(getField(v, "resource-id")),
    status: decodeEnumCase(getField(v, "status")),
    idempotencyKey: decodeOptionString(getField(v, "idempotency-key")),
    replayPolicy: decodeEnumCase(getField(v, "replay-policy")),
    payload: readListOfU82(getField(v, "payload"))
  };
}
function decodeCapabilityRequirement(v) {
  return {
    name: readString2(getField(v, "name")),
    scope: decodeOptionString(getField(v, "scope")),
    claimsJson: readString2(getField(v, "claims-json"))
  };
}
function decodeCompatibilityRequirement(v) {
  return {
    feature: readString2(getField(v, "feature")),
    minimumVersion: decodeOptionString(getField(v, "minimum-version")),
    reason: decodeOptionString(getField(v, "reason"))
  };
}
function expectTag(v, tag) {
  if (!v || v.tag !== tag) {
    throw new Error(`expected value tag '${tag}', got ${JSON.stringify(v?.tag)}`);
  }
}
function getField(recordVal, name) {
  expectTag(recordVal, "record");
  const entry = recordVal.fields.find(([n]) => n === name);
  if (!entry) throw new Error(`record missing field '${name}' (have: ${recordVal.fields.map(([n]) => n).join(", ")})`);
  return entry[1];
}
function readU32(v) {
  if (v?.tag === "u32") return v.val;
  if (v?.tag === "s32") return v.val >>> 0;
  throw new Error(`expected u32, got ${JSON.stringify(v?.tag)}`);
}
function readU64(v) {
  if (v?.tag === "u64") return v.val;
  if (v?.tag === "s64") return BigInt.asUintN(64, v.val);
  throw new Error(`expected u64, got ${JSON.stringify(v?.tag)}`);
}
function readString2(v) {
  expectTag(v, "string");
  return v.val;
}
function readListOfU82(v) {
  expectTag(v, "list");
  const out = new Uint8Array(v.items.length);
  for (let i = 0; i < v.items.length; i++) {
    const item = v.items[i];
    if (item.tag === "u8") out[i] = item.val & 255;
    else if (item.tag === "s8") out[i] = item.val & 255;
    else throw new Error(`list<u8>: item ${i} tag=${item.tag}`);
  }
  return out;
}
function decodeOptionString(v) {
  expectTag(v, "option");
  if (v.payload === void 0) return void 0;
  return readString2(v.payload);
}
function decodeListOf(v, decodeElem) {
  expectTag(v, "list");
  return v.items.map(decodeElem);
}
function decodeEnumCase(v) {
  expectTag(v, "enum");
  return v.case;
}
function digestToWire(d) {
  return { algorithm: d.tag, digest: bytesToHex(d.val) };
}
function encodingToWire(e) {
  if (e.tag === "custom") return { kind: "custom", val: e.val };
  return { kind: e.tag };
}
function resourceToWire(r) {
  const out = {
    profile: r.profile,
    logical_id: r.logicalId,
    disposition: r.disposition
  };
  if (r.profileState && r.profileState.length > 0) {
    out.profile_state = Array.from(r.profileState);
  }
  return out;
}
function effectToWire(e) {
  const out = {
    operation_id: e.operationId,
    profile: e.profile,
    resource: e.resourceId,
    status: e.status,
    replay_policy: e.replayPolicy
  };
  if (e.idempotencyKey !== void 0) out.idempotency_key = e.idempotencyKey;
  if (e.payload && e.payload.length > 0) out.payload = Array.from(e.payload);
  return out;
}
function capabilityToWire(c) {
  const out = { name: c.name };
  if (c.scope !== void 0) out.scope = c.scope;
  if (c.claimsJson && c.claimsJson.length > 0) {
    out.claims = JSON.parse(c.claimsJson);
  }
  return out;
}
function compatibilityToWire(c) {
  const out = { feature: c.feature };
  if (c.minimumVersion !== void 0) out.minimum_version = c.minimumVersion;
  if (c.reason !== void 0) out.reason = c.reason;
  return out;
}
function bodyToWire(b) {
  const out = {
    envelope_version: b.envelopeVersion,
    profile_version: b.profileVersion.value,
    workload_id: workloadIdToUuid(b.workloadId),
    source_generation: Number(b.sourceGeneration.value),
    component: {
      name: b.component.name,
      version: b.component.version,
      digest: digestToWire(b.component.digest)
    },
    logical_state: {
      encoding: encodingToWire(b.logicalState.encoding),
      bytes: Array.from(b.logicalState.bytes)
    }
  };
  if (b.graphId !== void 0) out.graph_id = b.graphId;
  if (b.resourceState && b.resourceState.length > 0) {
    out.resource_state = b.resourceState.map(resourceToWire);
  }
  if (b.effectState && b.effectState.length > 0) {
    out.effect_state = b.effectState.map(effectToWire);
  }
  if (b.capabilityRequirements && b.capabilityRequirements.length > 0) {
    out.capability_requirements = b.capabilityRequirements.map(capabilityToWire);
  }
  if (b.compatibilityRequirements && b.compatibilityRequirements.length > 0) {
    out.compatibility_requirements = b.compatibilityRequirements.map(compatibilityToWire);
  }
  return out;
}
function envelopeWitToWire(e) {
  return {
    body: bodyToWire(e.body),
    integrity: digestToWire(e.integrity)
  };
}
function assertBigIntSafe(value, path, maxSafe) {
  if (typeof value === "bigint") {
    if (value < 0n || value > maxSafe) {
      throw new Error(
        `[browser-main] envelope field '${path}' has BigInt value ${value} that exceeds Number.MAX_SAFE_INTEGER (${Number.MAX_SAFE_INTEGER}). Converting to Number would lose precision.`
      );
    }
    return;
  }
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) {
      assertBigIntSafe(value[i], `${path}[${i}]`, maxSafe);
    }
    return;
  }
  if (value && typeof value === "object") {
    for (const [k, v] of Object.entries(value)) {
      assertBigIntSafe(v, `${path}.${k}`, maxSafe);
    }
  }
}
//# sourceMappingURL=data:application/json;base64,ewogICJ2ZXJzaW9uIjogMywKICAic291cmNlcyI6IFsiLi4vc3JjL3NoaW1zL2ZzLm1qcyIsICIuLi8uLi8uLi8uLi8uLi93YXNtb3MtaG9zdC1qcy9ub2RlX21vZHVsZXMvQHRlZ21lbnR1bS93YXNpLXBvbHlmaWxsL3NyYy93YXNpcDIvY29yZS90eXBlcy50cyIsICIuLi8uLi8uLi8uLi8uLi93YXNtb3MtaG9zdC1qcy9ub2RlX21vZHVsZXMvQHRlZ21lbnR1bS93YXNpLXBvbHlmaWxsL3NyYy9zaGFyZWQvZXJyb3JzLnRzIiwgIi4uLy4uLy4uLy4uLy4uL3dhc21vcy1ob3N0LWpzL25vZGVfbW9kdWxlcy9AdGVnbWVudHVtL3dhc2ktcG9seWZpbGwvc3JjL3dhc2lwMi9jb3JlL3BsdWdpbi1yZWdpc3RyeS50cyIsICIuLi8uLi8uLi8uLi8uLi93YXNtb3MtaG9zdC1qcy9ub2RlX21vZHVsZXMvQHRlZ21lbnR1bS93YXNpLXBvbHlmaWxsL3NyYy93YXNpcDIvY29yZS9yZXNvdXJjZS1jb250ZXh0LnRzIiwgIi4uLy4uLy4uLy4uLy4uL3dhc21vcy1ob3N0LWpzL25vZGVfbW9kdWxlcy9AdGVnbWVudHVtL3dhc2ktcG9seWZpbGwvc3JjL3dhc2lwMi9ydW50aW1lL3Byb3ZpZGVyLnRzIiwgIi4uLy4uLy4uLy4uLy4uL3dhc21vcy1ob3N0LWpzL25vZGVfbW9kdWxlcy9AdGVnbWVudHVtL3dhc2ktcG9seWZpbGwvZGlzdC9jaHVuay1QWjVBWTMyQy5qcyIsICIuLi8uLi8uLi8uLi8uLi93YXNtb3MtaG9zdC1qcy9ub2RlX21vZHVsZXMvQHRlZ21lbnR1bS93YXNpLXBvbHlmaWxsL3NyYy93YXNpcDIvcGx1Z2lucy9wbHVnaW4tYmFzZS50cyIsICIuLi8uLi8uLi8uLi8uLi93YXNtb3MtaG9zdC1qcy9ub2RlX21vZHVsZXMvQHRlZ21lbnR1bS93YXNpLXBvbHlmaWxsL3NyYy93YXNpcDIvcGx1Z2lucy9yYW5kb20vaW1wbC1jcnlwdG8udHMiLCAiLi4vLi4vLi4vLi4vLi4vd2FzbW9zLWhvc3QtanMvbm9kZV9tb2R1bGVzL0B0ZWdtZW50dW0vd2FzaS1wb2x5ZmlsbC9zcmMvd2FzaXAyL3BsdWdpbnMvcmFuZG9tL2ltcGwtaW5zZWN1cmUudHMiLCAiLi4vLi4vLi4vLi4vLi4vd2FzbW9zLWhvc3QtanMvbm9kZV9tb2R1bGVzL0B0ZWdtZW50dW0vd2FzaS1wb2x5ZmlsbC9zcmMvd2FzaXAyL3BsdWdpbnMvcmFuZG9tL2ltcGwtc2VlZGVkLnRzIiwgIi4uLy4uLy4uLy4uLy4uL3dhc21vcy1ob3N0LWpzL25vZGVfbW9kdWxlcy9AdGVnbWVudHVtL3dhc2ktcG9seWZpbGwvc3JjL3dhc2lwMi9wbHVnaW5zL3JhbmRvbS9wbHVnaW4udHMiLCAiLi4vLi4vLi4vLi4vLi4vd2FzbW9zLWhvc3QtanMvbm9kZV9tb2R1bGVzL0B0ZWdtZW50dW0vd2FzaS1wb2x5ZmlsbC9kaXN0L3dhc2lwMi9wbHVnaW5zL3JhbmRvbS9pbmRleC5qcyIsICIuLi8uLi8uLi8uLi8uLi93YXNtb3MtaG9zdC1qcy9ub2RlX21vZHVsZXMvQHRlZ21lbnR1bS93YXNpLXBvbHlmaWxsL3NyYy93YXNpcDIvcGx1Z2lucy9pby9wb2xsYWJsZS50cyIsICIuLi8uLi8uLi8uLi8uLi93YXNtb3MtaG9zdC1qcy9ub2RlX21vZHVsZXMvQHRlZ21lbnR1bS93YXNpLXBvbHlmaWxsL3NyYy93YXNpcDIvcGx1Z2lucy9jbG9ja3MvaW1wbC1wZXJmb3JtYW5jZS50cyIsICIuLi8uLi8uLi8uLi8uLi93YXNtb3MtaG9zdC1qcy9ub2RlX21vZHVsZXMvQHRlZ21lbnR1bS93YXNpLXBvbHlmaWxsL3NyYy93YXNpcDIvcGx1Z2lucy9jbG9ja3MvaW1wbC1kYXRlLnRzIiwgIi4uLy4uLy4uLy4uLy4uL3dhc21vcy1ob3N0LWpzL25vZGVfbW9kdWxlcy9AdGVnbWVudHVtL3dhc2ktcG9seWZpbGwvc3JjL3dhc2lwMi9wbHVnaW5zL2Nsb2Nrcy9pbXBsLXZpcnR1YWwudHMiLCAiLi4vLi4vLi4vLi4vLi4vd2FzbW9zLWhvc3QtanMvbm9kZV9tb2R1bGVzL0B0ZWdtZW50dW0vd2FzaS1wb2x5ZmlsbC9zcmMvd2FzaXAyL3BsdWdpbnMvY2xvY2tzL3BsdWdpbi50cyIsICIuLi8uLi8uLi8uLi8uLi93YXNtb3MtaG9zdC1qcy9ub2RlX21vZHVsZXMvQHRlZ21lbnR1bS93YXNpLXBvbHlmaWxsL2Rpc3Qvd2FzaXAyL3BsdWdpbnMvY2xvY2tzL2luZGV4LmpzIiwgIi4uLy4uLy4uLy4uLy4uL3dhc21vcy1ob3N0LWpzL25vZGVfbW9kdWxlcy9AdGVnbWVudHVtL3dhc2ktcG9seWZpbGwvc3JjL3dhc2lwMi9wbHVnaW5zL2lvL3N0cmVhbXMudHMiLCAiLi4vLi4vLi4vLi4vLi4vd2FzbW9zLWhvc3QtanMvbm9kZV9tb2R1bGVzL0B0ZWdtZW50dW0vd2FzaS1wb2x5ZmlsbC9zcmMvd2FzaXAyL3BsdWdpbnMvaW8vZXJyb3IudHMiLCAiLi4vLi4vLi4vLi4vLi4vd2FzbW9zLWhvc3QtanMvbm9kZV9tb2R1bGVzL0B0ZWdtZW50dW0vd2FzaS1wb2x5ZmlsbC9zcmMvd2FzaXAyL3BsdWdpbnMvaW8vcGx1Z2luLnRzIiwgIi4uLy4uLy4uLy4uLy4uL3dpdC1qcy1iaW5kZ2VuL2V4YW1wbGVzL3dhc21vcy1lbWJlZGRlci9zcmMvd2FzbWNtLXJ1bnRpbWUtZ3Vlc3QtbG9hZGVyLm1qcyIsICIuLi8uLi8uLi8uLi8uLi93aXQtanMtYmluZGdlbi9leGFtcGxlcy93YXNtb3MtZW1iZWRkZXIvc3JjL3RyYW5zcG9ydC1pbXBsLm1qcyIsICIuLi8uLi8uLi8uLi8uLi93aXQtanMtYmluZGdlbi9leGFtcGxlcy93YXNtb3MtZW1iZWRkZXIvc3JjL2VtYmVkZGVyLWNhbGxiYWNrcy1pbXBsLm1qcyIsICIuLi9zcmMvc2hpbXMvY3J5cHRvLm1qcyIsICIuLi8uLi8uLi8uLi8uLi93YXNtb3MtaG9zdC1qcy9zcmMvaHR0cC1wcm90b2NvbC50cyIsICIuLi8uLi8uLi8uLi8uLi93YXNtb3MtaG9zdC1qcy9zcmMvd2Vic29ja2V0LXByb3RvY29sLnRzIiwgIi4uLy4uLy4uLy4uLy4uL3dhc21vcy1ob3N0LWpzL25vZGVfbW9kdWxlcy9AdGVnbWVudHVtL3dhc2ktcG9seWZpbGwvc3JjL3dhc2lwMi9ydW50aW1lL3BhcnNlci50cyIsICIuLi8uLi8uLi8uLi8uLi93YXNtb3MtaG9zdC1qcy9ub2RlX21vZHVsZXMvQHRlZ21lbnR1bS93YXNpLXBvbHlmaWxsL3NyYy93YXNpcDIvcnVudGltZS9sb2FkZXIudHMiLCAiLi4vLi4vLi4vLi4vLi4vd2FzbW9zLWhvc3QtanMvbm9kZV9tb2R1bGVzL0B0ZWdtZW50dW0vd2FzaS1wb2x5ZmlsbC9zcmMvd2FzaXAyL3J1bnRpbWUvYmluZGdlbi50cyIsICIuLi8uLi8uLi8uLi8uLi93YXNtb3MtaG9zdC1qcy9ub2RlX21vZHVsZXMvQHRlZ21lbnR1bS93YXNpLXBvbHlmaWxsL3NyYy93YXNpcDIvcnVudGltZS9wcm92aWRlci1yZWdpc3RyeS50cyIsICIuLi8uLi8uLi8uLi8uLi93YXNtb3MtaG9zdC1qcy9ub2RlX21vZHVsZXMvQHRlZ21lbnR1bS93YXNpLXBvbHlmaWxsL3NyYy93YXNpcDIvcnVudGltZS9yZXNvdXJjZXMudHMiLCAiLi4vLi4vLi4vLi4vLi4vd2FzbW9zLWhvc3QtanMvbm9kZV9tb2R1bGVzL0B0ZWdtZW50dW0vd2FzaS1wb2x5ZmlsbC9zcmMvd2FzaXAyL3J1bnRpbWUvcG9saWN5LnRzIiwgIi4uLy4uLy4uLy4uLy4uL3dhc21vcy1ob3N0LWpzL25vZGVfbW9kdWxlcy9AdGVnbWVudHVtL3dhc2ktcG9seWZpbGwvc3JjL3dhc2lwMi9ydW50aW1lL3dyYXBwZXJzL2F1ZGl0LnRzIiwgIi4uLy4uLy4uLy4uLy4uL3dhc21vcy1ob3N0LWpzL25vZGVfbW9kdWxlcy9AdGVnbWVudHVtL3dhc2ktcG9seWZpbGwvc3JjL3dhc2lwMi9ydW50aW1lL3dyYXBwZXJzL21ldHJpY3MudHMiLCAiLi4vLi4vLi4vLi4vLi4vd2FzbW9zLWhvc3QtanMvbm9kZV9tb2R1bGVzL0B0ZWdtZW50dW0vd2FzaS1wb2x5ZmlsbC9zcmMvd2FzaXAyL3J1bnRpbWUvd3JhcHBlcnMvcmVwbGF5LnRzIiwgIi4uLy4uLy4uLy4uLy4uL3dhc21vcy1ob3N0LWpzL25vZGVfbW9kdWxlcy9AdGVnbWVudHVtL3dhc2ktcG9seWZpbGwvZGlzdC93YXNpcDIvaW5kZXguanMiLCAiLi4vLi4vLi4vLi4vLi4vd2FzbW9zLWhvc3QtanMvc3JjL2NhcHMudHMiLCAiLi4vLi4vLi4vLi4vLi4vd2FzbW9zLWhvc3QtanMvc3JjL21hcnNoYWwudHMiLCAiLi4vLi4vLi4vLi4vLi4vd2FzbW9zLWhvc3QtanMvc3JjL2t2LXByb3RvY29sLnRzIiwgIi4uLy4uLy4uLy4uLy4uL3dhc21vcy1ob3N0LWpzL3NyYy9jb250aW51aXR5LWZlbmNlLnRzIiwgIi4uLy4uLy4uLy4uLy4uL3dhc21vcy1ob3N0LWpzL3NyYy9jb250aW51aXR5LXByb3RvY29sLnRzIiwgIi4uLy4uLy4uLy4uLy4uL3dhc21vcy1ob3N0LWpzL3NyYy9ob3N0LWpzLnRzIiwgIi4uLy4uL2UyZS1ub2RlLXRvLXdhc210aW1lL3NyYy9jb2RlYy5tanMiLCAiLi4vLi4vZTJlLW5vZGUtdG8td2FzbXRpbWUvc3JjL2NvbnRpbnVpdHktcHJvdmlkZXIubWpzIiwgIi4uL3NyYy9icm93c2VyLW1haW4ubWpzIl0sCiAgInNvdXJjZXNDb250ZW50IjogWyIvLyBCcm93c2VyIGJ1bmRsZSBzaGltIGZvciBgbm9kZTpmcy9wcm9taXNlc2AgLyBgZnMvcHJvbWlzZXNgLlxuLy9cbi8vIFNvdXJjZXMgb2YgdGhlIG9mZmVuZGluZyBzdGF0aWMvZHluYW1pYyBpbXBvcnRzOlxuLy9cbi8vICAgKiBgfi9naXQvd2l0LWpzLWJpbmRnZW4vZXhhbXBsZXMvd2FzbW9zLWVtYmVkZGVyL3NyYy93YXNtY20tcnVudGltZS1ndWVzdC1sb2FkZXIubWpzYFxuLy8gICAgIHN0YXRpY2FsbHkgaW1wb3J0cyBgcmVhZEZpbGVgIGZvciBhIGhlbHBlciAoYHJlYWRSdW50aW1lR3Vlc3RCeXRlc2ApXG4vLyAgICAgdGhlIGJyb3dzZXIgZmxvdyBuZXZlciBjYWxscyBcdTIwMTQgdGhlIGJyb3dzZXIgbWFpbiBmaWxlIGxvYWRzIGJ5dGVzIHZpYVxuLy8gICAgIGBmZXRjaCgpYCBhbmQgaGFuZHMgdGhlbSB0byBgYm9vdFJ1bnRpbWVHdWVzdChieXRlcylgIGRpcmVjdGx5LlxuLy8gICAqIGBAdGVnbWVudHVtL3dhc2ktcG9seWZpbGwvZGlzdC9jaHVuay0qLmpzYCBoYXMgYGF3YWl0IGltcG9ydCgnZnMvcHJvbWlzZXMnKWBcbi8vICAgICBpbnNpZGUgaXRzIGBpbnRyb3NwZWN0RmlsZWAgLyBgd3JpdGVNYW5pZmVzdGAgaGVscGVycyBcdTIwMTQgbmVpdGhlciBpc1xuLy8gICAgIHJlYWNoYWJsZSBmcm9tIHRoZSBjb3VudGVyIHdvcmtsb2FkIChpbnRyb3NwZWN0aW9uIGlzbid0IGludm9rZWQsIG5vXG4vLyAgICAgbWFuaWZlc3QgaXMgd3JpdHRlbiksIGJ1dCBlc2J1aWxkIHN0aWxsIGhhcyB0byByZXNvbHZlIHRoZW0uXG4vL1xuLy8gZXNidWlsZCBpbiBgcGxhdGZvcm06ICdicm93c2VyJ2AgY2Fubm90IHJlc29sdmUgYG5vZGU6KmAgYnVpbHRpbnMgbm9yIHRoZVxuLy8gYmFyZSBgZnMvcHJvbWlzZXNgIGFsaWFzLCBzbyB0aGUgYnVpbGQgY29uZmlnIGFsaWFzZXMgYm90aCBzcGVjaWZpZXJzIHRvXG4vLyB0aGlzIGZpbGUuIFdlIGV4cG9ydCBhIHNtYWxsIHN1cmZhY2Ugb2YgdGhyb3dpbmcgc3R1YnMgXHUyMDE0IGlmIGEgY29kZSBwYXRoXG4vLyBldmVyIHJlYWNoZXMgb25lIHdlIHdhbnQgYSBsb3VkLCBvYnZpb3VzIGRpYWdub3N0aWMgcmF0aGVyIHRoYW4gc2lsZW50XG4vLyBjb3JydXB0aW9uLiBLZXB0IGFzIGFuIEVTIG1vZHVsZSB3aXRoIG5hbWVkICsgZGVmYXVsdCBleHBvcnRzIGJlY2F1c2Vcbi8vIHdhc2ktcG9seWZpbGwgdXNlcyBib3RoIGNhbGwgc2hhcGVzIChgZnMucmVhZEZpbGVgLCBgZnMud3JpdGVGaWxlYCkuXG5cbmZ1bmN0aW9uIHVuYXZhaWxhYmxlKG5hbWUpIHtcbiAgcmV0dXJuICgpID0+IHtcbiAgICB0aHJvdyBuZXcgRXJyb3IoXG4gICAgICBgYnJvd3Nlci1zaGltL2ZzOiAke25hbWV9KCkgaXMgdW5hdmFpbGFibGUgaW4gdGhlIGJyb3dzZXIgYnVuZGxlLiBgICtcbiAgICAgICAgXCJMb2FkIGJ5dGVzIHZpYSBmZXRjaCgpIGluc3RlYWQuIFRoaXMgc2hpbSBhbGlhc2VzIG5vZGU6ZnMvcHJvbWlzZXMgXCIgK1xuICAgICAgICBcInNvIHVudXNlZCBzdGF0aWMvZHluYW1pYyBpbXBvcnRzIGluIHdhc2ktcG9seWZpbGwgYW5kIHRoZSBzaGFyZWQgXCIgK1xuICAgICAgICBcInJ1bnRpbWUtZ3Vlc3QgbG9hZGVyIGRvbid0IGJyZWFrIGJ1bmRsaW5nLlwiLFxuICAgICk7XG4gIH07XG59XG5cbmV4cG9ydCBjb25zdCByZWFkRmlsZSA9IHVuYXZhaWxhYmxlKFwicmVhZEZpbGVcIik7XG5leHBvcnQgY29uc3Qgd3JpdGVGaWxlID0gdW5hdmFpbGFibGUoXCJ3cml0ZUZpbGVcIik7XG5leHBvcnQgY29uc3Qgc3RhdCA9IHVuYXZhaWxhYmxlKFwic3RhdFwiKTtcbmV4cG9ydCBjb25zdCByZWFkZGlyID0gdW5hdmFpbGFibGUoXCJyZWFkZGlyXCIpO1xuZXhwb3J0IGNvbnN0IG1rZGlyID0gdW5hdmFpbGFibGUoXCJta2RpclwiKTtcbmV4cG9ydCBjb25zdCBvcGVuID0gdW5hdmFpbGFibGUoXCJvcGVuXCIpO1xuXG4vLyBEZWZhdWx0IGV4cG9ydCBtaXJyb3JzIE5vZGUncyBgZnMvcHJvbWlzZXNgIHNoYXBlIGVub3VnaCB0aGF0XG4vLyBgaW1wb3J0IGZzIGZyb20gJ2ZzL3Byb21pc2VzJzsgZnMucmVhZEZpbGUoLi4uKWAgYWxzbyB0aHJvd3Mgd2l0aCBvdXJcbi8vIGNsZWFyIG1lc3NhZ2UgaW5zdGVhZCBvZiBUeXBlRXJyb3ItaW5nIG9uIHVuZGVmaW5lZC5cbmV4cG9ydCBkZWZhdWx0IHtcbiAgcmVhZEZpbGUsXG4gIHdyaXRlRmlsZSxcbiAgc3RhdCxcbiAgcmVhZGRpcixcbiAgbWtkaXIsXG4gIG9wZW4sXG59O1xuIiwgIi8qKlxuICogQ29yZSB0eXBlIGRlZmluaXRpb25zIGZvciB0aGUgV0FTSVAyIHBvbHlmaWxsXG4gKi9cblxuLyoqXG4gKiBSZXByZXNlbnRzIGEgV0FTSSBpbnRlcmZhY2UgaWRlbnRpZmllclxuICovXG5leHBvcnQgaW50ZXJmYWNlIFdhc2lJbnRlcmZhY2Uge1xuICAvKiogUGFja2FnZSBuYW1lLCBlLmcuLCBcIndhc2k6cmFuZG9tXCIgKi9cbiAgcGFja2FnZTogc3RyaW5nXG4gIC8qKiBJbnRlcmZhY2UgbmFtZSwgZS5nLiwgXCJyYW5kb21cIiAqL1xuICBuYW1lOiBzdHJpbmdcbiAgLyoqIFNlbWFudGljIHZlcnNpb24sIGUuZy4sIFwiMC4yLjBcIiAqL1xuICB2ZXJzaW9uOiBzdHJpbmdcbn1cblxuLyoqXG4gKiBDb25maWd1cmF0aW9uIGZvciBhIHNwZWNpZmljIHBsdWdpbiBpbnN0YW5jZVxuICpcbiAqIFBsdWdpbnMgbWF5IGRlZmluZSBhZGRpdGlvbmFsIGNvbmZpZ3VyYXRpb24gcHJvcGVydGllcyBiZXlvbmQgdGhlIGJhc2Ugb25lcy5cbiAqL1xuZXhwb3J0IGludGVyZmFjZSBQbHVnaW5Db25maWcge1xuICAvKiogV2hpY2ggaW1wbGVtZW50YXRpb24gdG8gdXNlIChlLmcuLCBcImNyeXB0b1wiLCBcIm1lbW9yeVwiLCBcIm9wZnNcIikgKi9cbiAgaW1wbGVtZW50YXRpb24/OiBzdHJpbmdcbiAgLyoqIEltcGxlbWVudGF0aW9uLXNwZWNpZmljIGNvbmZpZ3VyYXRpb24gKi9cbiAgb3B0aW9ucz86IFJlY29yZDxzdHJpbmcsIHVua25vd24+XG4gIC8qKlxuICAgKiBQZXItcG9seWZpbGwgcmVzb3VyY2UgY29udGV4dCAoaW5qZWN0ZWQgYnkgdGhlIFBvbHlmaWxsKS4gUGx1Z2lucyBzY29wZVxuICAgKiBzaGFyZWQgc3RhdGUgKGhhbmRsZSB0YWJsZXMsIGJhY2tpbmcgc3RvcmVzKSB0byB0aGlzIHNvIGl0IGlzIGlzb2xhdGVkXG4gICAqIGJldHdlZW4gcG9seWZpbGxzLiBBYnNlbnQgZm9yIHN0YW5kYWxvbmUgcGx1Z2luIHVzZSAoZmFsbHMgYmFjayB0byBnbG9iYWwpLlxuICAgKi9cbiAgY29udGV4dD86IGltcG9ydCgnLi9yZXNvdXJjZS1jb250ZXh0LmpzJykuUmVzb3VyY2VDb250ZXh0XG4gIC8qKiBBbGxvdyBhZGRpdGlvbmFsIGltcGxlbWVudGF0aW9uLXNwZWNpZmljIHByb3BlcnRpZXMgKi9cbiAgW2tleTogc3RyaW5nXTogdW5rbm93blxufVxuXG4vKipcbiAqIEEgcGx1Z2luIGluc3RhbmNlIHByb3ZpZGVzIHRoZSBhY3R1YWwgV0FTSSBpbnRlcmZhY2UgaW1wbGVtZW50YXRpb25cbiAqL1xuZXhwb3J0IGludGVyZmFjZSBQbHVnaW5JbnN0YW5jZSB7XG4gIC8qKiBHZXQgdGhlIGltcG9ydHMgb2JqZWN0IGZvciBXZWJBc3NlbWJseSBpbnN0YW50aWF0aW9uICovXG4gIGdldEltcG9ydHMoKTogUmVjb3JkPHN0cmluZywgdW5rbm93bj5cbiAgLyoqIENsZWFuIHVwIGFueSByZXNvdXJjZXMgaGVsZCBieSB0aGlzIGluc3RhbmNlICovXG4gIGRlc3Ryb3koKTogdm9pZFxufVxuXG4vKipcbiAqIEZhY3RvcnkgZnVuY3Rpb24gZm9yIGNyZWF0aW5nIGltcGxlbWVudGF0aW9uIGluc3RhbmNlc1xuICovXG5leHBvcnQgdHlwZSBJbXBsZW1lbnRhdGlvbkZhY3RvcnkgPSAoY29uZmlnOiBQbHVnaW5Db25maWcpID0+IFBsdWdpbkluc3RhbmNlXG5cbi8qKlxuICogQW4gaW1wbGVtZW50YXRpb24gcHJvdmlkZXMgYSBzcGVjaWZpYyBiYWNrZW5kIGZvciBhIFdBU0kgaW50ZXJmYWNlXG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgSW1wbGVtZW50YXRpb24ge1xuICAvKiogSHVtYW4tcmVhZGFibGUgbmFtZSAqL1xuICBuYW1lOiBzdHJpbmdcbiAgLyoqIERlc2NyaXB0aW9uIG9mIHRoaXMgaW1wbGVtZW50YXRpb24gKi9cbiAgZGVzY3JpcHRpb246IHN0cmluZ1xuICAvKiogRmFjdG9yeSB0byBjcmVhdGUgaW5zdGFuY2VzICovXG4gIGNyZWF0ZTogSW1wbGVtZW50YXRpb25GYWN0b3J5XG59XG5cbi8qKlxuICogQSBwbHVnaW4gbWFuYWdlcyBtdWx0aXBsZSBpbXBsZW1lbnRhdGlvbnMgb2YgYSBzaW5nbGUgV0FTSSBpbnRlcmZhY2VcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBXYXNpUGx1Z2luIHtcbiAgLyoqIFRoZSBXQVNJIGludGVyZmFjZSB0aGlzIHBsdWdpbiBpbXBsZW1lbnRzICovXG4gIHdpdEludGVyZmFjZTogV2FzaUludGVyZmFjZVxuICAvKiogQXZhaWxhYmxlIGltcGxlbWVudGF0aW9ucyBrZXllZCBieSBuYW1lICovXG4gIGltcGxlbWVudGF0aW9uczogTWFwPHN0cmluZywgSW1wbGVtZW50YXRpb24+XG4gIC8qKiBEZWZhdWx0IGltcGxlbWVudGF0aW9uIG5hbWUgKi9cbiAgZGVmYXVsdEltcGxlbWVudGF0aW9uOiBzdHJpbmdcbiAgLyoqIENyZWF0ZSBhIHBsdWdpbiBpbnN0YW5jZSB3aXRoIHRoZSBnaXZlbiBjb25maWd1cmF0aW9uICovXG4gIGNyZWF0ZShjb25maWc6IFBsdWdpbkNvbmZpZyk6IFBsdWdpbkluc3RhbmNlXG59XG5cbi8qKlxuICogUG9saWN5IGRldGVybWluZXMgd2hhdCBpbnRlcmZhY2VzIGFyZSBhbGxvd2VkIGFuZCBob3cgdGhleSdyZSBjb25maWd1cmVkXG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgUG9saWN5IHtcbiAgLyoqIENoZWNrIGlmIGFuIGludGVyZmFjZSBpcyBhbGxvd2VkICovXG4gIGFsbG93KGlmYWNlOiBXYXNpSW50ZXJmYWNlKTogYm9vbGVhblxuICAvKiogR2V0IGNvbmZpZ3VyYXRpb24gZm9yIGFuIGludGVyZmFjZSAqL1xuICBjb25maWd1cmUoaWZhY2U6IFdhc2lJbnRlcmZhY2UpOiBQbHVnaW5Db25maWdcbn1cblxuLyoqXG4gKiBPdmVycmlkZSBjb25maWd1cmF0aW9uIGZvciBhIHNwZWNpZmljIHBsdWdpblxuICovXG5leHBvcnQgaW50ZXJmYWNlIFBsdWdpbk92ZXJyaWRlIHtcbiAgLyoqIEludGVyZmFjZSB0byBvdmVycmlkZSAqL1xuICBpbnRlcmZhY2U6IFdhc2lJbnRlcmZhY2UgfCBzdHJpbmdcbiAgLyoqIEltcGxlbWVudGF0aW9uIHRvIHVzZSAqL1xuICBpbXBsZW1lbnRhdGlvbj86IHN0cmluZ1xuICAvKiogSW1wbGVtZW50YXRpb24tc3BlY2lmaWMgb3B0aW9ucyAqL1xuICBvcHRpb25zPzogUmVjb3JkPHN0cmluZywgdW5rbm93bj5cbiAgLyoqIFdoZXRoZXIgdGhpcyBpbnRlcmZhY2UgaXMgZW5hYmxlZCAqL1xuICBlbmFibGVkPzogYm9vbGVhblxufVxuXG4vKipcbiAqIENvbmZpZ3VyYXRpb24gZm9yIGNyZWF0aW5nIGEgUG9seWZpbGwgaW5zdGFuY2VcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBQb2x5ZmlsbENvbmZpZyB7XG4gIC8qKiBQbHVnaW4gb3ZlcnJpZGVzICovXG4gIHBsdWdpbnM/OiBQbHVnaW5PdmVycmlkZVtdXG4gIC8qKiBDdXN0b20gcG9saWN5IChvdmVycmlkZXMgcGx1Z2lucyBpZiBib3RoIHByb3ZpZGVkKSAqL1xuICBwb2xpY3k/OiBQb2xpY3lcbiAgLyoqXG4gICAqIERlZmF1bHQgamNvIGNvbXBhdGliaWxpdHkgbW9kZSBmb3IgZ2V0SW1wb3J0cyAoZGVmYXVsdDogZmFsc2UpLlxuICAgKiBQZXItY2FsbCBgR2V0SW1wb3J0c09wdGlvbnMuamNvQ29tcGF0YCBvdmVycmlkZXMgdGhpcy5cbiAgICovXG4gIGpjb0NvbXBhdD86IGJvb2xlYW5cbiAgLyoqXG4gICAqIFBsdWdpbiByZWdpc3RyeSB0byB1c2UuIERlZmF1bHRzIHRvIHRoZSBzaGFyZWQgZ2xvYmFsIHJlZ2lzdHJ5OyBwYXNzIGFcbiAgICogcHJpdmF0ZSBgUGx1Z2luUmVnaXN0cnlgIGZvciBhbiBpc29sYXRlZCBzZXR1cCAodGVzdHMsIG11bHRpLXRlbmFudCkgdGhhdFxuICAgKiBkb2VzIG5vdCBzaGFyZSBwbHVnaW5zIHdpdGggb3RoZXIgcG9seWZpbGxzLlxuICAgKi9cbiAgcmVnaXN0cnk/OiBpbXBvcnQoJy4vcGx1Z2luLXJlZ2lzdHJ5LmpzJykuUGx1Z2luUmVnaXN0cnlcbiAgLyoqXG4gICAqIFJlc291cmNlIGNvbnRleHQgZm9yIHBlci1wb2x5ZmlsbCBwbHVnaW4gc3RhdGUgKGhhbmRsZSB0YWJsZXMsIGJhY2tpbmdcbiAgICogc3RvcmVzKS4gRWFjaCBQb2x5ZmlsbCBjcmVhdGVzIGl0cyBvd24gYnkgZGVmYXVsdCwgc28gcGx1Z2luIHN0YXRlIGlzXG4gICAqIGlzb2xhdGVkIGJldHdlZW4gcG9seWZpbGxzOyBwYXNzIGFuIGV4cGxpY2l0IGNvbnRleHQgdG8gc2hhcmUgaXQuXG4gICAqL1xuICBjb250ZXh0PzogaW1wb3J0KCcuL3Jlc291cmNlLWNvbnRleHQuanMnKS5SZXNvdXJjZUNvbnRleHRcbn1cblxuLyoqXG4gKiBQYXJzZSBhIFdJVCBpbnRlcmZhY2Ugc3RyaW5nIGludG8gY29tcG9uZW50c1xuICogRm9ybWF0OiBcIm5hbWVzcGFjZTpwYWNrYWdlL2ludGVyZmFjZUB2ZXJzaW9uXCIgb3IgXCJuYW1lc3BhY2U6cGFja2FnZUB2ZXJzaW9uXCJcbiAqXG4gKiBBbnkgbmFtZXNwYWNlIGlzIGFjY2VwdGVkLCBub3QganVzdCBgd2FzaTpgIOKAlCBzbyBjdXN0b20gaG9zdCBpbnRlcmZhY2VzXG4gKiAoZS5nLiBgb3Blbm1jdDpwbGF0Zm9ybS9vYmplY3QtcmVnaXN0cnlAMC4xLjBgKSByZXNvbHZlIHRocm91Z2ggdGhlIHJlZ2lzdHJ5XG4gKiBhbmQge0BsaW5rIFBvbHlmaWxsLmZvckludGVyZmFjZXN9IHRoZSBzYW1lIHdheSBzdGFuZGFyZCBXQVNJIG9uZXMgZG8uXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBwYXJzZUludGVyZmFjZVN0cmluZyhzdHI6IHN0cmluZyk6IFdhc2lJbnRlcmZhY2Uge1xuICAvLyBNYXRjaCBwYXR0ZXJucyBsaWtlOlxuICAvLyAtIHdhc2k6cmFuZG9tL3JhbmRvbUAwLjIuMFxuICAvLyAtIHdhc2k6Y2xvY2tzL21vbm90b25pYy1jbG9ja0AwLjIuMFxuICAvLyAtIHdhc2k6ZmlsZXN5c3RlbUAwLjIuMFxuICAvLyAtIG9wZW5tY3Q6cGxhdGZvcm0vb2JqZWN0LXJlZ2lzdHJ5QDAuMS4wXG4gIGNvbnN0IG1hdGNoID0gc3RyLm1hdGNoKC9eKFteL0A6XSs6W14vQF0rKSg/OlxcLyhbXkBdKykpP0AoLispJC8pXG4gIGlmICghbWF0Y2gpIHtcbiAgICB0aHJvdyBuZXcgRXJyb3IoYEludmFsaWQgV0lUIGludGVyZmFjZSBzdHJpbmc6ICR7c3RyfWApXG4gIH1cblxuICBjb25zdCBbLCBwa2csIG5hbWUsIHZlcnNpb25dID0gbWF0Y2hcbiAgcmV0dXJuIHtcbiAgICBwYWNrYWdlOiBwa2chLFxuICAgIG5hbWU6IG5hbWUgPz8gcGtnIS5zcGxpdCgnOicpWzFdISxcbiAgICB2ZXJzaW9uOiB2ZXJzaW9uISxcbiAgfVxufVxuXG4vKipcbiAqIFZlcnNpb24taW5kZXBlbmRlbnQga2V5IGZvciBhIFdBU0kgaW50ZXJmYWNlIChgcGFja2FnZS9uYW1lYCkuXG4gKlxuICogVGhlIGNhbm9uaWNhbCBrZXkgdXNlZCB0byBpbmRleC9tYXRjaCBpbnRlcmZhY2VzIHdoZW4gdGhlIHZlcnNpb24gaXMgbm90XG4gKiBzaWduaWZpY2FudCDigJQgZS5nLiByZWdpc3RyeS9wb2xpY3kvaW5zdGFuY2UgbG9va3Vwcy4gQ2VudHJhbGl6ZXMgdGhlXG4gKiBgJHtwa2d9LyR7bmFtZX1gIGZvcm11bGEgdGhhdCB3YXMgaW5saW5lZCBhY3Jvc3MgdGhlIGNvZGViYXNlLiBVc2VcbiAqIHtAbGluayBmb3JtYXRJbnRlcmZhY2VTdHJpbmd9IHdoZW4gdGhlIHZlcnNpb24gbXVzdCBiZSBpbmNsdWRlZC5cbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIGludGVyZmFjZUtleShpZmFjZTogV2FzaUludGVyZmFjZSk6IHN0cmluZyB7XG4gIHJldHVybiBgJHtpZmFjZS5wYWNrYWdlfS8ke2lmYWNlLm5hbWV9YFxufVxuXG4vKipcbiAqIEZvcm1hdCBhIFdBU0kgaW50ZXJmYWNlIGFzIGEgc3RyaW5nXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBmb3JtYXRJbnRlcmZhY2VTdHJpbmcoaWZhY2U6IFdhc2lJbnRlcmZhY2UpOiBzdHJpbmcge1xuICBjb25zdCBiYXNlTmFtZSA9IGlmYWNlLnBhY2thZ2Uuc3BsaXQoJzonKVsxXVxuICBpZiAoaWZhY2UubmFtZSA9PT0gYmFzZU5hbWUpIHtcbiAgICByZXR1cm4gYCR7aWZhY2UucGFja2FnZX1AJHtpZmFjZS52ZXJzaW9ufWBcbiAgfVxuICByZXR1cm4gYCR7aWZhY2UucGFja2FnZX0vJHtpZmFjZS5uYW1lfUAke2lmYWNlLnZlcnNpb259YFxufVxuXG4vKipcbiAqIENoZWNrIGlmIHR3byBpbnRlcmZhY2VzIG1hdGNoIChwYWNrYWdlIGFuZCBuYW1lLCB2ZXJzaW9uIG1heSBkaWZmZXIpXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBpbnRlcmZhY2VNYXRjaGVzKFxuICBhOiBXYXNpSW50ZXJmYWNlLFxuICBiOiBXYXNpSW50ZXJmYWNlLFxuICBjaGVja1ZlcnNpb24gPSBmYWxzZVxuKTogYm9vbGVhbiB7XG4gIGNvbnN0IHBhY2thZ2VNYXRjaCA9IGEucGFja2FnZSA9PT0gYi5wYWNrYWdlXG4gIGNvbnN0IG5hbWVNYXRjaCA9IGEubmFtZSA9PT0gYi5uYW1lXG4gIGlmICghY2hlY2tWZXJzaW9uKSB7XG4gICAgcmV0dXJuIHBhY2thZ2VNYXRjaCAmJiBuYW1lTWF0Y2hcbiAgfVxuICByZXR1cm4gcGFja2FnZU1hdGNoICYmIG5hbWVNYXRjaCAmJiBhLnZlcnNpb24gPT09IGIudmVyc2lvblxufVxuIiwgIi8qKlxuICogRXJyb3IgdHlwZXMgZm9yIHRoZSBXQVNJUDIgcG9seWZpbGxcbiAqL1xuXG4vKipcbiAqIFdBU0kgZXJyb3IgY29kZXMgZm9sbG93aW5nIHRoZSBXQVNJIFByZXZpZXcgMiBzcGVjaWZpY2F0aW9uXG4gKi9cbmV4cG9ydCBlbnVtIFdhc2lFcnJvckNvZGUge1xuICAvKiogT3BlcmF0aW9uIHN1Y2NlZWRlZCAqL1xuICBTdWNjZXNzID0gMCxcbiAgLyoqIEFjY2VzcyBkZW5pZWQgKi9cbiAgQWNjZXNzID0gMSxcbiAgLyoqIFJlc291cmNlIHdvdWxkIGJsb2NrICovXG4gIFdvdWxkQmxvY2sgPSAyLFxuICAvKiogQ29ubmVjdGlvbiBhYm9ydGVkICovXG4gIENvbm5lY3Rpb25BYm9ydGVkID0gMyxcbiAgLyoqIENvbm5lY3Rpb24gcmVmdXNlZCAqL1xuICBDb25uZWN0aW9uUmVmdXNlZCA9IDQsXG4gIC8qKiBDb25uZWN0aW9uIHJlc2V0ICovXG4gIENvbm5lY3Rpb25SZXNldCA9IDUsXG4gIC8qKiBSZXNvdXJjZSBleGlzdHMgKi9cbiAgRXhpc3QgPSA2LFxuICAvKiogSW52YWxpZCBhcmd1bWVudCAqL1xuICBJbnZhbGlkID0gNyxcbiAgLyoqIEludmFsaWQgc2VlayAqL1xuICBJbnZhbGlkU2VlayA9IDgsXG4gIC8qKiBJcyBhIGRpcmVjdG9yeSAqL1xuICBJc0RpcmVjdG9yeSA9IDksXG4gIC8qKiBNZXNzYWdlIHNpemUgKi9cbiAgTWVzc2FnZVNpemUgPSAxMCxcbiAgLyoqIE5hbWUgdG9vIGxvbmcgKi9cbiAgTmFtZVRvb0xvbmcgPSAxMSxcbiAgLyoqIE5vIGVudGl0eSAqL1xuICBOb0VudHJ5ID0gMTIsXG4gIC8qKiBOb3QgYSBkaXJlY3RvcnkgKi9cbiAgTm90RGlyZWN0b3J5ID0gMTMsXG4gIC8qKiBEaXJlY3Rvcnkgbm90IGVtcHR5ICovXG4gIE5vdEVtcHR5ID0gMTQsXG4gIC8qKiBOb3QgcmVjb3ZlcmFibGUgKi9cbiAgTm90UmVjb3ZlcmFibGUgPSAxNSxcbiAgLyoqIFVuc3VwcG9ydGVkIG9wZXJhdGlvbiAqL1xuICBVbnN1cHBvcnRlZCA9IDE2LFxuICAvKiogT3V0IG9mIG1lbW9yeSAqL1xuICBPdXRPZk1lbW9yeSA9IDE3LFxuICAvKiogUGVybWlzc2lvbiBkZW5pZWQgKi9cbiAgUGVybWlzc2lvbkRlbmllZCA9IDE4LFxuICAvKiogUGlwZSBjbG9zZWQgKi9cbiAgUGlwZSA9IDE5LFxuICAvKiogUmVhZCBvbmx5IGZpbGUgc3lzdGVtICovXG4gIFJlYWRPbmx5ID0gMjAsXG4gIC8qKiBSZXNvdXJjZSBidXN5ICovXG4gIEJ1c3kgPSAyMSxcbiAgLyoqIFRpbWVkIG91dCAqL1xuICBUaW1lZE91dCA9IDIyLFxuICAvKiogVG9vIG1hbnkgbGlua3MgKi9cbiAgVG9vTWFueUxpbmtzID0gMjMsXG4gIC8qKiBDcm9zcyBkZXZpY2UgKi9cbiAgQ3Jvc3NEZXZpY2UgPSAyNCxcbn1cblxuLyoqXG4gKiBCYXNlIGVycm9yIGNsYXNzIGZvciBXQVNJIGVycm9yc1xuICovXG5leHBvcnQgY2xhc3MgV2FzaUVycm9yIGV4dGVuZHMgRXJyb3Ige1xuICByZWFkb25seSBjb2RlOiBXYXNpRXJyb3JDb2RlXG5cbiAgY29uc3RydWN0b3IoY29kZTogV2FzaUVycm9yQ29kZSwgbWVzc2FnZT86IHN0cmluZykge1xuICAgIHN1cGVyKG1lc3NhZ2UgPz8gV2FzaUVycm9yLm1lc3NhZ2VGb3JDb2RlKGNvZGUpKVxuICAgIHRoaXMubmFtZSA9ICdXYXNpRXJyb3InXG4gICAgdGhpcy5jb2RlID0gY29kZVxuICB9XG5cbiAgc3RhdGljIG1lc3NhZ2VGb3JDb2RlKGNvZGU6IFdhc2lFcnJvckNvZGUpOiBzdHJpbmcge1xuICAgIHN3aXRjaCAoY29kZSkge1xuICAgICAgY2FzZSBXYXNpRXJyb3JDb2RlLlN1Y2Nlc3M6XG4gICAgICAgIHJldHVybiAnT3BlcmF0aW9uIHN1Y2NlZWRlZCdcbiAgICAgIGNhc2UgV2FzaUVycm9yQ29kZS5BY2Nlc3M6XG4gICAgICAgIHJldHVybiAnQWNjZXNzIGRlbmllZCdcbiAgICAgIGNhc2UgV2FzaUVycm9yQ29kZS5Xb3VsZEJsb2NrOlxuICAgICAgICByZXR1cm4gJ1Jlc291cmNlIHdvdWxkIGJsb2NrJ1xuICAgICAgY2FzZSBXYXNpRXJyb3JDb2RlLkNvbm5lY3Rpb25BYm9ydGVkOlxuICAgICAgICByZXR1cm4gJ0Nvbm5lY3Rpb24gYWJvcnRlZCdcbiAgICAgIGNhc2UgV2FzaUVycm9yQ29kZS5Db25uZWN0aW9uUmVmdXNlZDpcbiAgICAgICAgcmV0dXJuICdDb25uZWN0aW9uIHJlZnVzZWQnXG4gICAgICBjYXNlIFdhc2lFcnJvckNvZGUuQ29ubmVjdGlvblJlc2V0OlxuICAgICAgICByZXR1cm4gJ0Nvbm5lY3Rpb24gcmVzZXQnXG4gICAgICBjYXNlIFdhc2lFcnJvckNvZGUuRXhpc3Q6XG4gICAgICAgIHJldHVybiAnUmVzb3VyY2UgYWxyZWFkeSBleGlzdHMnXG4gICAgICBjYXNlIFdhc2lFcnJvckNvZGUuSW52YWxpZDpcbiAgICAgICAgcmV0dXJuICdJbnZhbGlkIGFyZ3VtZW50J1xuICAgICAgY2FzZSBXYXNpRXJyb3JDb2RlLkludmFsaWRTZWVrOlxuICAgICAgICByZXR1cm4gJ0ludmFsaWQgc2VlaydcbiAgICAgIGNhc2UgV2FzaUVycm9yQ29kZS5Jc0RpcmVjdG9yeTpcbiAgICAgICAgcmV0dXJuICdJcyBhIGRpcmVjdG9yeSdcbiAgICAgIGNhc2UgV2FzaUVycm9yQ29kZS5NZXNzYWdlU2l6ZTpcbiAgICAgICAgcmV0dXJuICdNZXNzYWdlIHNpemUnXG4gICAgICBjYXNlIFdhc2lFcnJvckNvZGUuTmFtZVRvb0xvbmc6XG4gICAgICAgIHJldHVybiAnTmFtZSB0b28gbG9uZydcbiAgICAgIGNhc2UgV2FzaUVycm9yQ29kZS5Ob0VudHJ5OlxuICAgICAgICByZXR1cm4gJ05vIHN1Y2ggZmlsZSBvciBkaXJlY3RvcnknXG4gICAgICBjYXNlIFdhc2lFcnJvckNvZGUuTm90RGlyZWN0b3J5OlxuICAgICAgICByZXR1cm4gJ05vdCBhIGRpcmVjdG9yeSdcbiAgICAgIGNhc2UgV2FzaUVycm9yQ29kZS5Ob3RFbXB0eTpcbiAgICAgICAgcmV0dXJuICdEaXJlY3Rvcnkgbm90IGVtcHR5J1xuICAgICAgY2FzZSBXYXNpRXJyb3JDb2RlLk5vdFJlY292ZXJhYmxlOlxuICAgICAgICByZXR1cm4gJ05vdCByZWNvdmVyYWJsZSdcbiAgICAgIGNhc2UgV2FzaUVycm9yQ29kZS5VbnN1cHBvcnRlZDpcbiAgICAgICAgcmV0dXJuICdVbnN1cHBvcnRlZCBvcGVyYXRpb24nXG4gICAgICBjYXNlIFdhc2lFcnJvckNvZGUuT3V0T2ZNZW1vcnk6XG4gICAgICAgIHJldHVybiAnT3V0IG9mIG1lbW9yeSdcbiAgICAgIGNhc2UgV2FzaUVycm9yQ29kZS5QZXJtaXNzaW9uRGVuaWVkOlxuICAgICAgICByZXR1cm4gJ1Blcm1pc3Npb24gZGVuaWVkJ1xuICAgICAgY2FzZSBXYXNpRXJyb3JDb2RlLlBpcGU6XG4gICAgICAgIHJldHVybiAnQnJva2VuIHBpcGUnXG4gICAgICBjYXNlIFdhc2lFcnJvckNvZGUuUmVhZE9ubHk6XG4gICAgICAgIHJldHVybiAnUmVhZC1vbmx5IGZpbGUgc3lzdGVtJ1xuICAgICAgY2FzZSBXYXNpRXJyb3JDb2RlLkJ1c3k6XG4gICAgICAgIHJldHVybiAnUmVzb3VyY2UgYnVzeSdcbiAgICAgIGNhc2UgV2FzaUVycm9yQ29kZS5UaW1lZE91dDpcbiAgICAgICAgcmV0dXJuICdPcGVyYXRpb24gdGltZWQgb3V0J1xuICAgICAgY2FzZSBXYXNpRXJyb3JDb2RlLlRvb01hbnlMaW5rczpcbiAgICAgICAgcmV0dXJuICdUb28gbWFueSBsaW5rcydcbiAgICAgIGNhc2UgV2FzaUVycm9yQ29kZS5Dcm9zc0RldmljZTpcbiAgICAgICAgcmV0dXJuICdDcm9zcy1kZXZpY2UgbGluaydcbiAgICAgIGRlZmF1bHQ6XG4gICAgICAgIHJldHVybiBgVW5rbm93biBlcnJvciAoJHtjb2RlfSlgXG4gICAgfVxuICB9XG59XG5cbi8qKlxuICogRXJyb3IgdGhyb3duIHdoZW4gYSByZXF1aXJlZCBwbHVnaW4gaXMgbm90IGZvdW5kXG4gKi9cbmV4cG9ydCBjbGFzcyBQbHVnaW5Ob3RGb3VuZEVycm9yIGV4dGVuZHMgRXJyb3Ige1xuICByZWFkb25seSBpbnRlcmZhY2U6IHN0cmluZ1xuXG4gIGNvbnN0cnVjdG9yKGludGVyZmFjZU5hbWU6IHN0cmluZykge1xuICAgIHN1cGVyKGBQbHVnaW4gbm90IGZvdW5kIGZvciBpbnRlcmZhY2U6ICR7aW50ZXJmYWNlTmFtZX1gKVxuICAgIHRoaXMubmFtZSA9ICdQbHVnaW5Ob3RGb3VuZEVycm9yJ1xuICAgIHRoaXMuaW50ZXJmYWNlID0gaW50ZXJmYWNlTmFtZVxuICB9XG59XG5cbi8qKlxuICogRXJyb3IgdGhyb3duIHdoZW4gYW4gaW50ZXJmYWNlIGlzIG5vdCBhbGxvd2VkIGJ5IHBvbGljeVxuICovXG5leHBvcnQgY2xhc3MgUG9saWN5RGVuaWVkRXJyb3IgZXh0ZW5kcyBFcnJvciB7XG4gIHJlYWRvbmx5IGludGVyZmFjZTogc3RyaW5nXG5cbiAgY29uc3RydWN0b3IoaW50ZXJmYWNlTmFtZTogc3RyaW5nKSB7XG4gICAgc3VwZXIoYEludGVyZmFjZSBkZW5pZWQgYnkgcG9saWN5OiAke2ludGVyZmFjZU5hbWV9YClcbiAgICB0aGlzLm5hbWUgPSAnUG9saWN5RGVuaWVkRXJyb3InXG4gICAgdGhpcy5pbnRlcmZhY2UgPSBpbnRlcmZhY2VOYW1lXG4gIH1cbn1cblxuLyoqXG4gKiBFcnJvciB0aHJvd24gd2hlbiBhbiBpbXBsZW1lbnRhdGlvbiBpcyBub3QgZm91bmRcbiAqL1xuZXhwb3J0IGNsYXNzIEltcGxlbWVudGF0aW9uTm90Rm91bmRFcnJvciBleHRlbmRzIEVycm9yIHtcbiAgcmVhZG9ubHkgaW50ZXJmYWNlOiBzdHJpbmdcbiAgcmVhZG9ubHkgaW1wbGVtZW50YXRpb246IHN0cmluZ1xuXG4gIGNvbnN0cnVjdG9yKGludGVyZmFjZU5hbWU6IHN0cmluZywgaW1wbGVtZW50YXRpb25OYW1lOiBzdHJpbmcpIHtcbiAgICBzdXBlcihcbiAgICAgIGBJbXBsZW1lbnRhdGlvbiBcIiR7aW1wbGVtZW50YXRpb25OYW1lfVwiIG5vdCBmb3VuZCBmb3IgaW50ZXJmYWNlOiAke2ludGVyZmFjZU5hbWV9YFxuICAgIClcbiAgICB0aGlzLm5hbWUgPSAnSW1wbGVtZW50YXRpb25Ob3RGb3VuZEVycm9yJ1xuICAgIHRoaXMuaW50ZXJmYWNlID0gaW50ZXJmYWNlTmFtZVxuICAgIHRoaXMuaW1wbGVtZW50YXRpb24gPSBpbXBsZW1lbnRhdGlvbk5hbWVcbiAgfVxufVxuXG4vKipcbiAqIEVycm9yIHRocm93biB3aGVuIGEgbWFuaWZlc3QgaXMgaW52YWxpZFxuICovXG5leHBvcnQgY2xhc3MgTWFuaWZlc3RFcnJvciBleHRlbmRzIEVycm9yIHtcbiAgY29uc3RydWN0b3IobWVzc2FnZTogc3RyaW5nKSB7XG4gICAgc3VwZXIoYEludmFsaWQgbWFuaWZlc3Q6ICR7bWVzc2FnZX1gKVxuICAgIHRoaXMubmFtZSA9ICdNYW5pZmVzdEVycm9yJ1xuICB9XG59XG4iLCAiLyoqXG4gKiBQbHVnaW4gcmVnaXN0cnkgZm9yIG1hbmFnaW5nIFdBU0kgaW50ZXJmYWNlIGltcGxlbWVudGF0aW9uc1xuICovXG5cbmltcG9ydCB0eXBlIHsgV2FzaUludGVyZmFjZSwgV2FzaVBsdWdpbiB9IGZyb20gJy4vdHlwZXMuanMnXG5pbXBvcnQgeyBmb3JtYXRJbnRlcmZhY2VTdHJpbmcsIGludGVyZmFjZU1hdGNoZXMsIGludGVyZmFjZUtleSB9IGZyb20gJy4vdHlwZXMuanMnXG5pbXBvcnQgeyBQbHVnaW5Ob3RGb3VuZEVycm9yIH0gZnJvbSAnLi4vLi4vc2hhcmVkL2Vycm9ycy5qcydcblxuLyoqXG4gKiBSZWdpc3RyeSBmb3IgV0FTSSBwbHVnaW5zXG4gKlxuICogTWFuYWdlcyByZWdpc3RyYXRpb24gYW5kIGxvb2t1cCBvZiBwbHVnaW5zIHRoYXQgaW1wbGVtZW50IFdBU0kgaW50ZXJmYWNlcy5cbiAqIFN1cHBvcnRzIGxhenkgbG9hZGluZyBvZiBwbHVnaW5zIHZpYSBmYWN0b3J5IGZ1bmN0aW9ucy5cbiAqXG4gKiBQZXJmb3JtYW5jZSBvcHRpbWl6YXRpb25zOlxuICogLSBWZXJzaW9uLWFnbm9zdGljIGxvb2t1cCBjYWNoZSB0byBhdm9pZCBPKG4pIGl0ZXJhdGlvblxuICogLSBEaXJlY3Qga2V5IGxvb2t1cHMgZm9yIHJlZ2lzdGVyZWQgcGx1Z2luc1xuICovXG5leHBvcnQgY2xhc3MgUGx1Z2luUmVnaXN0cnkge1xuICBwcml2YXRlIHBsdWdpbnM6IE1hcDxzdHJpbmcsIFdhc2lQbHVnaW4+ID0gbmV3IE1hcCgpXG4gIHByaXZhdGUgbGF6eUxvYWRlcnM6IE1hcDxzdHJpbmcsICgpID0+IFByb21pc2U8V2FzaVBsdWdpbj4+ID0gbmV3IE1hcCgpXG4gIC8qKiBDYWNoZSBmb3IgdmVyc2lvbi1hZ25vc3RpYyBsb29rdXBzIChrZXkgd2l0aG91dCB2ZXJzaW9uIC0+IHBsdWdpbikgKi9cbiAgcHJpdmF0ZSBsb29rdXBDYWNoZTogTWFwPHN0cmluZywgV2FzaVBsdWdpbj4gPSBuZXcgTWFwKClcblxuICAvKipcbiAgICogUmVnaXN0ZXIgYSBwbHVnaW4gZm9yIGEgV0FTSSBpbnRlcmZhY2VcbiAgICovXG4gIHJlZ2lzdGVyKHBsdWdpbjogV2FzaVBsdWdpbik6IHZvaWQge1xuICAgIGNvbnN0IGtleSA9IHRoaXMubWFrZUtleShwbHVnaW4ud2l0SW50ZXJmYWNlKVxuICAgIHRoaXMucGx1Z2lucy5zZXQoa2V5LCBwbHVnaW4pXG4gICAgLy8gUmVtb3ZlIGFueSBsYXp5IGxvYWRlciBpZiB3ZSBoYXZlIHRoZSByZWFsIHBsdWdpblxuICAgIHRoaXMubGF6eUxvYWRlcnMuZGVsZXRlKGtleSlcbiAgICAvLyBDbGVhciBsb29rdXAgY2FjaGUgc2luY2UgcmVnaXN0cmF0aW9uIGNoYW5nZWRcbiAgICB0aGlzLmxvb2t1cENhY2hlLmNsZWFyKClcbiAgfVxuXG4gIC8qKlxuICAgKiBSZWdpc3RlciBhIGxhenkgbG9hZGVyIGZvciBhIHBsdWdpblxuICAgKlxuICAgKiBUaGUgbG9hZGVyIHdpbGwgYmUgY2FsbGVkIHdoZW4gdGhlIHBsdWdpbiBpcyBmaXJzdCByZXF1ZXN0ZWQuXG4gICAqIFRoaXMgZW5hYmxlcyB0cmVlLXNoYWtpbmcgb2YgdW51c2VkIHBsdWdpbnMuXG4gICAqL1xuICByZWdpc3RlckxhenkoXG4gICAgaWZhY2U6IFdhc2lJbnRlcmZhY2UsXG4gICAgbG9hZGVyOiAoKSA9PiBQcm9taXNlPFdhc2lQbHVnaW4+XG4gICk6IHZvaWQge1xuICAgIGNvbnN0IGtleSA9IHRoaXMubWFrZUtleShpZmFjZSlcbiAgICBpZiAoIXRoaXMucGx1Z2lucy5oYXMoa2V5KSkge1xuICAgICAgdGhpcy5sYXp5TG9hZGVycy5zZXQoa2V5LCBsb2FkZXIpXG4gICAgfVxuICB9XG5cbiAgLyoqXG4gICAqIEdldCBhIHBsdWdpbiBmb3IgYSBXQVNJIGludGVyZmFjZVxuICAgKlxuICAgKiBSZXR1cm5zIHVuZGVmaW5lZCBpZiBubyBwbHVnaW4gaXMgcmVnaXN0ZXJlZCBmb3IgdGhlIGludGVyZmFjZS5cbiAgICogV2lsbCBsb2FkIGxhenkgcGx1Z2lucyBpZiBhIGxvYWRlciBpcyByZWdpc3RlcmVkLlxuICAgKlxuICAgKiBVc2VzIGEgbG9va3VwIGNhY2hlIHRvIGF2b2lkIE8obikgaXRlcmF0aW9uIGZvciByZXBlYXRlZCBsb29rdXBzLlxuICAgKi9cbiAgYXN5bmMgZ2V0KGlmYWNlOiBXYXNpSW50ZXJmYWNlKTogUHJvbWlzZTxXYXNpUGx1Z2luIHwgdW5kZWZpbmVkPiB7XG4gICAgY29uc3Qga2V5ID0gdGhpcy5tYWtlS2V5KGlmYWNlKVxuXG4gICAgLy8gQ2hlY2sgZm9yIGRpcmVjdGx5IHJlZ2lzdGVyZWQgcGx1Z2luXG4gICAgY29uc3QgcGx1Z2luID0gdGhpcy5wbHVnaW5zLmdldChrZXkpXG4gICAgaWYgKHBsdWdpbikge1xuICAgICAgcmV0dXJuIHBsdWdpblxuICAgIH1cblxuICAgIC8vIENoZWNrIGZvciBsYXp5IGxvYWRlclxuICAgIGNvbnN0IGxvYWRlciA9IHRoaXMubGF6eUxvYWRlcnMuZ2V0KGtleSlcbiAgICBpZiAobG9hZGVyKSB7XG4gICAgICBjb25zdCBsb2FkZWRQbHVnaW4gPSBhd2FpdCBsb2FkZXIoKVxuICAgICAgdGhpcy5wbHVnaW5zLnNldChrZXksIGxvYWRlZFBsdWdpbilcbiAgICAgIHRoaXMubGF6eUxvYWRlcnMuZGVsZXRlKGtleSlcbiAgICAgIC8vIENsZWFyIGNhY2hlIHNpbmNlIHdlIGFkZGVkIGEgbmV3IHBsdWdpblxuICAgICAgdGhpcy5sb29rdXBDYWNoZS5jbGVhcigpXG4gICAgICByZXR1cm4gbG9hZGVkUGx1Z2luXG4gICAgfVxuXG4gICAgcmV0dXJuIHRoaXMucmVzb2x2ZVZlcnNpb25BZ25vc3RpYyhpZmFjZSlcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgYSBwbHVnaW4gc3luY2hyb25vdXNseSAob25seSB3b3JrcyBmb3IgYWxyZWFkeS1sb2FkZWQgcGx1Z2lucylcbiAgICpcbiAgICogVXNlcyBhIGxvb2t1cCBjYWNoZSB0byBhdm9pZCBPKG4pIGl0ZXJhdGlvbiBmb3IgcmVwZWF0ZWQgbG9va3Vwcy5cbiAgICovXG4gIGdldFN5bmMoaWZhY2U6IFdhc2lJbnRlcmZhY2UpOiBXYXNpUGx1Z2luIHwgdW5kZWZpbmVkIHtcbiAgICAvLyBEaXJlY3QgbG9va3VwIGZpcnN0IChtb3N0IGNvbW1vbiBjYXNlKVxuICAgIGNvbnN0IHBsdWdpbiA9IHRoaXMucGx1Z2lucy5nZXQodGhpcy5tYWtlS2V5KGlmYWNlKSlcbiAgICBpZiAocGx1Z2luKSB7XG4gICAgICByZXR1cm4gcGx1Z2luXG4gICAgfVxuICAgIHJldHVybiB0aGlzLnJlc29sdmVWZXJzaW9uQWdub3N0aWMoaWZhY2UpXG4gIH1cblxuICAvKipcbiAgICogUmVzb2x2ZSBhIHBsdWdpbiBpZ25vcmluZyB0aGUgdmVyc2lvbiBzdWZmaXgsIHVzaW5nIChhbmQgcG9wdWxhdGluZykgdGhlXG4gICAqIGxvb2t1cCBjYWNoZSB0byBhdm9pZCByZXBlYXRlZCBPKG4pIHNjYW5zLiBTaGFyZWQgYnkgZ2V0IGFuZCBnZXRTeW5jLlxuICAgKi9cbiAgcHJpdmF0ZSByZXNvbHZlVmVyc2lvbkFnbm9zdGljKFxuICAgIGlmYWNlOiBXYXNpSW50ZXJmYWNlXG4gICk6IFdhc2lQbHVnaW4gfCB1bmRlZmluZWQge1xuICAgIGNvbnN0IGNhY2hlS2V5ID0gaW50ZXJmYWNlS2V5KGlmYWNlKVxuICAgIGNvbnN0IGNhY2hlZCA9IHRoaXMubG9va3VwQ2FjaGUuZ2V0KGNhY2hlS2V5KVxuICAgIGlmIChjYWNoZWQpIHtcbiAgICAgIHJldHVybiBjYWNoZWRcbiAgICB9XG5cbiAgICBmb3IgKGNvbnN0IFssIHJlZ2lzdGVyZWRQbHVnaW5dIG9mIHRoaXMucGx1Z2lucykge1xuICAgICAgaWYgKGludGVyZmFjZU1hdGNoZXMoaWZhY2UsIHJlZ2lzdGVyZWRQbHVnaW4ud2l0SW50ZXJmYWNlLCBmYWxzZSkpIHtcbiAgICAgICAgdGhpcy5sb29rdXBDYWNoZS5zZXQoY2FjaGVLZXksIHJlZ2lzdGVyZWRQbHVnaW4pXG4gICAgICAgIHJldHVybiByZWdpc3RlcmVkUGx1Z2luXG4gICAgICB9XG4gICAgfVxuXG4gICAgcmV0dXJuIHVuZGVmaW5lZFxuICB9XG5cbiAgLyoqXG4gICAqIEdldCBhIHBsdWdpbiBvciB0aHJvdyBpZiBub3QgZm91bmRcbiAgICovXG4gIGFzeW5jIGdldE9yVGhyb3coaWZhY2U6IFdhc2lJbnRlcmZhY2UpOiBQcm9taXNlPFdhc2lQbHVnaW4+IHtcbiAgICBjb25zdCBwbHVnaW4gPSBhd2FpdCB0aGlzLmdldChpZmFjZSlcbiAgICBpZiAoIXBsdWdpbikge1xuICAgICAgdGhyb3cgbmV3IFBsdWdpbk5vdEZvdW5kRXJyb3IoZm9ybWF0SW50ZXJmYWNlU3RyaW5nKGlmYWNlKSlcbiAgICB9XG4gICAgcmV0dXJuIHBsdWdpblxuICB9XG5cbiAgLyoqXG4gICAqIENoZWNrIGlmIGEgcGx1Z2luIGlzIHJlZ2lzdGVyZWQgZm9yIGFuIGludGVyZmFjZVxuICAgKi9cbiAgaGFzKGlmYWNlOiBXYXNpSW50ZXJmYWNlKTogYm9vbGVhbiB7XG4gICAgY29uc3Qga2V5ID0gdGhpcy5tYWtlS2V5KGlmYWNlKVxuICAgIHJldHVybiB0aGlzLnBsdWdpbnMuaGFzKGtleSkgfHwgdGhpcy5sYXp5TG9hZGVycy5oYXMoa2V5KVxuICB9XG5cbiAgLyoqXG4gICAqIExpc3QgYWxsIHJlZ2lzdGVyZWQgcGx1Z2luc1xuICAgKi9cbiAgbGlzdCgpOiBXYXNpUGx1Z2luW10ge1xuICAgIHJldHVybiBBcnJheS5mcm9tKHRoaXMucGx1Z2lucy52YWx1ZXMoKSlcbiAgfVxuXG4gIC8qKlxuICAgKiBMaXN0IGFsbCByZWdpc3RlcmVkIGludGVyZmFjZSBrZXlzIChpbmNsdWRpbmcgbGF6eSBsb2FkZXJzKVxuICAgKi9cbiAgbGlzdEludGVyZmFjZXMoKTogV2FzaUludGVyZmFjZVtdIHtcbiAgICBjb25zdCBpbnRlcmZhY2VzOiBXYXNpSW50ZXJmYWNlW10gPSBbXVxuXG4gICAgZm9yIChjb25zdCBwbHVnaW4gb2YgdGhpcy5wbHVnaW5zLnZhbHVlcygpKSB7XG4gICAgICBpbnRlcmZhY2VzLnB1c2gocGx1Z2luLndpdEludGVyZmFjZSlcbiAgICB9XG5cbiAgICAvLyBOb3RlOiBXZSBjYW4ndCBsaXN0IGxhenkgbG9hZGVyIGludGVyZmFjZXMgd2l0aG91dCB0aGUgZnVsbCBwbHVnaW5cbiAgICAvLyBCdXQgd2Ugc3RvcmVkIHRoZSBpbnRlcmZhY2UgaW4gdGhlIGtleVxuXG4gICAgcmV0dXJuIGludGVyZmFjZXNcbiAgfVxuXG4gIC8qKlxuICAgKiBSZW1vdmUgYSBwbHVnaW5cbiAgICovXG4gIHVucmVnaXN0ZXIoaWZhY2U6IFdhc2lJbnRlcmZhY2UpOiBib29sZWFuIHtcbiAgICBjb25zdCBrZXkgPSB0aGlzLm1ha2VLZXkoaWZhY2UpXG4gICAgY29uc3QgaGFkUGx1Z2luID0gdGhpcy5wbHVnaW5zLmRlbGV0ZShrZXkpXG4gICAgY29uc3QgaGFkTG9hZGVyID0gdGhpcy5sYXp5TG9hZGVycy5kZWxldGUoa2V5KVxuICAgIC8vIEludmFsaWRhdGUgY2FjaGUgc2luY2UgcGx1Z2luIGxpc3QgY2hhbmdlZFxuICAgIGlmIChoYWRQbHVnaW4gfHwgaGFkTG9hZGVyKSB7XG4gICAgICB0aGlzLmxvb2t1cENhY2hlLmNsZWFyKClcbiAgICB9XG4gICAgcmV0dXJuIGhhZFBsdWdpbiB8fCBoYWRMb2FkZXJcbiAgfVxuXG4gIC8qKlxuICAgKiBDbGVhciBhbGwgcmVnaXN0ZXJlZCBwbHVnaW5zXG4gICAqL1xuICBjbGVhcigpOiB2b2lkIHtcbiAgICB0aGlzLnBsdWdpbnMuY2xlYXIoKVxuICAgIHRoaXMubGF6eUxvYWRlcnMuY2xlYXIoKVxuICAgIHRoaXMubG9va3VwQ2FjaGUuY2xlYXIoKVxuICB9XG5cbiAgLyoqXG4gICAqIEdldCB0aGUgbnVtYmVyIG9mIHJlZ2lzdGVyZWQgcGx1Z2luc1xuICAgKi9cbiAgZ2V0IHNpemUoKTogbnVtYmVyIHtcbiAgICByZXR1cm4gdGhpcy5wbHVnaW5zLnNpemUgKyB0aGlzLmxhenlMb2FkZXJzLnNpemVcbiAgfVxuXG4gIHByaXZhdGUgbWFrZUtleShpZmFjZTogV2FzaUludGVyZmFjZSk6IHN0cmluZyB7XG4gICAgLy8gS2V5IGJ5IHBhY2thZ2UvbmFtZSB3aXRob3V0IHZlcnNpb24gdG8gYWxsb3cgdmVyc2lvbiBmbGV4aWJpbGl0eVxuICAgIHJldHVybiBpbnRlcmZhY2VLZXkoaWZhY2UpXG4gIH1cbn1cblxuLyoqXG4gKiBHbG9iYWwgcGx1Z2luIHJlZ2lzdHJ5IHNpbmdsZXRvblxuICpcbiAqIFRoaXMgaXMgdGhlIGRlZmF1bHQgcmVnaXN0cnkgdXNlZCBieSB0aGUgUG9seWZpbGwgY2xhc3MuXG4gKiBQbHVnaW5zIGNhbiByZWdpc3RlciB0aGVtc2VsdmVzIGhlcmUgb24gaW1wb3J0LlxuICovXG5leHBvcnQgY29uc3QgZ2xvYmFsUmVnaXN0cnkgPSBuZXcgUGx1Z2luUmVnaXN0cnkoKVxuXG4vKipcbiAqIFJlZ2lzdGVyIGEgcGx1Z2luIGluIHRoZSBnbG9iYWwgcmVnaXN0cnlcbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIHJlZ2lzdGVyUGx1Z2luKHBsdWdpbjogV2FzaVBsdWdpbik6IHZvaWQge1xuICBnbG9iYWxSZWdpc3RyeS5yZWdpc3RlcihwbHVnaW4pXG59XG5cbi8qKlxuICogUmVnaXN0ZXIgYSBsYXp5IHBsdWdpbiBsb2FkZXIgaW4gdGhlIGdsb2JhbCByZWdpc3RyeVxuICovXG5leHBvcnQgZnVuY3Rpb24gcmVnaXN0ZXJMYXp5UGx1Z2luKFxuICBpZmFjZTogV2FzaUludGVyZmFjZSxcbiAgbG9hZGVyOiAoKSA9PiBQcm9taXNlPFdhc2lQbHVnaW4+XG4pOiB2b2lkIHtcbiAgZ2xvYmFsUmVnaXN0cnkucmVnaXN0ZXJMYXp5KGlmYWNlLCBsb2FkZXIpXG59XG4iLCAiLyoqXG4gKiBQZXItcG9seWZpbGwgcmVzb3VyY2UgY29udGV4dC5cbiAqXG4gKiBNYW55IHBsdWdpbnMga2VlcCBoYW5kbGUgdGFibGVzIC8gYmFja2luZyBzdG9yZXMgaW4gbW9kdWxlLWxldmVsIHNpbmdsZXRvbnMsXG4gKiB3aGljaCBtZWFucyB0d28gYFBvbHlmaWxsYCBpbnN0YW5jZXMgd291bGQgc2hhcmUgdGhhdCBzdGF0ZSAoaGFuZGxlXG4gKiBjb2xsaXNpb25zLCBjcm9zcy10ZW5hbnQgZGF0YSBsZWFrYWdlKS4gQSBgUmVzb3VyY2VDb250ZXh0YCBpcyBhIHBlci1wb2x5ZmlsbFxuICogYmFnIG9mIHN1Y2ggc3RhdGU6IGVhY2ggYFBvbHlmaWxsYCBvd25zIG9uZSBhbmQgaW5qZWN0cyBpdCBpbnRvIGV2ZXJ5IHBsdWdpblxuICogYGNyZWF0ZShjb25maWcpYCBjYWxsLCBzbyBhIHBsdWdpbiBzY29wZXMgaXRzIHN0YXRlIHRvIHRoZSBjb250ZXh0IHJhdGhlciB0aGFuXG4gKiBhIHByb2Nlc3MgZ2xvYmFsLlxuICpcbiAqIFRoZSBjb250ZXh0IGlzIGEgZ2VuZXJpYyBrZXllZCBsYXp5LWNhY2hlIHNvIGVhY2ggcGx1Z2luIGRlZmluZXMgYW5kIG93bnMgaXRzXG4gKiBvd24gcmVzb3VyY2Uga2V5IChubyBjZW50cmFsIGNvdXBsaW5nKTogcGx1Z2lucyB0aGF0IG5lZWQgdG8gKnNoYXJlKiBhXG4gKiByZXNvdXJjZSBhY3Jvc3MgaW50ZXJmYWNlcyAoZS5nLiB0aGUgdGhyZWUgd2FzaTprZXl2YWx1ZSBpbnRlcmZhY2VzKSBzaW1wbHlcbiAqIHVzZSB0aGUgc2FtZSBleHBvcnRlZCBrZXkuXG4gKlxuICogU3RhbmRhbG9uZSBwbHVnaW4gdXNhZ2UgdGhhdCBwYXNzZXMgbm8gY29udGV4dCBmYWxscyBiYWNrIHRvXG4gKiB7QGxpbmsgZ2xvYmFsUmVzb3VyY2VDb250ZXh0fSwgcHJlc2VydmluZyB0aGUgaGlzdG9yaWNhbCBzaGFyZWQtc2luZ2xldG9uXG4gKiBiZWhhdmlvci5cbiAqL1xuZXhwb3J0IGNsYXNzIFJlc291cmNlQ29udGV4dCB7XG4gIHByaXZhdGUgcmVhZG9ubHkgcmVzb3VyY2VzID0gbmV3IE1hcDxzeW1ib2wsIHVua25vd24+KClcblxuICAvKipcbiAgICogR2V0IHRoZSByZXNvdXJjZSBmb3IgYGtleWAsIGNyZWF0aW5nIGl0IHdpdGggYGZhY3RvcnlgIG9uIGZpcnN0IGFjY2Vzcy5cbiAgICovXG4gIGdldDxUPihrZXk6IHN5bWJvbCwgZmFjdG9yeTogKCkgPT4gVCk6IFQge1xuICAgIGxldCB2YWx1ZSA9IHRoaXMucmVzb3VyY2VzLmdldChrZXkpXG4gICAgaWYgKHZhbHVlID09PSB1bmRlZmluZWQpIHtcbiAgICAgIHZhbHVlID0gZmFjdG9yeSgpXG4gICAgICB0aGlzLnJlc291cmNlcy5zZXQoa2V5LCB2YWx1ZSlcbiAgICB9XG4gICAgcmV0dXJuIHZhbHVlIGFzIFRcbiAgfVxuXG4gIC8qKiBXaGV0aGVyIGEgcmVzb3VyY2UgaGFzIGJlZW4gY3JlYXRlZCBmb3IgYGtleWAuICovXG4gIGhhcyhrZXk6IHN5bWJvbCk6IGJvb2xlYW4ge1xuICAgIHJldHVybiB0aGlzLnJlc291cmNlcy5oYXMoa2V5KVxuICB9XG5cbiAgLyoqIFJlbW92ZSB0aGUgcmVzb3VyY2UgZm9yIGBrZXlgLCBpZiBhbnkuICovXG4gIGRlbGV0ZShrZXk6IHN5bWJvbCk6IHZvaWQge1xuICAgIHRoaXMucmVzb3VyY2VzLmRlbGV0ZShrZXkpXG4gIH1cblxuICAvKiogUmVtb3ZlIGFsbCByZXNvdXJjZXMgKGUuZy4gb24gcG9seWZpbGwgdGVhcmRvd24pLiAqL1xuICBjbGVhcigpOiB2b2lkIHtcbiAgICB0aGlzLnJlc291cmNlcy5jbGVhcigpXG4gIH1cbn1cblxuLyoqXG4gKiBQcm9jZXNzLWdsb2JhbCByZXNvdXJjZSBjb250ZXh0IHVzZWQgd2hlbiBubyBwZXItcG9seWZpbGwgY29udGV4dCBpcyBzdXBwbGllZFxuICogKHN0YW5kYWxvbmUgcGx1Z2luIGluc3RhbnRpYXRpb24pLiBNaXJyb3JzIHRoZSBwcmV2aW91cyBtb2R1bGUtc2luZ2xldG9uXG4gKiBiZWhhdmlvci5cbiAqL1xuZXhwb3J0IGNvbnN0IGdsb2JhbFJlc291cmNlQ29udGV4dCA9IG5ldyBSZXNvdXJjZUNvbnRleHQoKVxuXG4vKipcbiAqIFJlc29sdmUgdGhlIHJlc291cmNlIGNvbnRleHQgZnJvbSBhIHBsdWdpbiBjb25maWcsIGZhbGxpbmcgYmFjayB0byB0aGUgZ2xvYmFsXG4gKiBjb250ZXh0IHdoZW4gbm9uZSB3YXMgaW5qZWN0ZWQuXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBjb250ZXh0RnJvbUNvbmZpZyhjb25maWc6IHtcbiAgY29udGV4dD86IFJlc291cmNlQ29udGV4dFxufSk6IFJlc291cmNlQ29udGV4dCB7XG4gIHJldHVybiBjb25maWcuY29udGV4dCA/PyBnbG9iYWxSZXNvdXJjZUNvbnRleHRcbn1cbiIsICIvKipcbiAqIFByb3ZpZGVyIGJhc2UgdHlwZXMgZm9yIHRoZSBXQVNJUDIgcG9seWZpbGwgcnVudGltZVxuICpcbiAqIFByb3ZpZGVycyBhcmUgdGhlIGNvcmUgYWJzdHJhY3Rpb24gZm9yIGltcGxlbWVudGluZyBXQVNJIGludGVyZmFjZXMuXG4gKiBFYWNoIHByb3ZpZGVyIGltcGxlbWVudHMgYSBzcGVjaWZpYyBiYWNrZW5kIGZvciBhIFdBU0kgaW50ZXJmYWNlXG4gKiAoZS5nLiwgY3J5cHRvLndlYiBmb3IgcmFuZG9tLCBvcGZzIGZvciBmaWxlc3lzdGVtKS5cbiAqL1xuXG5pbXBvcnQgdHlwZSB7IFdhc2lJbnRlcmZhY2UsIFBvbGljeSwgUGx1Z2luQ29uZmlnIH0gZnJvbSAnLi4vY29yZS90eXBlcy5qcydcblxuLyoqXG4gKiBDYXBhYmlsaXR5IGZsYWdzIHRoYXQgYSBwcm92aWRlciBtYXkgc3VwcG9ydFxuICovXG5leHBvcnQgaW50ZXJmYWNlIENhcGFiaWxpdGllcyB7XG4gIC8qKiBXaGV0aGVyIHRoZSBwcm92aWRlciBzdXBwb3J0cyBzdHJlYW1pbmcgb3BlcmF0aW9ucyAqL1xuICBzdHJlYW1pbmc/OiBib29sZWFuXG4gIC8qKiBXaGV0aGVyIHRoZSBwcm92aWRlciBzdXBwb3J0cyBzZWVraW5nICovXG4gIHNlZWs/OiBib29sZWFuXG4gIC8qKiBXaGV0aGVyIHRoZSBwcm92aWRlciBzdXBwb3J0cyBhc3luYyBvcGVyYXRpb25zICovXG4gIGFzeW5jPzogYm9vbGVhblxuICAvKiogV2hldGhlciB0aGUgcHJvdmlkZXIgc3VwcG9ydHMgVURQICovXG4gIHVkcD86IGJvb2xlYW5cbiAgLyoqIFdoZXRoZXIgdGhlIHByb3ZpZGVyIHN1cHBvcnRzIFRDUCAqL1xuICB0Y3A/OiBib29sZWFuXG4gIC8qKiBXaGV0aGVyIHRoZSBwcm92aWRlciBzdXBwb3J0cyBETlMgKi9cbiAgZG5zPzogYm9vbGVhblxuICAvKiogV2hldGhlciB0aGUgcHJvdmlkZXIgaXMgcGVyc2lzdGVudCBhY3Jvc3Mgc2Vzc2lvbnMgKi9cbiAgcGVyc2lzdGVudD86IGJvb2xlYW5cbiAgLyoqIFdoZXRoZXIgdGhlIHByb3ZpZGVyIGlzIGRldGVybWluaXN0aWMgKGZvciB0ZXN0aW5nKSAqL1xuICBkZXRlcm1pbmlzdGljPzogYm9vbGVhblxuICAvKiogQ3VzdG9tIGNhcGFiaWxpdHkgZmxhZ3MgKi9cbiAgW2tleTogc3RyaW5nXTogYm9vbGVhbiB8IHVuZGVmaW5lZFxufVxuXG4vKipcbiAqIExvZ2dlciBpbnRlcmZhY2UgZm9yIHByb3ZpZGVyIGNvbnRleHRcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBMb2dnZXIge1xuICB0cmFjZShtZXNzYWdlOiBzdHJpbmcsIC4uLmFyZ3M6IHVua25vd25bXSk6IHZvaWRcbiAgZGVidWcobWVzc2FnZTogc3RyaW5nLCAuLi5hcmdzOiB1bmtub3duW10pOiB2b2lkXG4gIGluZm8obWVzc2FnZTogc3RyaW5nLCAuLi5hcmdzOiB1bmtub3duW10pOiB2b2lkXG4gIHdhcm4obWVzc2FnZTogc3RyaW5nLCAuLi5hcmdzOiB1bmtub3duW10pOiB2b2lkXG4gIGVycm9yKG1lc3NhZ2U6IHN0cmluZywgLi4uYXJnczogdW5rbm93bltdKTogdm9pZFxufVxuXG4vKipcbiAqIENsb2NrIGludGVyZmFjZSBmb3IgcHJvdmlkZXIgY29udGV4dFxuICpcbiAqIEFsbG93cyBpbmplY3Rpb24gb2YgdmlydHVhbCBjbG9ja3MgZm9yIGRldGVybWluaXN0aWMgdGVzdGluZy5cbiAqL1xuZXhwb3J0IGludGVyZmFjZSBDbG9jayB7XG4gIC8qKiBHZXQgY3VycmVudCBtb25vdG9uaWMgdGltZSBpbiBuYW5vc2Vjb25kcyAqL1xuICBtb25vdG9uaWNOb3coKTogYmlnaW50XG4gIC8qKiBHZXQgY3VycmVudCB3YWxsIGNsb2NrIHRpbWUgKi9cbiAgd2FsbE5vdygpOiB7IHNlY29uZHM6IGJpZ2ludDsgbmFub3NlY29uZHM6IG51bWJlciB9XG4gIC8qKiBBZHZhbmNlIHRpbWUgKGZvciB2aXJ0dWFsIGNsb2NrcykgKi9cbiAgYWR2YW5jZT8obmFub3NlY29uZHM6IGJpZ2ludCk6IHZvaWRcbn1cblxuLyoqXG4gKiBSYW5kb20gc291cmNlIGludGVyZmFjZSBmb3IgcHJvdmlkZXIgY29udGV4dFxuICpcbiAqIEFsbG93cyBpbmplY3Rpb24gb2Ygc2VlZGVkIHJhbmRvbSBmb3IgZGV0ZXJtaW5pc3RpYyB0ZXN0aW5nLlxuICovXG5leHBvcnQgaW50ZXJmYWNlIFJhbmRvbVNvdXJjZSB7XG4gIC8qKiBHZXQgcmFuZG9tIGJ5dGVzICovXG4gIGdldFJhbmRvbUJ5dGVzKGxlbmd0aDogbnVtYmVyKTogVWludDhBcnJheVxuICAvKiogR2V0IHJhbmRvbSB1NjQgKi9cbiAgZ2V0UmFuZG9tVTY0KCk6IGJpZ2ludFxufVxuXG4vKipcbiAqIE1ldHJpY3MgY29sbGVjdG9yIGludGVyZmFjZVxuICovXG5leHBvcnQgaW50ZXJmYWNlIE1ldHJpY3NTaW5rIHtcbiAgLyoqIEluY3JlbWVudCBhIGNvdW50ZXIgKi9cbiAgaW5jcmVtZW50KG5hbWU6IHN0cmluZywgdmFsdWU/OiBudW1iZXIsIHRhZ3M/OiBSZWNvcmQ8c3RyaW5nLCBzdHJpbmc+KTogdm9pZFxuICAvKiogUmVjb3JkIGEgZ2F1Z2UgdmFsdWUgKi9cbiAgZ2F1Z2UobmFtZTogc3RyaW5nLCB2YWx1ZTogbnVtYmVyLCB0YWdzPzogUmVjb3JkPHN0cmluZywgc3RyaW5nPik6IHZvaWRcbiAgLyoqIFJlY29yZCBhIGhpc3RvZ3JhbSB2YWx1ZSAqL1xuICBoaXN0b2dyYW0obmFtZTogc3RyaW5nLCB2YWx1ZTogbnVtYmVyLCB0YWdzPzogUmVjb3JkPHN0cmluZywgc3RyaW5nPik6IHZvaWRcbiAgLyoqIFJlY29yZCBhIHRpbWluZyB2YWx1ZSBpbiBtaWxsaXNlY29uZHMgKi9cbiAgdGltaW5nKG5hbWU6IHN0cmluZywgZHVyYXRpb25NczogbnVtYmVyLCB0YWdzPzogUmVjb3JkPHN0cmluZywgc3RyaW5nPik6IHZvaWRcbn1cblxuLyoqXG4gKiBUcmFjZSBzcGFuIGludGVyZmFjZVxuICovXG5leHBvcnQgaW50ZXJmYWNlIFRyYWNlU3BhbiB7XG4gIC8qKiBTcGFuIElEICovXG4gIHJlYWRvbmx5IGlkOiBzdHJpbmdcbiAgLyoqIFNldCBhbiBhdHRyaWJ1dGUgb24gdGhlIHNwYW4gKi9cbiAgc2V0QXR0cmlidXRlKGtleTogc3RyaW5nLCB2YWx1ZTogc3RyaW5nIHwgbnVtYmVyIHwgYm9vbGVhbik6IHZvaWRcbiAgLyoqIEFkZCBhbiBldmVudCB0byB0aGUgc3BhbiAqL1xuICBhZGRFdmVudChuYW1lOiBzdHJpbmcsIGF0dHJpYnV0ZXM/OiBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPik6IHZvaWRcbiAgLyoqIEVuZCB0aGUgc3BhbiAqL1xuICBlbmQoKTogdm9pZFxufVxuXG4vKipcbiAqIFRyYWNlciBpbnRlcmZhY2UgZm9yIHByb3ZpZGVyIGNvbnRleHRcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBUcmFjZXIge1xuICAvKiogU3RhcnQgYSBuZXcgdHJhY2Ugc3BhbiAqL1xuICBzdGFydFNwYW4obmFtZTogc3RyaW5nLCBhdHRyaWJ1dGVzPzogUmVjb3JkPHN0cmluZywgdW5rbm93bj4pOiBUcmFjZVNwYW5cbiAgLyoqIEdldCBjdXJyZW50IHRyYWNlIElEIGlmIGFueSAqL1xuICBjdXJyZW50VHJhY2VJZCgpOiBzdHJpbmcgfCB1bmRlZmluZWRcbn1cblxuLyoqXG4gKiBIVFRQIGNsaWVudCBmb3IgcHJvdmlkZXJzIHRoYXQgbmVlZCB0byBtYWtlIEhUVFAgcmVxdWVzdHNcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBIdHRwQ2xpZW50IHtcbiAgZmV0Y2gocmVxdWVzdDogUmVxdWVzdCk6IFByb21pc2U8UmVzcG9uc2U+XG59XG5cbi8qKlxuICogRW52aXJvbm1lbnQgY29uZmlndXJhdGlvblxuICovXG5leHBvcnQgaW50ZXJmYWNlIEVudmlyb25tZW50Q29uZmlnIHtcbiAgLyoqIEVudmlyb25tZW50IHZhcmlhYmxlcyAqL1xuICBlbnY6IFJlY29yZDxzdHJpbmcsIHN0cmluZz5cbiAgLyoqIENvbW1hbmQgbGluZSBhcmd1bWVudHMgKi9cbiAgYXJnczogc3RyaW5nW11cbiAgLyoqIEN1cnJlbnQgd29ya2luZyBkaXJlY3RvcnkgKi9cbiAgY3dkPzogc3RyaW5nXG59XG5cbi8qKlxuICogUHJvdmlkZXIgY29udGV4dCBwcm92aWRlcyBzaGFyZWQgc2VydmljZXMgdG8gYWxsIHByb3ZpZGVyc1xuICpcbiAqIFRoaXMgaXMgdGhlIG1haW4gZXh0ZW5zaW9uIHBvaW50IGZvciBjcm9zcy1jdXR0aW5nIGNvbmNlcm5zXG4gKiBsaWtlIGxvZ2dpbmcsIG1ldHJpY3MsIHRyYWNpbmcsIGFuZCBwb2xpY3kgZW5mb3JjZW1lbnQuXG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgUHJvdmlkZXJDb250ZXh0IHtcbiAgLyoqIFNlY3VyaXR5IHBvbGljeSAqL1xuICByZWFkb25seSBwb2xpY3k6IFBvbGljeVxuXG4gIC8qKiBMb2dnZXIgZm9yIHRoaXMgcHJvdmlkZXIgKi9cbiAgcmVhZG9ubHkgbG9nZ2VyOiBMb2dnZXJcblxuICAvKiogQ2xvY2sgc291cmNlIChtYXkgYmUgdmlydHVhbCBmb3IgdGVzdGluZykgKi9cbiAgcmVhZG9ubHkgY2xvY2s6IENsb2NrXG5cbiAgLyoqIFJhbmRvbSBzb3VyY2UgKG1heSBiZSBzZWVkZWQgZm9yIHRlc3RpbmcpICovXG4gIHJlYWRvbmx5IHJhbmRvbTogUmFuZG9tU291cmNlXG5cbiAgLyoqIEhUVFAgY2xpZW50IGZvciBtYWtpbmcgcmVxdWVzdHMgKi9cbiAgcmVhZG9ubHkgaHR0cENsaWVudDogSHR0cENsaWVudFxuXG4gIC8qKiBFbnZpcm9ubWVudCBjb25maWd1cmF0aW9uICovXG4gIHJlYWRvbmx5IGVudjogRW52aXJvbm1lbnRDb25maWdcblxuICAvKiogTWV0cmljcyBzaW5rIGZvciBvYnNlcnZhYmlsaXR5ICovXG4gIHJlYWRvbmx5IG1ldHJpY3M/OiBNZXRyaWNzU2lua1xuXG4gIC8qKiBUcmFjZXIgZm9yIGRpc3RyaWJ1dGVkIHRyYWNpbmcgKi9cbiAgcmVhZG9ubHkgdHJhY2VyPzogVHJhY2VyXG5cbiAgLyoqIFdoZXRoZXIgd2UncmUgaW4gZGV2ZWxvcG1lbnQgbW9kZSAqL1xuICByZWFkb25seSBkZXZNb2RlOiBib29sZWFuXG5cbiAgLyoqIEdldCBhIGNoaWxkIGNvbnRleHQgd2l0aCBhIHNwZWNpZmljIGxvZ2dlciBuYW1lICovXG4gIGNoaWxkKG5hbWU6IHN0cmluZyk6IFByb3ZpZGVyQ29udGV4dFxufVxuXG4vKipcbiAqIFByb3ZpZGVyIHN0YXRlXG4gKi9cbmV4cG9ydCB0eXBlIFByb3ZpZGVyU3RhdGUgPSAnY3JlYXRlZCcgfCAnaW5pdGlhbGl6aW5nJyB8ICdyZWFkeScgfCAnY2xvc2luZycgfCAnY2xvc2VkJyB8ICdlcnJvcidcblxuLyoqXG4gKiBQcm92aWRlciBpbnRlcmZhY2VcbiAqXG4gKiBBbGwgcHJvdmlkZXJzIG11c3QgaW1wbGVtZW50IHRoaXMgaW50ZXJmYWNlLiBQcm92aWRlcnMgYXJlIHJlc3BvbnNpYmxlXG4gKiBmb3IgaW1wbGVtZW50aW5nIGEgc3BlY2lmaWMgYmFja2VuZCBmb3IgYSBXQVNJIGludGVyZmFjZS5cbiAqL1xuZXhwb3J0IGludGVyZmFjZSBQcm92aWRlciB7XG4gIC8qKiBTdGFibGUgcHJvdmlkZXIgSUQgZm9yIGNvbmZpZ3VyYXRpb24gYW5kIGRlYnVnZ2luZyAqL1xuICByZWFkb25seSBpZDogc3RyaW5nXG5cbiAgLyoqIFdBU0kgaW50ZXJmYWNlIHRoaXMgcHJvdmlkZXIgaW1wbGVtZW50cyAqL1xuICByZWFkb25seSB3aXRJbnRlcmZhY2U6IFdhc2lJbnRlcmZhY2VcblxuICAvKiogQ3VycmVudCBzdGF0ZSBvZiB0aGUgcHJvdmlkZXIgKi9cbiAgcmVhZG9ubHkgc3RhdGU6IFByb3ZpZGVyU3RhdGVcblxuICAvKiogQ2FwYWJpbGl0aWVzIHRoaXMgcHJvdmlkZXIgc3VwcG9ydHMgKi9cbiAgY2FwYWJpbGl0aWVzKCk6IENhcGFiaWxpdGllc1xuXG4gIC8qKlxuICAgKiBJbml0aWFsaXplIHRoZSBwcm92aWRlclxuICAgKlxuICAgKiBDYWxsZWQgb25jZSB3aGVuIHRoZSBwcm92aWRlciBpcyBmaXJzdCB1c2VkLiBQcm92aWRlcnMgc2hvdWxkXG4gICAqIHBlcmZvcm0gYW55IGFzeW5jIHNldHVwIGhlcmUgKGUuZy4sIG9wZW5pbmcgZGF0YWJhc2VzLCBjb25uZWN0aW5nXG4gICAqIHRvIHNlcnZpY2VzKS5cbiAgICovXG4gIGluaXQoY3R4OiBQcm92aWRlckNvbnRleHQpOiB2b2lkIHwgUHJvbWlzZTx2b2lkPlxuXG4gIC8qKlxuICAgKiBHZXQgdGhlIGltcG9ydHMgb2JqZWN0IGZvciBXZWJBc3NlbWJseSBpbnN0YW50aWF0aW9uXG4gICAqXG4gICAqIFJldHVybnMgdGhlIGZ1bmN0aW9ucyB0aGF0IHdpbGwgYmUgaW1wb3J0ZWQgYnkgdGhlIFdBU00gY29tcG9uZW50LlxuICAgKi9cbiAgZ2V0SW1wb3J0cygpOiBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPlxuXG4gIC8qKlxuICAgKiBDbG9zZSB0aGUgcHJvdmlkZXIgYW5kIHJlbGVhc2UgcmVzb3VyY2VzXG4gICAqXG4gICAqIENhbGxlZCB3aGVuIHRoZSBwcm92aWRlciBpcyBubyBsb25nZXIgbmVlZGVkLiBQcm92aWRlcnMgc2hvdWxkXG4gICAqIGNsZWFuIHVwIGFueSByZXNvdXJjZXMgaGVyZSAoZS5nLiwgY2xvc2luZyBmaWxlIGhhbmRsZXMsIGNvbm5lY3Rpb25zKS5cbiAgICovXG4gIGNsb3NlKCk6IHZvaWQgfCBQcm9taXNlPHZvaWQ+XG59XG5cbi8qKlxuICogUHJvdmlkZXIgZmFjdG9yeSBmdW5jdGlvblxuICovXG5leHBvcnQgdHlwZSBQcm92aWRlckZhY3RvcnkgPSAoY29uZmlnOiBQbHVnaW5Db25maWcpID0+IFByb3ZpZGVyXG5cbi8qKlxuICogUHJvdmlkZXIgZGVmaW5pdGlvbiB1c2VkIGZvciByZWdpc3RyYXRpb25cbiAqL1xuZXhwb3J0IGludGVyZmFjZSBQcm92aWRlckRlZmluaXRpb24ge1xuICAvKiogUHJvdmlkZXIgSUQgKi9cbiAgaWQ6IHN0cmluZ1xuICAvKiogV0FTSSBpbnRlcmZhY2UgdGhpcyBwcm92aWRlciBpbXBsZW1lbnRzICovXG4gIHdpdEludGVyZmFjZTogV2FzaUludGVyZmFjZVxuICAvKiogSHVtYW4tcmVhZGFibGUgZGVzY3JpcHRpb24gKi9cbiAgZGVzY3JpcHRpb246IHN0cmluZ1xuICAvKiogRmFjdG9yeSB0byBjcmVhdGUgcHJvdmlkZXIgaW5zdGFuY2VzICovXG4gIGZhY3Rvcnk6IFByb3ZpZGVyRmFjdG9yeVxuICAvKiogRGVmYXVsdCBjYXBhYmlsaXRpZXMgKHVzZWQgZm9yIHNlbGVjdGlvbikgKi9cbiAgZGVmYXVsdENhcGFiaWxpdGllczogQ2FwYWJpbGl0aWVzXG4gIC8qKiBQcmlvcml0eSBmb3IgYXV0by1zZWxlY3Rpb24gKGhpZ2hlciA9IHByZWZlcnJlZCkgKi9cbiAgcHJpb3JpdHk/OiBudW1iZXJcbiAgLyoqIEVudmlyb25tZW50IHJlcXVpcmVtZW50cyAoZS5nLiwgJ2Jyb3dzZXInLCAnbm9kZScpICovXG4gIGVudmlyb25tZW50cz86IHN0cmluZ1tdXG59XG5cbi8qKlxuICogQmFzZSBjbGFzcyBmb3IgaW1wbGVtZW50aW5nIHByb3ZpZGVyc1xuICpcbiAqIFByb3ZpZGVzIGNvbW1vbiBmdW5jdGlvbmFsaXR5IGFuZCBzdGF0ZSBtYW5hZ2VtZW50LlxuICovXG5leHBvcnQgYWJzdHJhY3QgY2xhc3MgQmFzZVByb3ZpZGVyIGltcGxlbWVudHMgUHJvdmlkZXIge1xuICBhYnN0cmFjdCByZWFkb25seSBpZDogc3RyaW5nXG4gIGFic3RyYWN0IHJlYWRvbmx5IHdpdEludGVyZmFjZTogV2FzaUludGVyZmFjZVxuXG4gIHByb3RlY3RlZCBjdHg6IFByb3ZpZGVyQ29udGV4dCB8IG51bGwgPSBudWxsXG4gIHByaXZhdGUgX3N0YXRlOiBQcm92aWRlclN0YXRlID0gJ2NyZWF0ZWQnXG5cbiAgZ2V0IHN0YXRlKCk6IFByb3ZpZGVyU3RhdGUge1xuICAgIHJldHVybiB0aGlzLl9zdGF0ZVxuICB9XG5cbiAgcHJvdGVjdGVkIHNldFN0YXRlKHN0YXRlOiBQcm92aWRlclN0YXRlKTogdm9pZCB7XG4gICAgdGhpcy5fc3RhdGUgPSBzdGF0ZVxuICB9XG5cbiAgYWJzdHJhY3QgY2FwYWJpbGl0aWVzKCk6IENhcGFiaWxpdGllc1xuICBhYnN0cmFjdCBnZXRJbXBvcnRzKCk6IFJlY29yZDxzdHJpbmcsIHVua25vd24+XG5cbiAgYXN5bmMgaW5pdChjdHg6IFByb3ZpZGVyQ29udGV4dCk6IFByb21pc2U8dm9pZD4ge1xuICAgIGlmICh0aGlzLl9zdGF0ZSAhPT0gJ2NyZWF0ZWQnKSB7XG4gICAgICB0aHJvdyBuZXcgRXJyb3IoYENhbm5vdCBpbml0aWFsaXplIHByb3ZpZGVyIGluIHN0YXRlOiAke3RoaXMuX3N0YXRlfWApXG4gICAgfVxuICAgIHRoaXMuX3N0YXRlID0gJ2luaXRpYWxpemluZydcbiAgICB0aGlzLmN0eCA9IGN0eFxuXG4gICAgdHJ5IHtcbiAgICAgIGF3YWl0IHRoaXMub25Jbml0KGN0eClcbiAgICAgIHRoaXMuX3N0YXRlID0gJ3JlYWR5J1xuICAgIH0gY2F0Y2ggKGVycm9yKSB7XG4gICAgICB0aGlzLl9zdGF0ZSA9ICdlcnJvcidcbiAgICAgIHRocm93IGVycm9yXG4gICAgfVxuICB9XG5cbiAgYXN5bmMgY2xvc2UoKTogUHJvbWlzZTx2b2lkPiB7XG4gICAgaWYgKHRoaXMuX3N0YXRlID09PSAnY2xvc2VkJyB8fCB0aGlzLl9zdGF0ZSA9PT0gJ2Nsb3NpbmcnKSB7XG4gICAgICByZXR1cm5cbiAgICB9XG4gICAgdGhpcy5fc3RhdGUgPSAnY2xvc2luZydcblxuICAgIHRyeSB7XG4gICAgICBhd2FpdCB0aGlzLm9uQ2xvc2UoKVxuICAgIH0gZmluYWxseSB7XG4gICAgICB0aGlzLl9zdGF0ZSA9ICdjbG9zZWQnXG4gICAgICB0aGlzLmN0eCA9IG51bGxcbiAgICB9XG4gIH1cblxuICAvKipcbiAgICogT3ZlcnJpZGUgdGhpcyB0byBwZXJmb3JtIGFzeW5jIGluaXRpYWxpemF0aW9uXG4gICAqL1xuICBwcm90ZWN0ZWQgb25Jbml0KF9jdHg6IFByb3ZpZGVyQ29udGV4dCk6IHZvaWQgfCBQcm9taXNlPHZvaWQ+IHtcbiAgICAvLyBEZWZhdWx0OiBuby1vcFxuICB9XG5cbiAgLyoqXG4gICAqIE92ZXJyaWRlIHRoaXMgdG8gcGVyZm9ybSBjbGVhbnVwXG4gICAqL1xuICBwcm90ZWN0ZWQgb25DbG9zZSgpOiB2b2lkIHwgUHJvbWlzZTx2b2lkPiB7XG4gICAgLy8gRGVmYXVsdDogbm8tb3BcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgdGhlIHByb3ZpZGVyIGNvbnRleHQgKHRocm93cyBpZiBub3QgaW5pdGlhbGl6ZWQpXG4gICAqL1xuICBwcm90ZWN0ZWQgZ2V0Q29udGV4dCgpOiBQcm92aWRlckNvbnRleHQge1xuICAgIGlmICghdGhpcy5jdHgpIHtcbiAgICAgIHRocm93IG5ldyBFcnJvcignUHJvdmlkZXIgbm90IGluaXRpYWxpemVkJylcbiAgICB9XG4gICAgcmV0dXJuIHRoaXMuY3R4XG4gIH1cbn1cblxuLyoqXG4gKiBOby1vcCBsb2dnZXIgaW1wbGVtZW50YXRpb25cbiAqL1xuZXhwb3J0IGNvbnN0IG5vb3BMb2dnZXI6IExvZ2dlciA9IHtcbiAgdHJhY2U6ICgpID0+IHt9LFxuICBkZWJ1ZzogKCkgPT4ge30sXG4gIGluZm86ICgpID0+IHt9LFxuICB3YXJuOiAoKSA9PiB7fSxcbiAgZXJyb3I6ICgpID0+IHt9LFxufVxuXG4vKipcbiAqIENvbnNvbGUgbG9nZ2VyIGltcGxlbWVudGF0aW9uXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBjcmVhdGVDb25zb2xlTG9nZ2VyKHByZWZpeDogc3RyaW5nID0gJycpOiBMb2dnZXIge1xuICBjb25zdCBmbXQgPSAobGV2ZWw6IHN0cmluZywgbWVzc2FnZTogc3RyaW5nKSA9PlxuICAgIHByZWZpeCA/IGBbJHtwcmVmaXh9XSAke2xldmVsfTogJHttZXNzYWdlfWAgOiBgJHtsZXZlbH06ICR7bWVzc2FnZX1gXG5cbiAgcmV0dXJuIHtcbiAgICB0cmFjZTogKG1lc3NhZ2UsIC4uLmFyZ3MpID0+IGNvbnNvbGUuZGVidWcoZm10KCdUUkFDRScsIG1lc3NhZ2UpLCAuLi5hcmdzKSxcbiAgICBkZWJ1ZzogKG1lc3NhZ2UsIC4uLmFyZ3MpID0+IGNvbnNvbGUuZGVidWcoZm10KCdERUJVRycsIG1lc3NhZ2UpLCAuLi5hcmdzKSxcbiAgICBpbmZvOiAobWVzc2FnZSwgLi4uYXJncykgPT4gY29uc29sZS5pbmZvKGZtdCgnSU5GTycsIG1lc3NhZ2UpLCAuLi5hcmdzKSxcbiAgICB3YXJuOiAobWVzc2FnZSwgLi4uYXJncykgPT4gY29uc29sZS53YXJuKGZtdCgnV0FSTicsIG1lc3NhZ2UpLCAuLi5hcmdzKSxcbiAgICBlcnJvcjogKG1lc3NhZ2UsIC4uLmFyZ3MpID0+IGNvbnNvbGUuZXJyb3IoZm10KCdFUlJPUicsIG1lc3NhZ2UpLCAuLi5hcmdzKSxcbiAgfVxufVxuXG4vKipcbiAqIFJlYWwgY2xvY2sgaW1wbGVtZW50YXRpb25cbiAqL1xuZXhwb3J0IGNvbnN0IHJlYWxDbG9jazogQ2xvY2sgPSB7XG4gIG1vbm90b25pY05vdygpOiBiaWdpbnQge1xuICAgIC8vIHBlcmZvcm1hbmNlLm5vdygpIHJldHVybnMgbWlsbGlzZWNvbmRzLCBjb252ZXJ0IHRvIG5hbm9zZWNvbmRzXG4gICAgcmV0dXJuIEJpZ0ludChNYXRoLmZsb29yKHBlcmZvcm1hbmNlLm5vdygpICogMV8wMDBfMDAwKSlcbiAgfSxcbiAgd2FsbE5vdygpOiB7IHNlY29uZHM6IGJpZ2ludDsgbmFub3NlY29uZHM6IG51bWJlciB9IHtcbiAgICBjb25zdCBub3cgPSBEYXRlLm5vdygpXG4gICAgY29uc3Qgc2Vjb25kcyA9IEJpZ0ludChNYXRoLmZsb29yKG5vdyAvIDEwMDApKVxuICAgIGNvbnN0IG5hbm9zZWNvbmRzID0gKG5vdyAlIDEwMDApICogMV8wMDBfMDAwXG4gICAgcmV0dXJuIHsgc2Vjb25kcywgbmFub3NlY29uZHMgfVxuICB9LFxufVxuXG4vKipcbiAqIFZpcnR1YWwgY2xvY2sgZm9yIGRldGVybWluaXN0aWMgdGVzdGluZ1xuICovXG5leHBvcnQgY2xhc3MgVmlydHVhbENsb2NrIGltcGxlbWVudHMgQ2xvY2sge1xuICBwcml2YXRlIG1vbm90b25pYzogYmlnaW50ID0gMG5cbiAgcHJpdmF0ZSB3YWxsOiB7IHNlY29uZHM6IGJpZ2ludDsgbmFub3NlY29uZHM6IG51bWJlciB9XG5cbiAgY29uc3RydWN0b3IoaW5pdGlhbFdhbGxUaW1lPzogRGF0ZSkge1xuICAgIGNvbnN0IG5vdyA9IGluaXRpYWxXYWxsVGltZSA/PyBuZXcgRGF0ZSgwKVxuICAgIHRoaXMud2FsbCA9IHtcbiAgICAgIHNlY29uZHM6IEJpZ0ludChNYXRoLmZsb29yKG5vdy5nZXRUaW1lKCkgLyAxMDAwKSksXG4gICAgICBuYW5vc2Vjb25kczogKG5vdy5nZXRUaW1lKCkgJSAxMDAwKSAqIDFfMDAwXzAwMCxcbiAgICB9XG4gIH1cblxuICBtb25vdG9uaWNOb3coKTogYmlnaW50IHtcbiAgICByZXR1cm4gdGhpcy5tb25vdG9uaWNcbiAgfVxuXG4gIHdhbGxOb3coKTogeyBzZWNvbmRzOiBiaWdpbnQ7IG5hbm9zZWNvbmRzOiBudW1iZXIgfSB7XG4gICAgcmV0dXJuIHsgLi4udGhpcy53YWxsIH1cbiAgfVxuXG4gIGFkdmFuY2UobmFub3NlY29uZHM6IGJpZ2ludCk6IHZvaWQge1xuICAgIHRoaXMubW9ub3RvbmljICs9IG5hbm9zZWNvbmRzXG5cbiAgICAvLyBBbHNvIGFkdmFuY2Ugd2FsbCBjbG9ja1xuICAgIGNvbnN0IHRvdGFsTmFub3MgPSBCaWdJbnQodGhpcy53YWxsLm5hbm9zZWNvbmRzKSArIG5hbm9zZWNvbmRzXG4gICAgY29uc3QgYWRkaXRpb25hbFNlY29uZHMgPSB0b3RhbE5hbm9zIC8gMV8wMDBfMDAwXzAwMG5cbiAgICBjb25zdCByZW1haW5pbmdOYW5vcyA9IHRvdGFsTmFub3MgJSAxXzAwMF8wMDBfMDAwblxuXG4gICAgdGhpcy53YWxsLnNlY29uZHMgKz0gYWRkaXRpb25hbFNlY29uZHNcbiAgICB0aGlzLndhbGwubmFub3NlY29uZHMgPSBOdW1iZXIocmVtYWluaW5nTmFub3MpXG4gIH1cblxuICBzZXRXYWxsVGltZShkYXRlOiBEYXRlKTogdm9pZCB7XG4gICAgdGhpcy53YWxsID0ge1xuICAgICAgc2Vjb25kczogQmlnSW50KE1hdGguZmxvb3IoZGF0ZS5nZXRUaW1lKCkgLyAxMDAwKSksXG4gICAgICBuYW5vc2Vjb25kczogKGRhdGUuZ2V0VGltZSgpICUgMTAwMCkgKiAxXzAwMF8wMDAsXG4gICAgfVxuICB9XG59XG5cbi8qKlxuICogQ3J5cHRvIHJhbmRvbSBzb3VyY2UgKGJyb3dzZXIvbm9kZSlcbiAqL1xuZXhwb3J0IGNvbnN0IGNyeXB0b1JhbmRvbVNvdXJjZTogUmFuZG9tU291cmNlID0ge1xuICBnZXRSYW5kb21CeXRlcyhsZW5ndGg6IG51bWJlcik6IFVpbnQ4QXJyYXkge1xuICAgIGNvbnN0IGJ5dGVzID0gbmV3IFVpbnQ4QXJyYXkobGVuZ3RoKVxuICAgIGNyeXB0by5nZXRSYW5kb21WYWx1ZXMoYnl0ZXMpXG4gICAgcmV0dXJuIGJ5dGVzXG4gIH0sXG4gIGdldFJhbmRvbVU2NCgpOiBiaWdpbnQge1xuICAgIGNvbnN0IGJ5dGVzID0gbmV3IFVpbnQ4QXJyYXkoOClcbiAgICBjcnlwdG8uZ2V0UmFuZG9tVmFsdWVzKGJ5dGVzKVxuICAgIGNvbnN0IHZpZXcgPSBuZXcgRGF0YVZpZXcoYnl0ZXMuYnVmZmVyKVxuICAgIHJldHVybiB2aWV3LmdldEJpZ1VpbnQ2NCgwLCB0cnVlKVxuICB9LFxufVxuXG4vKipcbiAqIFNlZWRlZCBQUk5HIGZvciBkZXRlcm1pbmlzdGljIHRlc3RpbmcgKHhvcnNoaWZ0MTI4KylcbiAqL1xuZXhwb3J0IGNsYXNzIFNlZWRlZFJhbmRvbSBpbXBsZW1lbnRzIFJhbmRvbVNvdXJjZSB7XG4gIHByaXZhdGUgc3RhdGUwOiBiaWdpbnRcbiAgcHJpdmF0ZSBzdGF0ZTE6IGJpZ2ludFxuXG4gIGNvbnN0cnVjdG9yKHNlZWQ6IGJpZ2ludCA9IDFuKSB7XG4gICAgLy8gSW5pdGlhbGl6ZSBzdGF0ZSBmcm9tIHNlZWQgdXNpbmcgc3BsaXRtaXg2NFxuICAgIHRoaXMuc3RhdGUwID0gdGhpcy5zcGxpdG1peDY0KHNlZWQpXG4gICAgdGhpcy5zdGF0ZTEgPSB0aGlzLnNwbGl0bWl4NjQodGhpcy5zdGF0ZTApXG4gIH1cblxuICBwcml2YXRlIHNwbGl0bWl4NjQoeDogYmlnaW50KTogYmlnaW50IHtcbiAgICB4ID0gKHggKyAweDllMzc3OWI5N2Y0YTdjMTVuKSAmIDB4ZmZmZmZmZmZmZmZmZmZmZm5cbiAgICB4ID0gKCh4IF4gKHggPj4gMzBuKSkgKiAweGJmNTg0NzZkMWNlNGU1YjluKSAmIDB4ZmZmZmZmZmZmZmZmZmZmZm5cbiAgICB4ID0gKCh4IF4gKHggPj4gMjduKSkgKiAweDk0ZDA0OWJiMTMzMTExZWJuKSAmIDB4ZmZmZmZmZmZmZmZmZmZmZm5cbiAgICByZXR1cm4gKHggXiAoeCA+PiAzMW4pKSAmIDB4ZmZmZmZmZmZmZmZmZmZmZm5cbiAgfVxuXG4gIHByaXZhdGUgbmV4dCgpOiBiaWdpbnQge1xuICAgIGxldCBzMSA9IHRoaXMuc3RhdGUwXG4gICAgY29uc3QgczAgPSB0aGlzLnN0YXRlMVxuICAgIGNvbnN0IHJlc3VsdCA9IChzMCArIHMxKSAmIDB4ZmZmZmZmZmZmZmZmZmZmZm5cblxuICAgIHRoaXMuc3RhdGUwID0gczBcbiAgICBzMSBePSBzMSA8PCAyM25cbiAgICBzMSAmPSAweGZmZmZmZmZmZmZmZmZmZmZuXG4gICAgdGhpcy5zdGF0ZTEgPSBzMSBeIHMwIF4gKHMxID4+IDE3bikgXiAoczAgPj4gMjZuKVxuXG4gICAgcmV0dXJuIHJlc3VsdFxuICB9XG5cbiAgZ2V0UmFuZG9tQnl0ZXMobGVuZ3RoOiBudW1iZXIpOiBVaW50OEFycmF5IHtcbiAgICBjb25zdCBieXRlcyA9IG5ldyBVaW50OEFycmF5KGxlbmd0aClcbiAgICBmb3IgKGxldCBpID0gMDsgaSA8IGxlbmd0aDsgaSArPSA4KSB7XG4gICAgICBjb25zdCB2YWx1ZSA9IHRoaXMubmV4dCgpXG4gICAgICBmb3IgKGxldCBqID0gMDsgaiA8IDggJiYgaSArIGogPCBsZW5ndGg7IGorKykge1xuICAgICAgICBieXRlc1tpICsgal0gPSBOdW1iZXIoKHZhbHVlID4+IEJpZ0ludChqICogOCkpICYgMHhmZm4pXG4gICAgICB9XG4gICAgfVxuICAgIHJldHVybiBieXRlc1xuICB9XG5cbiAgZ2V0UmFuZG9tVTY0KCk6IGJpZ2ludCB7XG4gICAgcmV0dXJuIHRoaXMubmV4dCgpXG4gIH1cbn1cblxuLyoqXG4gKiBOby1vcCBtZXRyaWNzIHNpbmtcbiAqL1xuZXhwb3J0IGNvbnN0IG5vb3BNZXRyaWNzOiBNZXRyaWNzU2luayA9IHtcbiAgaW5jcmVtZW50OiAoKSA9PiB7fSxcbiAgZ2F1Z2U6ICgpID0+IHt9LFxuICBoaXN0b2dyYW06ICgpID0+IHt9LFxuICB0aW1pbmc6ICgpID0+IHt9LFxufVxuXG4vKipcbiAqIE5vLW9wIHRyYWNlclxuICovXG5leHBvcnQgY29uc3Qgbm9vcFRyYWNlcjogVHJhY2VyID0ge1xuICBzdGFydFNwYW46IChfbmFtZTogc3RyaW5nKSA9PiAoe1xuICAgIGlkOiAnbm9vcCcsXG4gICAgc2V0QXR0cmlidXRlOiAoKSA9PiB7fSxcbiAgICBhZGRFdmVudDogKCkgPT4ge30sXG4gICAgZW5kOiAoKSA9PiB7fSxcbiAgfSksXG4gIGN1cnJlbnRUcmFjZUlkOiAoKSA9PiB1bmRlZmluZWQsXG59XG4iLCAidmFyIF9fZGVmUHJvcCA9IE9iamVjdC5kZWZpbmVQcm9wZXJ0eTtcbnZhciBfX2V4cG9ydCA9ICh0YXJnZXQsIGFsbCkgPT4ge1xuICBmb3IgKHZhciBuYW1lIGluIGFsbClcbiAgICBfX2RlZlByb3AodGFyZ2V0LCBuYW1lLCB7IGdldDogYWxsW25hbWVdLCBlbnVtZXJhYmxlOiB0cnVlIH0pO1xufTtcblxuZXhwb3J0IHsgX19leHBvcnQgfTtcbi8vIyBzb3VyY2VNYXBwaW5nVVJMPWNodW5rLVBaNUFZMzJDLmpzLm1hcFxuLy8jIHNvdXJjZU1hcHBpbmdVUkw9Y2h1bmstUFo1QVkzMkMuanMubWFwIiwgIi8qKlxuICogQmFzZSBwbHVnaW4gYWJzdHJhY3Rpb25cbiAqL1xuXG5pbXBvcnQgdHlwZSB7XG4gIFdhc2lJbnRlcmZhY2UsXG4gIFdhc2lQbHVnaW4sXG4gIFBsdWdpbkNvbmZpZyxcbiAgUGx1Z2luSW5zdGFuY2UsXG4gIEltcGxlbWVudGF0aW9uLFxufSBmcm9tICcuLi9jb3JlL3R5cGVzLmpzJ1xuaW1wb3J0IHsgSW1wbGVtZW50YXRpb25Ob3RGb3VuZEVycm9yIH0gZnJvbSAnLi4vLi4vc2hhcmVkL2Vycm9ycy5qcydcbmltcG9ydCB7IGZvcm1hdEludGVyZmFjZVN0cmluZyB9IGZyb20gJy4uL2NvcmUvdHlwZXMuanMnXG5cbi8qKlxuICogQWJzdHJhY3QgYmFzZSBjbGFzcyBmb3IgV0FTSSBwbHVnaW5zXG4gKlxuICogUHJvdmlkZXMgY29tbW9uIGZ1bmN0aW9uYWxpdHkgZm9yIHBsdWdpbiBpbXBsZW1lbnRhdGlvbnMuXG4gKi9cbmV4cG9ydCBhYnN0cmFjdCBjbGFzcyBCYXNlUGx1Z2luIGltcGxlbWVudHMgV2FzaVBsdWdpbiB7XG4gIGFic3RyYWN0IHJlYWRvbmx5IHdpdEludGVyZmFjZTogV2FzaUludGVyZmFjZVxuICBhYnN0cmFjdCByZWFkb25seSBpbXBsZW1lbnRhdGlvbnM6IE1hcDxzdHJpbmcsIEltcGxlbWVudGF0aW9uPlxuICBhYnN0cmFjdCByZWFkb25seSBkZWZhdWx0SW1wbGVtZW50YXRpb246IHN0cmluZ1xuXG4gIGNyZWF0ZShjb25maWc6IFBsdWdpbkNvbmZpZyk6IFBsdWdpbkluc3RhbmNlIHtcbiAgICBjb25zdCBpbXBsTmFtZSA9IGNvbmZpZy5pbXBsZW1lbnRhdGlvbiA/PyB0aGlzLmRlZmF1bHRJbXBsZW1lbnRhdGlvblxuICAgIGNvbnN0IGltcGwgPSB0aGlzLmltcGxlbWVudGF0aW9ucy5nZXQoaW1wbE5hbWUpXG5cbiAgICBpZiAoIWltcGwpIHtcbiAgICAgIHRocm93IG5ldyBJbXBsZW1lbnRhdGlvbk5vdEZvdW5kRXJyb3IoXG4gICAgICAgIGZvcm1hdEludGVyZmFjZVN0cmluZyh0aGlzLndpdEludGVyZmFjZSksXG4gICAgICAgIGltcGxOYW1lXG4gICAgICApXG4gICAgfVxuXG4gICAgcmV0dXJuIGltcGwuY3JlYXRlKGNvbmZpZylcbiAgfVxufVxuXG4vKipcbiAqIEhlbHBlciB0byBjcmVhdGUgYSBzaW1wbGUgcGx1Z2luIGZyb20gaW1wbGVtZW50YXRpb25zXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBjcmVhdGVQbHVnaW4oXG4gIHdpdEludGVyZmFjZTogV2FzaUludGVyZmFjZSxcbiAgaW1wbGVtZW50YXRpb25zOiBSZWNvcmQ8c3RyaW5nLCBJbXBsZW1lbnRhdGlvbj4sXG4gIGRlZmF1bHRJbXBsZW1lbnRhdGlvbjogc3RyaW5nXG4pOiBXYXNpUGx1Z2luIHtcbiAgY29uc3QgaW1wbE1hcCA9IG5ldyBNYXAoT2JqZWN0LmVudHJpZXMoaW1wbGVtZW50YXRpb25zKSlcblxuICByZXR1cm4ge1xuICAgIHdpdEludGVyZmFjZSxcbiAgICBpbXBsZW1lbnRhdGlvbnM6IGltcGxNYXAsXG4gICAgZGVmYXVsdEltcGxlbWVudGF0aW9uLFxuICAgIGNyZWF0ZShjb25maWc6IFBsdWdpbkNvbmZpZyk6IFBsdWdpbkluc3RhbmNlIHtcbiAgICAgIGNvbnN0IGltcGxOYW1lID0gY29uZmlnLmltcGxlbWVudGF0aW9uID8/IGRlZmF1bHRJbXBsZW1lbnRhdGlvblxuICAgICAgY29uc3QgaW1wbCA9IGltcGxNYXAuZ2V0KGltcGxOYW1lKVxuXG4gICAgICBpZiAoIWltcGwpIHtcbiAgICAgICAgdGhyb3cgbmV3IEltcGxlbWVudGF0aW9uTm90Rm91bmRFcnJvcihcbiAgICAgICAgICBmb3JtYXRJbnRlcmZhY2VTdHJpbmcod2l0SW50ZXJmYWNlKSxcbiAgICAgICAgICBpbXBsTmFtZVxuICAgICAgICApXG4gICAgICB9XG5cbiAgICAgIHJldHVybiBpbXBsLmNyZWF0ZShjb25maWcpXG4gICAgfSxcbiAgfVxufVxuIiwgIi8qKlxuICogQ3J5cHRvLWJhc2VkIHJhbmRvbSBpbXBsZW1lbnRhdGlvblxuICpcbiAqIFVzZXMgdGhlIFdlYiBDcnlwdG8gQVBJIChjcnlwdG8uZ2V0UmFuZG9tVmFsdWVzKSBmb3Igc2VjdXJlIHJhbmRvbSBnZW5lcmF0aW9uLlxuICovXG5cbmltcG9ydCB0eXBlIHsgSW1wbGVtZW50YXRpb24sIFBsdWdpbkNvbmZpZywgUGx1Z2luSW5zdGFuY2UgfSBmcm9tICcuLi8uLi9jb3JlL3R5cGVzLmpzJ1xuXG4vKipcbiAqIFJhbmRvbSBwbHVnaW4gaW5zdGFuY2UgdXNpbmcgV2ViIENyeXB0byBBUElcbiAqL1xuY2xhc3MgQ3J5cHRvUmFuZG9tSW5zdGFuY2UgaW1wbGVtZW50cyBQbHVnaW5JbnN0YW5jZSB7XG4gIGdldEltcG9ydHMoKTogUmVjb3JkPHN0cmluZywgdW5rbm93bj4ge1xuICAgIHJldHVybiB7XG4gICAgICAnZ2V0LXJhbmRvbS1ieXRlcyc6IHRoaXMuZ2V0UmFuZG9tQnl0ZXMuYmluZCh0aGlzKSxcbiAgICAgICdnZXQtcmFuZG9tLXU2NCc6IHRoaXMuZ2V0UmFuZG9tVTY0LmJpbmQodGhpcyksXG4gICAgfVxuICB9XG5cbiAgZGVzdHJveSgpOiB2b2lkIHtcbiAgICAvLyBObyByZXNvdXJjZXMgdG8gY2xlYW4gdXBcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgY3J5cHRvZ3JhcGhpY2FsbHkgc2VjdXJlIHJhbmRvbSBieXRlc1xuICAgKi9cbiAgcHJpdmF0ZSBnZXRSYW5kb21CeXRlcyhsZW46IGJpZ2ludCk6IFVpbnQ4QXJyYXkge1xuICAgIGNvbnN0IGxlbmd0aCA9IE51bWJlcihsZW4pXG4gICAgaWYgKGxlbmd0aCA8IDApIHtcbiAgICAgIHRocm93IG5ldyBFcnJvcihgSW52YWxpZCBsZW5ndGg6ICR7bGVuZ3RofWApXG4gICAgfVxuXG4gICAgY29uc3QgYnl0ZXMgPSBuZXcgVWludDhBcnJheShsZW5ndGgpXG4gICAgLy8gY3J5cHRvLmdldFJhbmRvbVZhbHVlcyByZWplY3RzIHJlcXVlc3RzIGxhcmdlciB0aGFuIDY1NTM2IGJ5dGVzIHBlciBjYWxsLFxuICAgIC8vIHNvIGZpbGwgdGhlIGJ1ZmZlciBpbiBjaHVua3MgKHdyaXRpbmcgZGlyZWN0bHkgaW50byBzdWJhcnJheSB2aWV3cywgbm9cbiAgICAvLyBleHRyYSBjb3BpZXMpLiBXQVNJIGdldC1yYW5kb20tYnl0ZXMgaXRzZWxmIHBlcm1pdHMgYXJiaXRyYXJ5IGxlbmd0aHMuXG4gICAgY29uc3QgTUFYX0NIVU5LID0gNjU1MzZcbiAgICBmb3IgKGxldCBvZmZzZXQgPSAwOyBvZmZzZXQgPCBsZW5ndGg7IG9mZnNldCArPSBNQVhfQ0hVTkspIHtcbiAgICAgIGNvbnN0IGVuZCA9IE1hdGgubWluKG9mZnNldCArIE1BWF9DSFVOSywgbGVuZ3RoKVxuICAgICAgY3J5cHRvLmdldFJhbmRvbVZhbHVlcyhieXRlcy5zdWJhcnJheShvZmZzZXQsIGVuZCkpXG4gICAgfVxuICAgIHJldHVybiBieXRlc1xuICB9XG5cbiAgLyoqXG4gICAqIEdldCBhIGNyeXB0b2dyYXBoaWNhbGx5IHNlY3VyZSByYW5kb20gdTY0XG4gICAqL1xuICBwcml2YXRlIGdldFJhbmRvbVU2NCgpOiBiaWdpbnQge1xuICAgIGNvbnN0IGJ5dGVzID0gbmV3IFVpbnQ4QXJyYXkoOClcbiAgICBjcnlwdG8uZ2V0UmFuZG9tVmFsdWVzKGJ5dGVzKVxuXG4gICAgLy8gQ29udmVydCA4IGJ5dGVzIHRvIGJpZ2ludCAobGl0dGxlLWVuZGlhbilcbiAgICBsZXQgcmVzdWx0ID0gMG5cbiAgICBmb3IgKGxldCBpID0gMDsgaSA8IDg7IGkrKykge1xuICAgICAgcmVzdWx0IHw9IEJpZ0ludChieXRlc1tpXSEpIDw8IEJpZ0ludChpICogOClcbiAgICB9XG4gICAgcmV0dXJuIHJlc3VsdFxuICB9XG59XG5cbi8qKlxuICogV2ViIENyeXB0byByYW5kb20gaW1wbGVtZW50YXRpb25cbiAqL1xuZXhwb3J0IGNvbnN0IGNyeXB0b1JhbmRvbUltcGxlbWVudGF0aW9uOiBJbXBsZW1lbnRhdGlvbiA9IHtcbiAgbmFtZTogJ2NyeXB0bycsXG4gIGRlc2NyaXB0aW9uOiAnU2VjdXJlIHJhbmRvbSB1c2luZyBXZWIgQ3J5cHRvIEFQSSAoY3J5cHRvLmdldFJhbmRvbVZhbHVlcyknLFxuICBjcmVhdGUoX2NvbmZpZzogUGx1Z2luQ29uZmlnKTogUGx1Z2luSW5zdGFuY2Uge1xuICAgIHJldHVybiBuZXcgQ3J5cHRvUmFuZG9tSW5zdGFuY2UoKVxuICB9LFxufVxuIiwgIi8qKlxuICogSW5zZWN1cmUgcmFuZG9tIGltcGxlbWVudGF0aW9uXG4gKlxuICogVXNlcyBNYXRoLnJhbmRvbSgpIGZvciBub24tY3J5cHRvZ3JhcGhpYyByYW5kb20gZ2VuZXJhdGlvbi5cbiAqIFdBUk5JTkc6IERvIG5vdCB1c2UgZm9yIHNlY3VyaXR5LXNlbnNpdGl2ZSBvcGVyYXRpb25zLlxuICovXG5cbmltcG9ydCB0eXBlIHsgSW1wbGVtZW50YXRpb24sIFBsdWdpbkNvbmZpZywgUGx1Z2luSW5zdGFuY2UgfSBmcm9tICcuLi8uLi9jb3JlL3R5cGVzLmpzJ1xuXG4vKipcbiAqIEluc2VjdXJlIHJhbmRvbSBwbHVnaW4gaW5zdGFuY2UgdXNpbmcgTWF0aC5yYW5kb21cbiAqL1xuY2xhc3MgSW5zZWN1cmVSYW5kb21JbnN0YW5jZSBpbXBsZW1lbnRzIFBsdWdpbkluc3RhbmNlIHtcbiAgZ2V0SW1wb3J0cygpOiBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPiB7XG4gICAgcmV0dXJuIHtcbiAgICAgICdnZXQtaW5zZWN1cmUtcmFuZG9tLWJ5dGVzJzogdGhpcy5nZXRJbnNlY3VyZVJhbmRvbUJ5dGVzLmJpbmQodGhpcyksXG4gICAgICAnZ2V0LWluc2VjdXJlLXJhbmRvbS11NjQnOiB0aGlzLmdldEluc2VjdXJlUmFuZG9tVTY0LmJpbmQodGhpcyksXG4gICAgfVxuICB9XG5cbiAgZGVzdHJveSgpOiB2b2lkIHtcbiAgICAvLyBObyByZXNvdXJjZXMgdG8gY2xlYW4gdXBcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgbm9uLWNyeXB0b2dyYXBoaWMgcmFuZG9tIGJ5dGVzXG4gICAqL1xuICBwcml2YXRlIGdldEluc2VjdXJlUmFuZG9tQnl0ZXMobGVuOiBiaWdpbnQpOiBVaW50OEFycmF5IHtcbiAgICBjb25zdCBsZW5ndGggPSBOdW1iZXIobGVuKVxuICAgIGlmIChsZW5ndGggPCAwKSB7XG4gICAgICB0aHJvdyBuZXcgRXJyb3IoYEludmFsaWQgbGVuZ3RoOiAke2xlbmd0aH1gKVxuICAgIH1cblxuICAgIGNvbnN0IGJ5dGVzID0gbmV3IFVpbnQ4QXJyYXkobGVuZ3RoKVxuICAgIGZvciAobGV0IGkgPSAwOyBpIDwgbGVuZ3RoOyBpKyspIHtcbiAgICAgIGJ5dGVzW2ldID0gTWF0aC5mbG9vcihNYXRoLnJhbmRvbSgpICogMjU2KVxuICAgIH1cbiAgICByZXR1cm4gYnl0ZXNcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgYSBub24tY3J5cHRvZ3JhcGhpYyByYW5kb20gdTY0XG4gICAqL1xuICBwcml2YXRlIGdldEluc2VjdXJlUmFuZG9tVTY0KCk6IGJpZ2ludCB7XG4gICAgLy8gR2VuZXJhdGUgdHdvIDMyLWJpdCB2YWx1ZXMgYW5kIGNvbWJpbmUgdGhlbVxuICAgIGNvbnN0IGhpZ2ggPSBNYXRoLmZsb29yKE1hdGgucmFuZG9tKCkgKiAweDEwMDAwMDAwMClcbiAgICBjb25zdCBsb3cgPSBNYXRoLmZsb29yKE1hdGgucmFuZG9tKCkgKiAweDEwMDAwMDAwMClcbiAgICByZXR1cm4gKEJpZ0ludChoaWdoKSA8PCAzMm4pIHwgQmlnSW50KGxvdylcbiAgfVxufVxuXG4vKipcbiAqIEluc2VjdXJlIHJhbmRvbSBpbXBsZW1lbnRhdGlvbiB1c2luZyBNYXRoLnJhbmRvbVxuICovXG5leHBvcnQgY29uc3QgaW5zZWN1cmVSYW5kb21JbXBsZW1lbnRhdGlvbjogSW1wbGVtZW50YXRpb24gPSB7XG4gIG5hbWU6ICdtYXRoJyxcbiAgZGVzY3JpcHRpb246ICdOb24tY3J5cHRvZ3JhcGhpYyByYW5kb20gdXNpbmcgTWF0aC5yYW5kb20oKScsXG4gIGNyZWF0ZShfY29uZmlnOiBQbHVnaW5Db25maWcpOiBQbHVnaW5JbnN0YW5jZSB7XG4gICAgcmV0dXJuIG5ldyBJbnNlY3VyZVJhbmRvbUluc3RhbmNlKClcbiAgfSxcbn1cblxuLyoqXG4gKiBJbnNlY3VyZSBzZWVkIHBsdWdpbiBpbnN0YW5jZVxuICovXG5jbGFzcyBJbnNlY3VyZVNlZWRJbnN0YW5jZSBpbXBsZW1lbnRzIFBsdWdpbkluc3RhbmNlIHtcbiAgcHJpdmF0ZSBzZWVkOiBbYmlnaW50LCBiaWdpbnRdXG5cbiAgY29uc3RydWN0b3IoKSB7XG4gICAgLy8gSW5pdGlhbGl6ZSB3aXRoIHJhbmRvbSBzZWVkXG4gICAgY29uc3QgaGlnaDEgPSBNYXRoLmZsb29yKE1hdGgucmFuZG9tKCkgKiAweDEwMDAwMDAwMClcbiAgICBjb25zdCBsb3cxID0gTWF0aC5mbG9vcihNYXRoLnJhbmRvbSgpICogMHgxMDAwMDAwMDApXG4gICAgY29uc3QgaGlnaDIgPSBNYXRoLmZsb29yKE1hdGgucmFuZG9tKCkgKiAweDEwMDAwMDAwMClcbiAgICBjb25zdCBsb3cyID0gTWF0aC5mbG9vcihNYXRoLnJhbmRvbSgpICogMHgxMDAwMDAwMDApXG5cbiAgICB0aGlzLnNlZWQgPSBbXG4gICAgICAoQmlnSW50KGhpZ2gxKSA8PCAzMm4pIHwgQmlnSW50KGxvdzEpLFxuICAgICAgKEJpZ0ludChoaWdoMikgPDwgMzJuKSB8IEJpZ0ludChsb3cyKSxcbiAgICBdXG4gIH1cblxuICBnZXRJbXBvcnRzKCk6IFJlY29yZDxzdHJpbmcsIHVua25vd24+IHtcbiAgICByZXR1cm4ge1xuICAgICAgJ2luc2VjdXJlLXNlZWQnOiB0aGlzLmluc2VjdXJlU2VlZC5iaW5kKHRoaXMpLFxuICAgIH1cbiAgfVxuXG4gIGRlc3Ryb3koKTogdm9pZCB7XG4gICAgLy8gTm8gcmVzb3VyY2VzIHRvIGNsZWFuIHVwXG4gIH1cblxuICAvKipcbiAgICogR2V0IGFuIGluc2VjdXJlIHNlZWQgZm9yIHRoZSByYW5kb20gbnVtYmVyIGdlbmVyYXRvclxuICAgKlxuICAgKiBSZXR1cm5zIGEgdHVwbGUgb2YgdHdvIHU2NCB2YWx1ZXMgdGhhdCBjYW4gYmUgdXNlZCB0byBzZWVkIGFuIFJORy5cbiAgICovXG4gIHByaXZhdGUgaW5zZWN1cmVTZWVkKCk6IFtiaWdpbnQsIGJpZ2ludF0ge1xuICAgIHJldHVybiB0aGlzLnNlZWRcbiAgfVxufVxuXG4vKipcbiAqIEluc2VjdXJlIHNlZWQgaW1wbGVtZW50YXRpb25cbiAqL1xuZXhwb3J0IGNvbnN0IGluc2VjdXJlU2VlZEltcGxlbWVudGF0aW9uOiBJbXBsZW1lbnRhdGlvbiA9IHtcbiAgbmFtZTogJ2RlZmF1bHQnLFxuICBkZXNjcmlwdGlvbjogJ0luc2VjdXJlIHNlZWQgZ2VuZXJhdG9yJyxcbiAgY3JlYXRlKF9jb25maWc6IFBsdWdpbkNvbmZpZyk6IFBsdWdpbkluc3RhbmNlIHtcbiAgICByZXR1cm4gbmV3IEluc2VjdXJlU2VlZEluc3RhbmNlKClcbiAgfSxcbn1cbiIsICIvKipcbiAqIFNlZWRlZCByYW5kb20gaW1wbGVtZW50YXRpb24gZm9yIGRldGVybWluaXN0aWMgdGVzdGluZ1xuICpcbiAqIFVzZXMgdGhlIFNlZWRlZFJhbmRvbSBjbGFzcyBmcm9tIHRoZSBydW50aW1lIHByb3ZpZGVyIHN5c3RlbVxuICogdG8gZ2VuZXJhdGUgcmVwcm9kdWNpYmxlIHJhbmRvbSBudW1iZXJzIGZyb20gYSBzZWVkLlxuICovXG5cbmltcG9ydCB0eXBlIHsgSW1wbGVtZW50YXRpb24sIFBsdWdpbkNvbmZpZywgUGx1Z2luSW5zdGFuY2UgfSBmcm9tICcuLi8uLi9jb3JlL3R5cGVzLmpzJ1xuaW1wb3J0IHsgU2VlZGVkUmFuZG9tIH0gZnJvbSAnLi4vLi4vcnVudGltZS9wcm92aWRlci5qcydcblxuLyoqXG4gKiBDb25maWd1cmF0aW9uIGZvciBzZWVkZWQgcmFuZG9tXG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgU2VlZGVkUmFuZG9tQ29uZmlnIGV4dGVuZHMgUGx1Z2luQ29uZmlnIHtcbiAgLyoqXG4gICAqIFNlZWQgZm9yIHRoZSByYW5kb20gbnVtYmVyIGdlbmVyYXRvclxuICAgKiBJZiBub3QgcHJvdmlkZWQsIGRlZmF1bHRzIHRvIDAgZm9yIG1heGltdW0gZGV0ZXJtaW5pc21cbiAgICovXG4gIHNlZWQ/OiBiaWdpbnQgfCBudW1iZXJcbn1cblxuLyoqXG4gKiBTZWVkZWQgcmFuZG9tIHBsdWdpbiBpbnN0YW5jZVxuICpcbiAqIFByb3ZpZGVzIGRldGVybWluaXN0aWMgcmFuZG9tIG51bWJlciBnZW5lcmF0aW9uIHVzaW5nIHhvcnNoaWZ0MTI4Ky5cbiAqIFNhbWUgc2VlZCBhbHdheXMgcHJvZHVjZXMgdGhlIHNhbWUgc2VxdWVuY2Ugb2YgcmFuZG9tIG51bWJlcnMuXG4gKi9cbmNsYXNzIFNlZWRlZFJhbmRvbUluc3RhbmNlIGltcGxlbWVudHMgUGx1Z2luSW5zdGFuY2Uge1xuICBwcml2YXRlIHJlYWRvbmx5IHJuZzogU2VlZGVkUmFuZG9tXG5cbiAgY29uc3RydWN0b3Ioc2VlZDogYmlnaW50KSB7XG4gICAgdGhpcy5ybmcgPSBuZXcgU2VlZGVkUmFuZG9tKHNlZWQpXG4gIH1cblxuICBnZXRJbXBvcnRzKCk6IFJlY29yZDxzdHJpbmcsIHVua25vd24+IHtcbiAgICByZXR1cm4ge1xuICAgICAgJ2dldC1yYW5kb20tYnl0ZXMnOiB0aGlzLmdldFJhbmRvbUJ5dGVzLmJpbmQodGhpcyksXG4gICAgICAnZ2V0LXJhbmRvbS11NjQnOiB0aGlzLmdldFJhbmRvbVU2NC5iaW5kKHRoaXMpLFxuICAgIH1cbiAgfVxuXG4gIGRlc3Ryb3koKTogdm9pZCB7XG4gICAgLy8gTm8gcmVzb3VyY2VzIHRvIGNsZWFuIHVwXG4gIH1cblxuICAvKipcbiAgICogR2V0IGRldGVybWluaXN0aWMgcmFuZG9tIGJ5dGVzXG4gICAqL1xuICBwcml2YXRlIGdldFJhbmRvbUJ5dGVzKGxlbjogYmlnaW50KTogVWludDhBcnJheSB7XG4gICAgY29uc3QgbGVuZ3RoID0gTnVtYmVyKGxlbilcbiAgICBpZiAobGVuZ3RoIDwgMCkge1xuICAgICAgdGhyb3cgbmV3IEVycm9yKGBJbnZhbGlkIGxlbmd0aDogJHtsZW5ndGh9YClcbiAgICB9XG5cbiAgICByZXR1cm4gdGhpcy5ybmcuZ2V0UmFuZG9tQnl0ZXMobGVuZ3RoKVxuICB9XG5cbiAgLyoqXG4gICAqIEdldCBhIGRldGVybWluaXN0aWMgcmFuZG9tIHU2NFxuICAgKi9cbiAgcHJpdmF0ZSBnZXRSYW5kb21VNjQoKTogYmlnaW50IHtcbiAgICByZXR1cm4gdGhpcy5ybmcuZ2V0UmFuZG9tVTY0KClcbiAgfVxufVxuXG4vKipcbiAqIFNlZWRlZCByYW5kb20gaW1wbGVtZW50YXRpb24gZm9yIHdhc2k6cmFuZG9tL3JhbmRvbVxuICpcbiAqIFByb3ZpZGVzIGRldGVybWluaXN0aWMgcmFuZG9tIGdlbmVyYXRpb24gZm9yOlxuICogLSBSZXByb2R1Y2libGUgdGVzdHNcbiAqIC0gRGVidWdnaW5nXG4gKiAtIFNuYXBzaG90IHRlc3RpbmdcbiAqXG4gKiBVc2FnZTpcbiAqIGBgYHR5cGVzY3JpcHRcbiAqIGNvbnN0IGluc3RhbmNlID0gc2VlZGVkUmFuZG9tSW1wbGVtZW50YXRpb24uY3JlYXRlKHtcbiAqICAgc2VlZDogMTIzNDVuXG4gKiB9KVxuICogYGBgXG4gKi9cbmV4cG9ydCBjb25zdCBzZWVkZWRSYW5kb21JbXBsZW1lbnRhdGlvbjogSW1wbGVtZW50YXRpb24gPSB7XG4gIG5hbWU6ICdzZWVkZWQnLFxuICBkZXNjcmlwdGlvbjogJ0RldGVybWluaXN0aWMgcmFuZG9tIHVzaW5nIHNlZWRlZCB4b3JzaGlmdDEyOCsnLFxuICBjcmVhdGUoY29uZmlnOiBQbHVnaW5Db25maWcpOiBQbHVnaW5JbnN0YW5jZSB7XG4gICAgY29uc3Qgc2VlZGVkQ29uZmlnID0gY29uZmlnIGFzIFNlZWRlZFJhbmRvbUNvbmZpZ1xuICAgIGNvbnN0IHNlZWQgPSBzZWVkZWRDb25maWcuc2VlZCAhPT0gdW5kZWZpbmVkXG4gICAgICA/IEJpZ0ludChzZWVkZWRDb25maWcuc2VlZClcbiAgICAgIDogMG5cbiAgICByZXR1cm4gbmV3IFNlZWRlZFJhbmRvbUluc3RhbmNlKHNlZWQpXG4gIH0sXG59XG5cbi8qKlxuICogU2VlZGVkIGluc2VjdXJlIHJhbmRvbSBwbHVnaW4gaW5zdGFuY2VcbiAqXG4gKiBQcm92aWRlcyB0aGUgd2FzaTpyYW5kb20vaW5zZWN1cmUgaW50ZXJmYWNlIHdpdGggZGV0ZXJtaW5pc3RpYyBvdXRwdXQuXG4gKi9cbmNsYXNzIFNlZWRlZEluc2VjdXJlUmFuZG9tSW5zdGFuY2UgaW1wbGVtZW50cyBQbHVnaW5JbnN0YW5jZSB7XG4gIHByaXZhdGUgcmVhZG9ubHkgcm5nOiBTZWVkZWRSYW5kb21cblxuICBjb25zdHJ1Y3RvcihzZWVkOiBiaWdpbnQpIHtcbiAgICB0aGlzLnJuZyA9IG5ldyBTZWVkZWRSYW5kb20oc2VlZClcbiAgfVxuXG4gIGdldEltcG9ydHMoKTogUmVjb3JkPHN0cmluZywgdW5rbm93bj4ge1xuICAgIHJldHVybiB7XG4gICAgICAnZ2V0LWluc2VjdXJlLXJhbmRvbS1ieXRlcyc6IHRoaXMuZ2V0SW5zZWN1cmVSYW5kb21CeXRlcy5iaW5kKHRoaXMpLFxuICAgICAgJ2dldC1pbnNlY3VyZS1yYW5kb20tdTY0JzogdGhpcy5nZXRJbnNlY3VyZVJhbmRvbVU2NC5iaW5kKHRoaXMpLFxuICAgIH1cbiAgfVxuXG4gIGRlc3Ryb3koKTogdm9pZCB7XG4gICAgLy8gTm8gcmVzb3VyY2VzIHRvIGNsZWFuIHVwXG4gIH1cblxuICBwcml2YXRlIGdldEluc2VjdXJlUmFuZG9tQnl0ZXMobGVuOiBiaWdpbnQpOiBVaW50OEFycmF5IHtcbiAgICBjb25zdCBsZW5ndGggPSBOdW1iZXIobGVuKVxuICAgIGlmIChsZW5ndGggPCAwKSB7XG4gICAgICB0aHJvdyBuZXcgRXJyb3IoYEludmFsaWQgbGVuZ3RoOiAke2xlbmd0aH1gKVxuICAgIH1cblxuICAgIHJldHVybiB0aGlzLnJuZy5nZXRSYW5kb21CeXRlcyhsZW5ndGgpXG4gIH1cblxuICBwcml2YXRlIGdldEluc2VjdXJlUmFuZG9tVTY0KCk6IGJpZ2ludCB7XG4gICAgcmV0dXJuIHRoaXMucm5nLmdldFJhbmRvbVU2NCgpXG4gIH1cbn1cblxuLyoqXG4gKiBTZWVkZWQgaW1wbGVtZW50YXRpb24gZm9yIHdhc2k6cmFuZG9tL2luc2VjdXJlXG4gKi9cbmV4cG9ydCBjb25zdCBzZWVkZWRJbnNlY3VyZVJhbmRvbUltcGxlbWVudGF0aW9uOiBJbXBsZW1lbnRhdGlvbiA9IHtcbiAgbmFtZTogJ3NlZWRlZCcsXG4gIGRlc2NyaXB0aW9uOiAnRGV0ZXJtaW5pc3RpYyBpbnNlY3VyZSByYW5kb20gdXNpbmcgc2VlZGVkIHhvcnNoaWZ0MTI4KycsXG4gIGNyZWF0ZShjb25maWc6IFBsdWdpbkNvbmZpZyk6IFBsdWdpbkluc3RhbmNlIHtcbiAgICBjb25zdCBzZWVkZWRDb25maWcgPSBjb25maWcgYXMgU2VlZGVkUmFuZG9tQ29uZmlnXG4gICAgY29uc3Qgc2VlZCA9IHNlZWRlZENvbmZpZy5zZWVkICE9PSB1bmRlZmluZWRcbiAgICAgID8gQmlnSW50KHNlZWRlZENvbmZpZy5zZWVkKVxuICAgICAgOiAwblxuICAgIHJldHVybiBuZXcgU2VlZGVkSW5zZWN1cmVSYW5kb21JbnN0YW5jZShzZWVkKVxuICB9LFxufVxuXG4vKipcbiAqIFNlZWRlZCBpbnNlY3VyZSBzZWVkIHBsdWdpbiBpbnN0YW5jZVxuICpcbiAqIFJldHVybnMgYSBkZXRlcm1pbmlzdGljIHNlZWQgYmFzZWQgb24gdGhlIGluaXRpYWwgc2VlZC5cbiAqL1xuY2xhc3MgU2VlZGVkSW5zZWN1cmVTZWVkSW5zdGFuY2UgaW1wbGVtZW50cyBQbHVnaW5JbnN0YW5jZSB7XG4gIHByaXZhdGUgcmVhZG9ubHkgc2VlZDogW2JpZ2ludCwgYmlnaW50XVxuXG4gIGNvbnN0cnVjdG9yKHNlZWQ6IGJpZ2ludCkge1xuICAgIC8vIEdlbmVyYXRlIHR3byB1NjQgdmFsdWVzIGZyb20gdGhlIHNlZWQgdXNpbmcgc3BsaXRtaXg2NFxuICAgIGNvbnN0IHJuZyA9IG5ldyBTZWVkZWRSYW5kb20oc2VlZClcbiAgICB0aGlzLnNlZWQgPSBbcm5nLmdldFJhbmRvbVU2NCgpLCBybmcuZ2V0UmFuZG9tVTY0KCldXG4gIH1cblxuICBnZXRJbXBvcnRzKCk6IFJlY29yZDxzdHJpbmcsIHVua25vd24+IHtcbiAgICByZXR1cm4ge1xuICAgICAgJ2luc2VjdXJlLXNlZWQnOiB0aGlzLmluc2VjdXJlU2VlZC5iaW5kKHRoaXMpLFxuICAgIH1cbiAgfVxuXG4gIGRlc3Ryb3koKTogdm9pZCB7XG4gICAgLy8gTm8gcmVzb3VyY2VzIHRvIGNsZWFuIHVwXG4gIH1cblxuICBwcml2YXRlIGluc2VjdXJlU2VlZCgpOiBbYmlnaW50LCBiaWdpbnRdIHtcbiAgICByZXR1cm4gdGhpcy5zZWVkXG4gIH1cbn1cblxuLyoqXG4gKiBTZWVkZWQgaW1wbGVtZW50YXRpb24gZm9yIHdhc2k6cmFuZG9tL2luc2VjdXJlLXNlZWRcbiAqL1xuZXhwb3J0IGNvbnN0IHNlZWRlZEluc2VjdXJlU2VlZEltcGxlbWVudGF0aW9uOiBJbXBsZW1lbnRhdGlvbiA9IHtcbiAgbmFtZTogJ3NlZWRlZCcsXG4gIGRlc2NyaXB0aW9uOiAnRGV0ZXJtaW5pc3RpYyBpbnNlY3VyZSBzZWVkIGZyb20gaW5pdGlhbCBzZWVkJyxcbiAgY3JlYXRlKGNvbmZpZzogUGx1Z2luQ29uZmlnKTogUGx1Z2luSW5zdGFuY2Uge1xuICAgIGNvbnN0IHNlZWRlZENvbmZpZyA9IGNvbmZpZyBhcyBTZWVkZWRSYW5kb21Db25maWdcbiAgICBjb25zdCBzZWVkID0gc2VlZGVkQ29uZmlnLnNlZWQgIT09IHVuZGVmaW5lZFxuICAgICAgPyBCaWdJbnQoc2VlZGVkQ29uZmlnLnNlZWQpXG4gICAgICA6IDBuXG4gICAgcmV0dXJuIG5ldyBTZWVkZWRJbnNlY3VyZVNlZWRJbnN0YW5jZShzZWVkKVxuICB9LFxufVxuIiwgIi8qKlxuICogd2FzaTpyYW5kb20gcGx1Z2luIGRlZmluaXRpb25zXG4gKlxuICogSW5jbHVkZXM6XG4gKiAtIHdhc2k6cmFuZG9tL3JhbmRvbSAtIENyeXB0b2dyYXBoaWMgcmFuZG9tXG4gKiAtIHdhc2k6cmFuZG9tL2luc2VjdXJlIC0gTm9uLWNyeXB0b2dyYXBoaWMgcmFuZG9tIChNYXRoLnJhbmRvbSlcbiAqIC0gd2FzaTpyYW5kb20vaW5zZWN1cmUtc2VlZCAtIFNlZWQgZm9yIG5vbi1jcnlwdG9ncmFwaGljIFJOR1xuICpcbiAqIEVhY2ggaW50ZXJmYWNlIHN1cHBvcnRzIG11bHRpcGxlIGltcGxlbWVudGF0aW9uczpcbiAqIC0gY3J5cHRvL21hdGgvZGVmYXVsdDogU3RhbmRhcmQgaW1wbGVtZW50YXRpb25zXG4gKiAtIHNlZWRlZDogRGV0ZXJtaW5pc3RpYyBpbXBsZW1lbnRhdGlvbnMgZm9yIHRlc3RpbmdcbiAqL1xuXG5pbXBvcnQgdHlwZSB7IFdhc2lQbHVnaW4sIFdhc2lJbnRlcmZhY2UgfSBmcm9tICcuLi8uLi9jb3JlL3R5cGVzLmpzJ1xuaW1wb3J0IHsgY3JlYXRlUGx1Z2luIH0gZnJvbSAnLi4vcGx1Z2luLWJhc2UuanMnXG5pbXBvcnQgeyBjcnlwdG9SYW5kb21JbXBsZW1lbnRhdGlvbiB9IGZyb20gJy4vaW1wbC1jcnlwdG8uanMnXG5pbXBvcnQge1xuICBpbnNlY3VyZVJhbmRvbUltcGxlbWVudGF0aW9uLFxuICBpbnNlY3VyZVNlZWRJbXBsZW1lbnRhdGlvbixcbn0gZnJvbSAnLi9pbXBsLWluc2VjdXJlLmpzJ1xuaW1wb3J0IHtcbiAgc2VlZGVkUmFuZG9tSW1wbGVtZW50YXRpb24sXG4gIHNlZWRlZEluc2VjdXJlUmFuZG9tSW1wbGVtZW50YXRpb24sXG4gIHNlZWRlZEluc2VjdXJlU2VlZEltcGxlbWVudGF0aW9uLFxufSBmcm9tICcuL2ltcGwtc2VlZGVkLmpzJ1xuXG4vKipcbiAqIFdBU0kgcmFuZG9tIGludGVyZmFjZSBkZWZpbml0aW9uXG4gKi9cbmV4cG9ydCBjb25zdCBSQU5ET01fSU5URVJGQUNFOiBXYXNpSW50ZXJmYWNlID0ge1xuICBwYWNrYWdlOiAnd2FzaTpyYW5kb20nLFxuICBuYW1lOiAncmFuZG9tJyxcbiAgdmVyc2lvbjogJzAuMi4wJyxcbn1cblxuLyoqXG4gKiBXQVNJIGluc2VjdXJlIHJhbmRvbSBpbnRlcmZhY2UgZGVmaW5pdGlvblxuICovXG5leHBvcnQgY29uc3QgSU5TRUNVUkVfSU5URVJGQUNFOiBXYXNpSW50ZXJmYWNlID0ge1xuICBwYWNrYWdlOiAnd2FzaTpyYW5kb20nLFxuICBuYW1lOiAnaW5zZWN1cmUnLFxuICB2ZXJzaW9uOiAnMC4yLjAnLFxufVxuXG4vKipcbiAqIFdBU0kgaW5zZWN1cmUtc2VlZCBpbnRlcmZhY2UgZGVmaW5pdGlvblxuICovXG5leHBvcnQgY29uc3QgSU5TRUNVUkVfU0VFRF9JTlRFUkZBQ0U6IFdhc2lJbnRlcmZhY2UgPSB7XG4gIHBhY2thZ2U6ICd3YXNpOnJhbmRvbScsXG4gIG5hbWU6ICdpbnNlY3VyZS1zZWVkJyxcbiAgdmVyc2lvbjogJzAuMi4wJyxcbn1cblxuLyoqXG4gKiB3YXNpOnJhbmRvbS9yYW5kb20gcGx1Z2luXG4gKlxuICogUHJvdmlkZXMgY3J5cHRvZ3JhcGhpYyByYW5kb20gbnVtYmVyIGdlbmVyYXRpb24uXG4gKlxuICogSW1wbGVtZW50YXRpb25zOlxuICogLSBjcnlwdG86IFdlYiBDcnlwdG8gQVBJIChkZWZhdWx0LCBzZWN1cmUpXG4gKiAtIHNlZWRlZDogRGV0ZXJtaW5pc3RpYyB4b3JzaGlmdDEyOCsgKGZvciB0ZXN0aW5nKVxuICovXG5leHBvcnQgY29uc3QgcmFuZG9tUGx1Z2luOiBXYXNpUGx1Z2luID0gY3JlYXRlUGx1Z2luKFxuICBSQU5ET01fSU5URVJGQUNFLFxuICB7XG4gICAgY3J5cHRvOiBjcnlwdG9SYW5kb21JbXBsZW1lbnRhdGlvbixcbiAgICBzZWVkZWQ6IHNlZWRlZFJhbmRvbUltcGxlbWVudGF0aW9uLFxuICB9LFxuICAnY3J5cHRvJ1xuKVxuXG4vKipcbiAqIHdhc2k6cmFuZG9tL2luc2VjdXJlIHBsdWdpblxuICpcbiAqIFByb3ZpZGVzIG5vbi1jcnlwdG9ncmFwaGljIHJhbmRvbSBudW1iZXIgZ2VuZXJhdGlvbi5cbiAqIFdBUk5JTkc6IE5vdCBzdWl0YWJsZSBmb3Igc2VjdXJpdHktc2Vuc2l0aXZlIG9wZXJhdGlvbnMuXG4gKlxuICogSW1wbGVtZW50YXRpb25zOlxuICogLSBtYXRoOiBNYXRoLnJhbmRvbSgpIChkZWZhdWx0KVxuICogLSBzZWVkZWQ6IERldGVybWluaXN0aWMgeG9yc2hpZnQxMjgrIChmb3IgdGVzdGluZylcbiAqL1xuZXhwb3J0IGNvbnN0IGluc2VjdXJlUmFuZG9tUGx1Z2luOiBXYXNpUGx1Z2luID0gY3JlYXRlUGx1Z2luKFxuICBJTlNFQ1VSRV9JTlRFUkZBQ0UsXG4gIHtcbiAgICBtYXRoOiBpbnNlY3VyZVJhbmRvbUltcGxlbWVudGF0aW9uLFxuICAgIHNlZWRlZDogc2VlZGVkSW5zZWN1cmVSYW5kb21JbXBsZW1lbnRhdGlvbixcbiAgfSxcbiAgJ21hdGgnXG4pXG5cbi8qKlxuICogd2FzaTpyYW5kb20vaW5zZWN1cmUtc2VlZCBwbHVnaW5cbiAqXG4gKiBQcm92aWRlcyBhIHNlZWQgZm9yIG5vbi1jcnlwdG9ncmFwaGljIHJhbmRvbSBudW1iZXIgZ2VuZXJhdG9ycy5cbiAqXG4gKiBJbXBsZW1lbnRhdGlvbnM6XG4gKiAtIGRlZmF1bHQ6IFJhbmRvbSBzZWVkIGZyb20gTWF0aC5yYW5kb20oKVxuICogLSBzZWVkZWQ6IERldGVybWluaXN0aWMgc2VlZCBmcm9tIGluaXRpYWwgc2VlZCAoZm9yIHRlc3RpbmcpXG4gKi9cbmV4cG9ydCBjb25zdCBpbnNlY3VyZVNlZWRQbHVnaW46IFdhc2lQbHVnaW4gPSBjcmVhdGVQbHVnaW4oXG4gIElOU0VDVVJFX1NFRURfSU5URVJGQUNFLFxuICB7XG4gICAgZGVmYXVsdDogaW5zZWN1cmVTZWVkSW1wbGVtZW50YXRpb24sXG4gICAgc2VlZGVkOiBzZWVkZWRJbnNlY3VyZVNlZWRJbXBsZW1lbnRhdGlvbixcbiAgfSxcbiAgJ2RlZmF1bHQnXG4pXG5cbi8qKlxuICogQWxsIHJhbmRvbSBwbHVnaW5zIGZvciBjb252ZW5pZW50IHJlZ2lzdHJhdGlvblxuICovXG5leHBvcnQgY29uc3QgcmFuZG9tUGx1Z2luczogV2FzaVBsdWdpbltdID0gW1xuICByYW5kb21QbHVnaW4sXG4gIGluc2VjdXJlUmFuZG9tUGx1Z2luLFxuICBpbnNlY3VyZVNlZWRQbHVnaW4sXG5dXG4iLCAiZXhwb3J0IHsgSU5TRUNVUkVfSU5URVJGQUNFLCBJTlNFQ1VSRV9TRUVEX0lOVEVSRkFDRSwgUkFORE9NX0lOVEVSRkFDRSwgY3J5cHRvUmFuZG9tSW1wbGVtZW50YXRpb24sIGluc2VjdXJlUmFuZG9tSW1wbGVtZW50YXRpb24sIGluc2VjdXJlUmFuZG9tUGx1Z2luLCBpbnNlY3VyZVNlZWRJbXBsZW1lbnRhdGlvbiwgaW5zZWN1cmVTZWVkUGx1Z2luLCByYW5kb21QbHVnaW4sIHJhbmRvbVBsdWdpbnMsIHNlZWRlZEluc2VjdXJlUmFuZG9tSW1wbGVtZW50YXRpb24sIHNlZWRlZEluc2VjdXJlU2VlZEltcGxlbWVudGF0aW9uLCBzZWVkZWRSYW5kb21JbXBsZW1lbnRhdGlvbiB9IGZyb20gJy4uLy4uLy4uL2NodW5rLUMzSTZGS05KLmpzJztcbmltcG9ydCAnLi4vLi4vLi4vY2h1bmstWUxKT1dCWFAuanMnO1xuaW1wb3J0ICcuLi8uLi8uLi9jaHVuay1UVjM2T01CWC5qcyc7XG5pbXBvcnQgJy4uLy4uLy4uL2NodW5rLTRRVkxPQU9JLmpzJztcbmltcG9ydCAnLi4vLi4vLi4vY2h1bmstVk5PRkNPR0cuanMnO1xuaW1wb3J0ICcuLi8uLi8uLi9jaHVuay1QWjVBWTMyQy5qcyc7XG4vLyMgc291cmNlTWFwcGluZ1VSTD1pbmRleC5qcy5tYXBcbi8vIyBzb3VyY2VNYXBwaW5nVVJMPWluZGV4LmpzLm1hcCIsICIvKipcbiAqIFBvbGxhYmxlIHJlc291cmNlIGltcGxlbWVudGF0aW9uXG4gKlxuICogUG9sbGFibGVzIGFyZSBoYW5kbGVzIHRoYXQgY2FuIGJlIHdhaXRlZCBvbiB1bnRpbCB0aGV5IGJlY29tZSByZWFkeS5cbiAqIEluIHRoZSBicm93c2VyLCB3ZSBpbXBsZW1lbnQgdGhlc2UgdXNpbmcgUHJvbWlzZXMuXG4gKi9cblxuaW1wb3J0IHR5cGUgeyBQbHVnaW5Db25maWcgfSBmcm9tICcuLi8uLi9jb3JlL3R5cGVzLmpzJ1xuaW1wb3J0IHtcbiAgY29udGV4dEZyb21Db25maWcsXG4gIGdsb2JhbFJlc291cmNlQ29udGV4dCxcbn0gZnJvbSAnLi4vLi4vY29yZS9yZXNvdXJjZS1jb250ZXh0LmpzJ1xuXG4vKipcbiAqIEEgUG9sbGFibGUgaXMgYSByZXNvdXJjZSB0aGF0IGNhbiBiZSBwb2xsZWQgZm9yIHJlYWRpbmVzcy5cbiAqXG4gKiBJbiBXQVNJIFByZXZpZXcgMiwgcG9sbGFibGVzIGFyZSB1c2VkIGZvciBhc3luYyBJL08gb3BlcmF0aW9ucy5cbiAqIFdlIGltcGxlbWVudCB0aGVtIGFzIHdyYXBwZXJzIGFyb3VuZCBQcm9taXNlcy5cbiAqL1xuZXhwb3J0IGNsYXNzIFBvbGxhYmxlIHtcbiAgcHJpdmF0ZSByZWFkb25seSBwcm9taXNlOiBQcm9taXNlPHZvaWQ+XG4gIHByaXZhdGUgcmVzb2x2ZWQgPSBmYWxzZVxuXG4gIGNvbnN0cnVjdG9yKHByb21pc2U6IFByb21pc2U8dm9pZD4pIHtcbiAgICB0aGlzLnByb21pc2UgPSBwcm9taXNlXG5cbiAgICAvLyBUcmFjayB3aGVuIHRoZSBwcm9taXNlIHJlc29sdmVzXG4gICAgdGhpcy5wcm9taXNlLnRoZW4oKCkgPT4ge1xuICAgICAgdGhpcy5yZXNvbHZlZCA9IHRydWVcbiAgICB9KVxuICB9XG5cbiAgLyoqXG4gICAqIENoZWNrIGlmIHRoaXMgcG9sbGFibGUgaXMgcmVhZHkgKG5vbi1ibG9ja2luZylcbiAgICovXG4gIHJlYWR5KCk6IGJvb2xlYW4ge1xuICAgIHJldHVybiB0aGlzLnJlc29sdmVkXG4gIH1cblxuICAvKipcbiAgICogQmxvY2sgdW50aWwgdGhpcyBwb2xsYWJsZSBpcyByZWFkeVxuICAgKi9cbiAgYXN5bmMgYmxvY2soKTogUHJvbWlzZTx2b2lkPiB7XG4gICAgYXdhaXQgdGhpcy5wcm9taXNlXG4gIH1cblxuICAvKipcbiAgICogR2V0IHRoZSB1bmRlcmx5aW5nIHByb21pc2VcbiAgICovXG4gIGdldFByb21pc2UoKTogUHJvbWlzZTx2b2lkPiB7XG4gICAgcmV0dXJuIHRoaXMucHJvbWlzZVxuICB9XG59XG5cbi8qKlxuICogUmVzb3VyY2UgaGFuZGxlIG1hbmFnZXIgZm9yIHBvbGxhYmxlc1xuICpcbiAqIE1hbmFnZXMgYSBtYXBwaW5nIGZyb20gaW50ZWdlciBoYW5kbGVzIHRvIFBvbGxhYmxlIGluc3RhbmNlcy5cbiAqL1xuZXhwb3J0IGNsYXNzIFBvbGxhYmxlUmVnaXN0cnkge1xuICBwcml2YXRlIG5leHRIYW5kbGUgPSAxXG4gIHByaXZhdGUgcmVhZG9ubHkgcG9sbGFibGVzOiBNYXA8bnVtYmVyLCBQb2xsYWJsZT4gPSBuZXcgTWFwKClcblxuICAvKipcbiAgICogQ3JlYXRlIGEgbmV3IHBvbGxhYmxlIGFuZCByZXR1cm4gaXRzIGhhbmRsZVxuICAgKi9cbiAgY3JlYXRlKHByb21pc2U6IFByb21pc2U8dm9pZD4pOiBudW1iZXIge1xuICAgIGNvbnN0IGhhbmRsZSA9IHRoaXMubmV4dEhhbmRsZSsrXG4gICAgY29uc3QgcG9sbGFibGUgPSBuZXcgUG9sbGFibGUocHJvbWlzZSlcbiAgICB0aGlzLnBvbGxhYmxlcy5zZXQoaGFuZGxlLCBwb2xsYWJsZSlcbiAgICByZXR1cm4gaGFuZGxlXG4gIH1cblxuICAvKipcbiAgICogR2V0IGEgcG9sbGFibGUgYnkgaXRzIGhhbmRsZVxuICAgKi9cbiAgZ2V0KGhhbmRsZTogbnVtYmVyKTogUG9sbGFibGUgfCB1bmRlZmluZWQge1xuICAgIHJldHVybiB0aGlzLnBvbGxhYmxlcy5nZXQoaGFuZGxlKVxuICB9XG5cbiAgLyoqXG4gICAqIERyb3AgKGRlc3Ryb3kpIGEgcG9sbGFibGVcbiAgICovXG4gIGRyb3AoaGFuZGxlOiBudW1iZXIpOiBib29sZWFuIHtcbiAgICByZXR1cm4gdGhpcy5wb2xsYWJsZXMuZGVsZXRlKGhhbmRsZSlcbiAgfVxuXG4gIC8qKlxuICAgKiBDaGVjayBpZiBhIHBvbGxhYmxlIGlzIHJlYWR5XG4gICAqL1xuICByZWFkeShoYW5kbGU6IG51bWJlcik6IGJvb2xlYW4ge1xuICAgIGNvbnN0IHBvbGxhYmxlID0gdGhpcy5wb2xsYWJsZXMuZ2V0KGhhbmRsZSlcbiAgICByZXR1cm4gcG9sbGFibGU/LnJlYWR5KCkgPz8gZmFsc2VcbiAgfVxuXG4gIC8qKlxuICAgKiBCbG9jayB1bnRpbCBhIHBvbGxhYmxlIGlzIHJlYWR5XG4gICAqL1xuICBhc3luYyBibG9jayhoYW5kbGU6IG51bWJlcik6IFByb21pc2U8dm9pZD4ge1xuICAgIGNvbnN0IHBvbGxhYmxlID0gdGhpcy5wb2xsYWJsZXMuZ2V0KGhhbmRsZSlcbiAgICBpZiAocG9sbGFibGUpIHtcbiAgICAgIGF3YWl0IHBvbGxhYmxlLmJsb2NrKClcbiAgICB9XG4gIH1cblxuICAvKipcbiAgICogUG9sbCBtdWx0aXBsZSBwb2xsYWJsZXMsIHJldHVybmluZyB0aGUgaW5kaWNlcyB0aGF0IGFyZSByZWFkeVxuICAgKlxuICAgKiBJZiBub25lIGFyZSByZWFkeSBhbmQgYmxvY2sgaXMgdHJ1ZSwgd2FpdHMgZm9yIGF0IGxlYXN0IG9uZS5cbiAgICovXG4gIGFzeW5jIHBvbGwoaGFuZGxlczogbnVtYmVyW10sIGJsb2NrID0gdHJ1ZSk6IFByb21pc2U8bnVtYmVyW10+IHtcbiAgICAvLyBGaXJzdCBjaGVjayB3aGljaCBhcmUgYWxyZWFkeSByZWFkeVxuICAgIGNvbnN0IHJlYWR5OiBudW1iZXJbXSA9IFtdXG4gICAgZm9yIChsZXQgaSA9IDA7IGkgPCBoYW5kbGVzLmxlbmd0aDsgaSsrKSB7XG4gICAgICBjb25zdCBoYW5kbGUgPSBoYW5kbGVzW2ldIVxuICAgICAgaWYgKHRoaXMucmVhZHkoaGFuZGxlKSkge1xuICAgICAgICByZWFkeS5wdXNoKGkpXG4gICAgICB9XG4gICAgfVxuXG4gICAgLy8gSWYgYW55IGFyZSByZWFkeSwgcmV0dXJuIGltbWVkaWF0ZWx5XG4gICAgaWYgKHJlYWR5Lmxlbmd0aCA+IDApIHtcbiAgICAgIHJldHVybiByZWFkeVxuICAgIH1cblxuICAgIC8vIElmIG5vdCBibG9ja2luZywgcmV0dXJuIGVtcHR5IGFycmF5XG4gICAgaWYgKCFibG9jaykge1xuICAgICAgcmV0dXJuIFtdXG4gICAgfVxuXG4gICAgLy8gV2FpdCBmb3IgYXQgbGVhc3Qgb25lIHRvIGJlY29tZSByZWFkeVxuICAgIGNvbnN0IHByb21pc2VzID0gaGFuZGxlcy5tYXAoKGhhbmRsZSwgaW5kZXgpID0+IHtcbiAgICAgIGNvbnN0IHBvbGxhYmxlID0gdGhpcy5wb2xsYWJsZXMuZ2V0KGhhbmRsZSlcbiAgICAgIGlmICghcG9sbGFibGUpIHtcbiAgICAgICAgLy8gSW52YWxpZCBoYW5kbGUgLSByZXNvbHZlIGltbWVkaWF0ZWx5IHRvIGluZGljYXRlIGVycm9yXG4gICAgICAgIHJldHVybiBQcm9taXNlLnJlc29sdmUoaW5kZXgpXG4gICAgICB9XG4gICAgICByZXR1cm4gcG9sbGFibGUuYmxvY2soKS50aGVuKCgpID0+IGluZGV4KVxuICAgIH0pXG5cbiAgICAvLyBSYWNlIHRvIGZpbmQgdGhlIGZpcnN0IHJlYWR5XG4gICAgY29uc3QgZmlyc3RSZWFkeSA9IGF3YWl0IFByb21pc2UucmFjZShwcm9taXNlcylcblxuICAgIC8vIE5vdyBjaGVjayBhbGwgdGhhdCBhcmUgcmVhZHkgKG1vcmUgbWF5IGhhdmUgYmVjb21lIHJlYWR5KVxuICAgIGNvbnN0IG5vd1JlYWR5OiBudW1iZXJbXSA9IFtdXG4gICAgZm9yIChsZXQgaSA9IDA7IGkgPCBoYW5kbGVzLmxlbmd0aDsgaSsrKSB7XG4gICAgICBjb25zdCBoYW5kbGUgPSBoYW5kbGVzW2ldIVxuICAgICAgaWYgKHRoaXMucmVhZHkoaGFuZGxlKSkge1xuICAgICAgICBub3dSZWFkeS5wdXNoKGkpXG4gICAgICB9XG4gICAgfVxuXG4gICAgcmV0dXJuIG5vd1JlYWR5Lmxlbmd0aCA+IDAgPyBub3dSZWFkeSA6IFtmaXJzdFJlYWR5XVxuICB9XG5cbiAgLyoqXG4gICAqIENsZWFyIGFsbCBwb2xsYWJsZXNcbiAgICovXG4gIGNsZWFyKCk6IHZvaWQge1xuICAgIHRoaXMucG9sbGFibGVzLmNsZWFyKClcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgdGhlIG51bWJlciBvZiBhY3RpdmUgcG9sbGFibGVzXG4gICAqL1xuICBnZXQgc2l6ZSgpOiBudW1iZXIge1xuICAgIHJldHVybiB0aGlzLnBvbGxhYmxlcy5zaXplXG4gIH1cbn1cblxuLyoqXG4gKiBHbG9iYWwgcG9sbGFibGUgcmVnaXN0cnkgKHVzZWQgZm9yIHN0YW5kYWxvbmUgcGx1Z2luIGluc3RhbnRpYXRpb24pLlxuICovXG5leHBvcnQgY29uc3QgZ2xvYmFsUG9sbGFibGVSZWdpc3RyeSA9IG5ldyBQb2xsYWJsZVJlZ2lzdHJ5KClcblxuLyoqIFJlc291cmNlQ29udGV4dCBrZXkgZm9yIHRoZSBwZXItcG9seWZpbGwgcG9sbGFibGUgcmVnaXN0cnkuICovXG5leHBvcnQgY29uc3QgUE9MTEFCTEVfUkVHSVNUUllfS0VZID0gU3ltYm9sKCd3YXNpOmlvL3BvbGxhYmxlLXJlZ2lzdHJ5JylcblxuLy8gU2VlZCB0aGUgZ2xvYmFsIGNvbnRleHQgc28gc3RhbmRhbG9uZS9nbG9iYWwgdXNlIGtlZXBzIHRoZSBnbG9iYWwgcmVnaXN0cnksXG4vLyB3aGlsZSBmcmVzaCBwZXItcG9seWZpbGwgY29udGV4dHMgZ2V0IGlzb2xhdGVkIHJlZ2lzdHJpZXMuXG5nbG9iYWxSZXNvdXJjZUNvbnRleHQuZ2V0KFBPTExBQkxFX1JFR0lTVFJZX0tFWSwgKCkgPT4gZ2xvYmFsUG9sbGFibGVSZWdpc3RyeSlcblxuLyoqIFJlc29sdmUgdGhlIHBvbGxhYmxlIHJlZ2lzdHJ5IGZvciBhIHBsdWdpbiBjb25maWcgKHBlci1wb2x5ZmlsbCwgZWxzZSBnbG9iYWwpLiAqL1xuZXhwb3J0IGZ1bmN0aW9uIHJlc29sdmVQb2xsYWJsZVJlZ2lzdHJ5KGNvbmZpZzogUGx1Z2luQ29uZmlnKTogUG9sbGFibGVSZWdpc3RyeSB7XG4gIHJldHVybiBjb250ZXh0RnJvbUNvbmZpZyhjb25maWcpLmdldChcbiAgICBQT0xMQUJMRV9SRUdJU1RSWV9LRVksXG4gICAgKCkgPT4gbmV3IFBvbGxhYmxlUmVnaXN0cnkoKVxuICApXG59XG5cbi8qKlxuICogQ3JlYXRlIGEgcG9sbGFibGUgdGhhdCByZXNvbHZlcyBhZnRlciBhIGRlbGF5XG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBjcmVhdGVUaW1lclBvbGxhYmxlKFxuICByZWdpc3RyeTogUG9sbGFibGVSZWdpc3RyeSxcbiAgZGVsYXlNczogbnVtYmVyXG4pOiBudW1iZXIge1xuICBjb25zdCBwcm9taXNlID0gbmV3IFByb21pc2U8dm9pZD4oKHJlc29sdmUpID0+IHtcbiAgICBzZXRUaW1lb3V0KHJlc29sdmUsIE1hdGgubWF4KDAsIGRlbGF5TXMpKVxuICB9KVxuICByZXR1cm4gcmVnaXN0cnkuY3JlYXRlKHByb21pc2UpXG59XG5cbi8qKlxuICogQ3JlYXRlIGEgcG9sbGFibGUgdGhhdCBpcyBhbHJlYWR5IHJlYWR5XG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBjcmVhdGVSZWFkeVBvbGxhYmxlKHJlZ2lzdHJ5OiBQb2xsYWJsZVJlZ2lzdHJ5KTogbnVtYmVyIHtcbiAgcmV0dXJuIHJlZ2lzdHJ5LmNyZWF0ZShQcm9taXNlLnJlc29sdmUoKSlcbn1cbiIsICIvKipcbiAqIFBlcmZvcm1hbmNlLWJhc2VkIG1vbm90b25pYyBjbG9jayBpbXBsZW1lbnRhdGlvblxuICpcbiAqIFVzZXMgcGVyZm9ybWFuY2Uubm93KCkgZm9yIGhpZ2gtcmVzb2x1dGlvbiB0aW1lIG1lYXN1cmVtZW50LlxuICovXG5cbmltcG9ydCB0eXBlIHsgSW1wbGVtZW50YXRpb24sIFBsdWdpbkNvbmZpZywgUGx1Z2luSW5zdGFuY2UgfSBmcm9tICcuLi8uLi9jb3JlL3R5cGVzLmpzJ1xuaW1wb3J0IHtcbiAgUG9sbGFibGVSZWdpc3RyeSxcbiAgZ2xvYmFsUG9sbGFibGVSZWdpc3RyeSxcbiAgY3JlYXRlVGltZXJQb2xsYWJsZSxcbn0gZnJvbSAnLi4vaW8vcG9sbGFibGUuanMnXG5cbi8qKlxuICogTW9ub3RvbmljIGNsb2NrIGluc3RhbmNlIHVzaW5nIFBlcmZvcm1hbmNlIEFQSVxuICovXG5jbGFzcyBQZXJmb3JtYW5jZUNsb2NrSW5zdGFuY2UgaW1wbGVtZW50cyBQbHVnaW5JbnN0YW5jZSB7XG4gIHByaXZhdGUgcmVhZG9ubHkgcG9sbGFibGVSZWdpc3RyeTogUG9sbGFibGVSZWdpc3RyeVxuXG4gIGNvbnN0cnVjdG9yKHBvbGxhYmxlUmVnaXN0cnk6IFBvbGxhYmxlUmVnaXN0cnkpIHtcbiAgICB0aGlzLnBvbGxhYmxlUmVnaXN0cnkgPSBwb2xsYWJsZVJlZ2lzdHJ5XG4gIH1cblxuICBnZXRJbXBvcnRzKCk6IFJlY29yZDxzdHJpbmcsIHVua25vd24+IHtcbiAgICByZXR1cm4ge1xuICAgICAgbm93OiB0aGlzLm5vdy5iaW5kKHRoaXMpLFxuICAgICAgcmVzb2x1dGlvbjogdGhpcy5yZXNvbHV0aW9uLmJpbmQodGhpcyksXG4gICAgICAnc3Vic2NyaWJlLWluc3RhbnQnOiB0aGlzLnN1YnNjcmliZUluc3RhbnQuYmluZCh0aGlzKSxcbiAgICAgICdzdWJzY3JpYmUtZHVyYXRpb24nOiB0aGlzLnN1YnNjcmliZUR1cmF0aW9uLmJpbmQodGhpcyksXG4gICAgfVxuICB9XG5cbiAgZGVzdHJveSgpOiB2b2lkIHtcbiAgICAvLyBObyByZXNvdXJjZXMgdG8gY2xlYW4gdXBcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgdGhlIGN1cnJlbnQgbW9ub3RvbmljIGNsb2NrIHRpbWUgaW4gbmFub3NlY29uZHNcbiAgICovXG4gIHByaXZhdGUgbm93KCk6IGJpZ2ludCB7XG4gICAgLy8gcGVyZm9ybWFuY2Uubm93KCkgcmV0dXJucyBtaWxsaXNlY29uZHMgd2l0aCBzdWItbWlsbGlzZWNvbmQgcHJlY2lzaW9uXG4gICAgLy8gQ29udmVydCB0byBuYW5vc2Vjb25kc1xuICAgIGNvbnN0IG1zID0gcGVyZm9ybWFuY2Uubm93KClcbiAgICByZXR1cm4gQmlnSW50KE1hdGguZmxvb3IobXMgKiAxXzAwMF8wMDApKVxuICB9XG5cbiAgLyoqXG4gICAqIEdldCB0aGUgcmVzb2x1dGlvbiBvZiB0aGUgbW9ub3RvbmljIGNsb2NrIGluIG5hbm9zZWNvbmRzXG4gICAqXG4gICAqIFBlcmZvcm1hbmNlLm5vdygpIHR5cGljYWxseSBoYXMgbWljcm9zZWNvbmQgcHJlY2lzaW9uLFxuICAgKiBidXQgdGhpcyB2YXJpZXMgYnkgYnJvd3NlciBhbmQgc2VjdXJpdHkgc2V0dGluZ3MuXG4gICAqL1xuICBwcml2YXRlIHJlc29sdXRpb24oKTogYmlnaW50IHtcbiAgICAvLyBSZXBvcnQgMSBtaWNyb3NlY29uZCBhcyB0aGUgcmVzb2x1dGlvblxuICAgIC8vIEFjdHVhbCByZXNvbHV0aW9uIG1heSB2YXJ5IGR1ZSB0byB0aW1pbmcgYXR0YWNrcyBtaXRpZ2F0aW9uc1xuICAgIHJldHVybiAxMDAwblxuICB9XG5cbiAgLyoqXG4gICAqIFN1YnNjcmliZSB0byBhIHNwZWNpZmljIGluc3RhbnRcbiAgICpcbiAgICogUmV0dXJucyBhIHBvbGxhYmxlIHRoYXQgcmVzb2x2ZXMgd2hlbiB0aGUgaW5zdGFudCBpcyByZWFjaGVkLlxuICAgKi9cbiAgcHJpdmF0ZSBzdWJzY3JpYmVJbnN0YW50KHdoZW46IGJpZ2ludCk6IG51bWJlciB7XG4gICAgY29uc3Qgbm93ID0gdGhpcy5ub3coKVxuICAgIGNvbnN0IGRlbGF5TnMgPSB3aGVuIC0gbm93XG4gICAgY29uc3QgZGVsYXlNcyA9IE1hdGgubWF4KDAsIE51bWJlcihkZWxheU5zKSAvIDFfMDAwXzAwMClcbiAgICByZXR1cm4gY3JlYXRlVGltZXJQb2xsYWJsZSh0aGlzLnBvbGxhYmxlUmVnaXN0cnksIGRlbGF5TXMpXG4gIH1cblxuICAvKipcbiAgICogU3Vic2NyaWJlIHRvIGEgZHVyYXRpb24gZnJvbSBub3dcbiAgICovXG4gIHByaXZhdGUgc3Vic2NyaWJlRHVyYXRpb24oZHVyYXRpb246IGJpZ2ludCk6IG51bWJlciB7XG4gICAgY29uc3QgZGVsYXlNcyA9IE1hdGgubWF4KDAsIE51bWJlcihkdXJhdGlvbikgLyAxXzAwMF8wMDApXG4gICAgcmV0dXJuIGNyZWF0ZVRpbWVyUG9sbGFibGUodGhpcy5wb2xsYWJsZVJlZ2lzdHJ5LCBkZWxheU1zKVxuICB9XG59XG5cbi8qKlxuICogUGVyZm9ybWFuY2UgQVBJIG1vbm90b25pYyBjbG9jayBpbXBsZW1lbnRhdGlvblxuICovXG5leHBvcnQgY29uc3QgcGVyZm9ybWFuY2VDbG9ja0ltcGxlbWVudGF0aW9uOiBJbXBsZW1lbnRhdGlvbiA9IHtcbiAgbmFtZTogJ3BlcmZvcm1hbmNlJyxcbiAgZGVzY3JpcHRpb246ICdNb25vdG9uaWMgY2xvY2sgdXNpbmcgcGVyZm9ybWFuY2Uubm93KCknLFxuICBjcmVhdGUoX2NvbmZpZzogUGx1Z2luQ29uZmlnKTogUGx1Z2luSW5zdGFuY2Uge1xuICAgIHJldHVybiBuZXcgUGVyZm9ybWFuY2VDbG9ja0luc3RhbmNlKGdsb2JhbFBvbGxhYmxlUmVnaXN0cnkpXG4gIH0sXG59XG4iLCAiLyoqXG4gKiBEYXRlLWJhc2VkIHdhbGwgY2xvY2sgaW1wbGVtZW50YXRpb25cbiAqXG4gKiBVc2VzIERhdGUubm93KCkgZm9yIHdhbGwgY2xvY2sgdGltZS5cbiAqL1xuXG5pbXBvcnQgdHlwZSB7IEltcGxlbWVudGF0aW9uLCBQbHVnaW5Db25maWcsIFBsdWdpbkluc3RhbmNlIH0gZnJvbSAnLi4vLi4vY29yZS90eXBlcy5qcydcblxuLyoqXG4gKiBXYWxsIGNsb2NrIGRhdGV0aW1lIHN0cnVjdHVyZVxuICovXG5pbnRlcmZhY2UgV2FsbENsb2NrRGF0ZXRpbWUge1xuICBzZWNvbmRzOiBiaWdpbnRcbiAgbmFub3NlY29uZHM6IG51bWJlclxufVxuXG4vKipcbiAqIFdhbGwgY2xvY2sgaW5zdGFuY2UgdXNpbmcgRGF0ZSBBUElcbiAqL1xuY2xhc3MgRGF0ZUNsb2NrSW5zdGFuY2UgaW1wbGVtZW50cyBQbHVnaW5JbnN0YW5jZSB7XG4gIGdldEltcG9ydHMoKTogUmVjb3JkPHN0cmluZywgdW5rbm93bj4ge1xuICAgIHJldHVybiB7XG4gICAgICBub3c6IHRoaXMubm93LmJpbmQodGhpcyksXG4gICAgICByZXNvbHV0aW9uOiB0aGlzLnJlc29sdXRpb24uYmluZCh0aGlzKSxcbiAgICB9XG4gIH1cblxuICBkZXN0cm95KCk6IHZvaWQge1xuICAgIC8vIE5vIHJlc291cmNlcyB0byBjbGVhbiB1cFxuICB9XG5cbiAgLyoqXG4gICAqIEdldCB0aGUgY3VycmVudCB3YWxsIGNsb2NrIHRpbWVcbiAgICpcbiAgICogUmV0dXJucyBzZWNvbmRzIHNpbmNlIFVuaXggZXBvY2ggYW5kIG5hbm9zZWNvbmRzIHdpdGhpbiB0aGUgc2Vjb25kLlxuICAgKi9cbiAgcHJpdmF0ZSBub3coKTogV2FsbENsb2NrRGF0ZXRpbWUge1xuICAgIGNvbnN0IG1zID0gRGF0ZS5ub3coKVxuICAgIGNvbnN0IHNlY29uZHMgPSBCaWdJbnQoTWF0aC5mbG9vcihtcyAvIDEwMDApKVxuICAgIGNvbnN0IG5hbm9zZWNvbmRzID0gKG1zICUgMTAwMCkgKiAxXzAwMF8wMDBcblxuICAgIHJldHVybiB7XG4gICAgICBzZWNvbmRzLFxuICAgICAgbmFub3NlY29uZHMsXG4gICAgfVxuICB9XG5cbiAgLyoqXG4gICAqIEdldCB0aGUgcmVzb2x1dGlvbiBvZiB0aGUgd2FsbCBjbG9ja1xuICAgKlxuICAgKiBEYXRlLm5vdygpIGhhcyBtaWxsaXNlY29uZCBwcmVjaXNpb24uXG4gICAqL1xuICBwcml2YXRlIHJlc29sdXRpb24oKTogV2FsbENsb2NrRGF0ZXRpbWUge1xuICAgIHJldHVybiB7XG4gICAgICBzZWNvbmRzOiAwbixcbiAgICAgIG5hbm9zZWNvbmRzOiAxXzAwMF8wMDAsIC8vIDEgbWlsbGlzZWNvbmQgaW4gbmFub3NlY29uZHNcbiAgICB9XG4gIH1cbn1cblxuLyoqXG4gKiBEYXRlIEFQSSB3YWxsIGNsb2NrIGltcGxlbWVudGF0aW9uXG4gKi9cbmV4cG9ydCBjb25zdCBkYXRlQ2xvY2tJbXBsZW1lbnRhdGlvbjogSW1wbGVtZW50YXRpb24gPSB7XG4gIG5hbWU6ICdkYXRlJyxcbiAgZGVzY3JpcHRpb246ICdXYWxsIGNsb2NrIHVzaW5nIERhdGUubm93KCknLFxuICBjcmVhdGUoX2NvbmZpZzogUGx1Z2luQ29uZmlnKTogUGx1Z2luSW5zdGFuY2Uge1xuICAgIHJldHVybiBuZXcgRGF0ZUNsb2NrSW5zdGFuY2UoKVxuICB9LFxufVxuIiwgIi8qKlxuICogVmlydHVhbCBjbG9jayBpbXBsZW1lbnRhdGlvbiBmb3IgZGV0ZXJtaW5pc3RpYyB0ZXN0aW5nXG4gKlxuICogVXNlcyB0aGUgVmlydHVhbENsb2NrIGNsYXNzIGZyb20gdGhlIHJ1bnRpbWUgcHJvdmlkZXIgc3lzdGVtXG4gKiB0byBwcm92aWRlIGZ1bGx5IGNvbnRyb2xsYWJsZSB0aW1lIGZvciB0ZXN0aW5nLlxuICovXG5cbmltcG9ydCB0eXBlIHsgSW1wbGVtZW50YXRpb24sIFBsdWdpbkNvbmZpZywgUGx1Z2luSW5zdGFuY2UgfSBmcm9tICcuLi8uLi9jb3JlL3R5cGVzLmpzJ1xuaW1wb3J0IHsgVmlydHVhbENsb2NrIH0gZnJvbSAnLi4vLi4vcnVudGltZS9wcm92aWRlci5qcydcbmltcG9ydCB7XG4gIFBvbGxhYmxlUmVnaXN0cnksXG4gIGdsb2JhbFBvbGxhYmxlUmVnaXN0cnksXG4gIGNyZWF0ZVJlYWR5UG9sbGFibGUsXG59IGZyb20gJy4uL2lvL3BvbGxhYmxlLmpzJ1xuXG4vKipcbiAqIENvbmZpZ3VyYXRpb24gZm9yIHZpcnR1YWwgY2xvY2tcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBWaXJ0dWFsQ2xvY2tDb25maWcgZXh0ZW5kcyBQbHVnaW5Db25maWcge1xuICAvKipcbiAgICogSW5pdGlhbCB3YWxsIHRpbWUgKGRlZmF1bHRzIHRvIFVuaXggZXBvY2gpXG4gICAqL1xuICBpbml0aWFsVGltZT86IERhdGVcblxuICAvKipcbiAgICogSW5pdGlhbCBtb25vdG9uaWMgdGltZSBpbiBuYW5vc2Vjb25kcyAoZGVmYXVsdHMgdG8gMClcbiAgICovXG4gIGluaXRpYWxNb25vdG9uaWM/OiBiaWdpbnRcblxuICAvKipcbiAgICogU2hhcmVkIFZpcnR1YWxDbG9jayBpbnN0YW5jZSAoZm9yIGNvb3JkaW5hdGluZyBtdWx0aXBsZSBwbHVnaW5zKVxuICAgKi9cbiAgY2xvY2s/OiBWaXJ0dWFsQ2xvY2tcbn1cblxuLyoqXG4gKiBWaXJ0dWFsIG1vbm90b25pYyBjbG9jayBpbnN0YW5jZVxuICpcbiAqIFByb3ZpZGVzIGRldGVybWluaXN0aWMgbW9ub3RvbmljIHRpbWUgdGhhdCBjYW4gYmUgY29udHJvbGxlZCBleHRlcm5hbGx5LlxuICovXG5jbGFzcyBWaXJ0dWFsTW9ub3RvbmljQ2xvY2tJbnN0YW5jZSBpbXBsZW1lbnRzIFBsdWdpbkluc3RhbmNlIHtcbiAgcmVhZG9ubHkgY2xvY2s6IFZpcnR1YWxDbG9ja1xuICBwcml2YXRlIHJlYWRvbmx5IHBvbGxhYmxlUmVnaXN0cnk6IFBvbGxhYmxlUmVnaXN0cnlcblxuICBjb25zdHJ1Y3RvcihjbG9jazogVmlydHVhbENsb2NrLCBwb2xsYWJsZVJlZ2lzdHJ5OiBQb2xsYWJsZVJlZ2lzdHJ5KSB7XG4gICAgdGhpcy5jbG9jayA9IGNsb2NrXG4gICAgdGhpcy5wb2xsYWJsZVJlZ2lzdHJ5ID0gcG9sbGFibGVSZWdpc3RyeVxuICB9XG5cbiAgZ2V0SW1wb3J0cygpOiBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPiB7XG4gICAgcmV0dXJuIHtcbiAgICAgIG5vdzogdGhpcy5ub3cuYmluZCh0aGlzKSxcbiAgICAgIHJlc29sdXRpb246IHRoaXMucmVzb2x1dGlvbi5iaW5kKHRoaXMpLFxuICAgICAgJ3N1YnNjcmliZS1pbnN0YW50JzogdGhpcy5zdWJzY3JpYmVJbnN0YW50LmJpbmQodGhpcyksXG4gICAgICAnc3Vic2NyaWJlLWR1cmF0aW9uJzogdGhpcy5zdWJzY3JpYmVEdXJhdGlvbi5iaW5kKHRoaXMpLFxuICAgIH1cbiAgfVxuXG4gIGRlc3Ryb3koKTogdm9pZCB7XG4gICAgLy8gTm8gcmVzb3VyY2VzIHRvIGNsZWFuIHVwXG4gIH1cblxuICAvKipcbiAgICogR2V0IHRoZSBjdXJyZW50IG1vbm90b25pYyBjbG9jayB0aW1lIGluIG5hbm9zZWNvbmRzXG4gICAqL1xuICBwcml2YXRlIG5vdygpOiBiaWdpbnQge1xuICAgIHJldHVybiB0aGlzLmNsb2NrLm1vbm90b25pY05vdygpXG4gIH1cblxuICAvKipcbiAgICogR2V0IHRoZSByZXNvbHV0aW9uIChyZXBvcnQgMSBuYW5vc2Vjb25kIHNpbmNlIHdlJ3JlIHZpcnR1YWwpXG4gICAqL1xuICBwcml2YXRlIHJlc29sdXRpb24oKTogYmlnaW50IHtcbiAgICByZXR1cm4gMW5cbiAgfVxuXG4gIC8qKlxuICAgKiBTdWJzY3JpYmUgdG8gYSBzcGVjaWZpYyBpbnN0YW50XG4gICAqXG4gICAqIEluIHZpcnR1YWwgbW9kZSwgdGhpcyBjcmVhdGVzIGEgcG9sbGFibGUgdGhhdCByZXNvbHZlcyB3aGVuXG4gICAqIHRoZSB2aXJ0dWFsIGNsb2NrIGlzIGFkdmFuY2VkIHBhc3QgdGhlIGluc3RhbnQuXG4gICAqL1xuICBwcml2YXRlIHN1YnNjcmliZUluc3RhbnQod2hlbjogYmlnaW50KTogbnVtYmVyIHtcbiAgICBjb25zdCBub3cgPSB0aGlzLm5vdygpXG4gICAgaWYgKHdoZW4gPD0gbm93KSB7XG4gICAgICAvLyBBbHJlYWR5IHBhc3QgdGhpcyBpbnN0YW50LCBjcmVhdGUgaW1tZWRpYXRlbHkgcmVhZHkgcG9sbGFibGVcbiAgICAgIHJldHVybiBjcmVhdGVSZWFkeVBvbGxhYmxlKHRoaXMucG9sbGFibGVSZWdpc3RyeSlcbiAgICB9XG5cbiAgICAvLyBDcmVhdGUgYSBwb2xsYWJsZSB0aGF0IHJlc29sdmVzIHdoZW4gY2xvY2sgYWR2YW5jZXNcbiAgICByZXR1cm4gdGhpcy5jcmVhdGVWaXJ0dWFsVGltZXJQb2xsYWJsZSh3aGVuKVxuICB9XG5cbiAgLyoqXG4gICAqIFN1YnNjcmliZSB0byBhIGR1cmF0aW9uIGZyb20gbm93XG4gICAqL1xuICBwcml2YXRlIHN1YnNjcmliZUR1cmF0aW9uKGR1cmF0aW9uOiBiaWdpbnQpOiBudW1iZXIge1xuICAgIGNvbnN0IHdoZW4gPSB0aGlzLm5vdygpICsgZHVyYXRpb25cbiAgICByZXR1cm4gdGhpcy5zdWJzY3JpYmVJbnN0YW50KHdoZW4pXG4gIH1cblxuICAvKipcbiAgICogQ3JlYXRlIGEgcG9sbGFibGUgZm9yIGEgdmlydHVhbCB0aW1lclxuICAgKi9cbiAgcHJpdmF0ZSBjcmVhdGVWaXJ0dWFsVGltZXJQb2xsYWJsZSh3aGVuOiBiaWdpbnQpOiBudW1iZXIge1xuICAgIC8vIEZvciB2aXJ0dWFsIHRpbWUsIHdlIGNyZWF0ZSBhIHByb21pc2UgdGhhdCByZXNvbHZlcyB3aGVuXG4gICAgLy8gdGhlIHZpcnR1YWwgY2xvY2sgaXMgYWR2YW5jZWQgcGFzdCB0aGUgdGFyZ2V0IHRpbWUuXG4gICAgLy8gVGhpcyBwb2xscyB1bnRpbCB0aGUgY2xvY2sgaXMgYWR2YW5jZWQgZXh0ZXJuYWxseS5cbiAgICBjb25zdCBjbG9jayA9IHRoaXMuY2xvY2tcblxuICAgIGNvbnN0IHByb21pc2UgPSBuZXcgUHJvbWlzZTx2b2lkPigocmVzb2x2ZSkgPT4ge1xuICAgICAgY29uc3QgY2hlY2tUaW1lID0gKCkgPT4ge1xuICAgICAgICBjb25zdCBub3cgPSBjbG9jay5tb25vdG9uaWNOb3coKVxuICAgICAgICBpZiAobm93ID49IHdoZW4pIHtcbiAgICAgICAgICByZXNvbHZlKClcbiAgICAgICAgfSBlbHNlIHtcbiAgICAgICAgICAvLyBDaGVjayBhZ2FpbiBvbiBuZXh0IHRpY2tcbiAgICAgICAgICBzZXRUaW1lb3V0KGNoZWNrVGltZSwgMClcbiAgICAgICAgfVxuICAgICAgfVxuICAgICAgY2hlY2tUaW1lKClcbiAgICB9KVxuXG4gICAgcmV0dXJuIHRoaXMucG9sbGFibGVSZWdpc3RyeS5jcmVhdGUocHJvbWlzZSlcbiAgfVxuXG4gIC8qKlxuICAgKiBBZHZhbmNlIHRoZSB2aXJ0dWFsIGNsb2NrXG4gICAqXG4gICAqIFRoaXMgaXMgZXhwb3NlZCBmb3IgZXh0ZXJuYWwgY29udHJvbCBpbiB0ZXN0cy5cbiAgICovXG4gIGFkdmFuY2UobmFub3NlY29uZHM6IGJpZ2ludCk6IHZvaWQge1xuICAgIHRoaXMuY2xvY2suYWR2YW5jZShuYW5vc2Vjb25kcylcbiAgfVxufVxuXG4vKipcbiAqIFZpcnR1YWwgd2FsbCBjbG9jayBpbnN0YW5jZVxuICovXG5jbGFzcyBWaXJ0dWFsV2FsbENsb2NrSW5zdGFuY2UgaW1wbGVtZW50cyBQbHVnaW5JbnN0YW5jZSB7XG4gIHJlYWRvbmx5IGNsb2NrOiBWaXJ0dWFsQ2xvY2tcblxuICBjb25zdHJ1Y3RvcihjbG9jazogVmlydHVhbENsb2NrKSB7XG4gICAgdGhpcy5jbG9jayA9IGNsb2NrXG4gIH1cblxuICBnZXRJbXBvcnRzKCk6IFJlY29yZDxzdHJpbmcsIHVua25vd24+IHtcbiAgICByZXR1cm4ge1xuICAgICAgbm93OiB0aGlzLm5vdy5iaW5kKHRoaXMpLFxuICAgICAgcmVzb2x1dGlvbjogdGhpcy5yZXNvbHV0aW9uLmJpbmQodGhpcyksXG4gICAgfVxuICB9XG5cbiAgZGVzdHJveSgpOiB2b2lkIHtcbiAgICAvLyBObyByZXNvdXJjZXMgdG8gY2xlYW4gdXBcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgdGhlIGN1cnJlbnQgd2FsbCBjbG9jayB0aW1lXG4gICAqL1xuICBwcml2YXRlIG5vdygpOiB7IHNlY29uZHM6IGJpZ2ludDsgbmFub3NlY29uZHM6IG51bWJlciB9IHtcbiAgICByZXR1cm4gdGhpcy5jbG9jay53YWxsTm93KClcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgdGhlIHJlc29sdXRpb24gKHJlcG9ydCAxIG5hbm9zZWNvbmQgc2luY2Ugd2UncmUgdmlydHVhbClcbiAgICovXG4gIHByaXZhdGUgcmVzb2x1dGlvbigpOiB7IHNlY29uZHM6IGJpZ2ludDsgbmFub3NlY29uZHM6IG51bWJlciB9IHtcbiAgICByZXR1cm4ge1xuICAgICAgc2Vjb25kczogMG4sXG4gICAgICBuYW5vc2Vjb25kczogMSxcbiAgICB9XG4gIH1cblxuICAvKipcbiAgICogU2V0IHRoZSB3YWxsIHRpbWUgZXh0ZXJuYWxseVxuICAgKi9cbiAgc2V0VGltZShkYXRlOiBEYXRlKTogdm9pZCB7XG4gICAgdGhpcy5jbG9jay5zZXRXYWxsVGltZShkYXRlKVxuICB9XG5cbiAgLyoqXG4gICAqIEFkdmFuY2UgdGhlIHZpcnR1YWwgY2xvY2tcbiAgICovXG4gIGFkdmFuY2UobmFub3NlY29uZHM6IGJpZ2ludCk6IHZvaWQge1xuICAgIHRoaXMuY2xvY2suYWR2YW5jZShuYW5vc2Vjb25kcylcbiAgfVxufVxuXG4vKipcbiAqIFZpcnR1YWwgbW9ub3RvbmljIGNsb2NrIGltcGxlbWVudGF0aW9uXG4gKlxuICogUHJvdmlkZXMgZGV0ZXJtaW5pc3RpYywgY29udHJvbGxhYmxlIG1vbm90b25pYyB0aW1lIGZvcjpcbiAqIC0gVW5pdCB0ZXN0aW5nXG4gKiAtIFNuYXBzaG90IHRlc3RpbmdcbiAqIC0gRGVidWdnaW5nIHRpbWUtc2Vuc2l0aXZlIGNvZGVcbiAqXG4gKiBVc2FnZTpcbiAqIGBgYHR5cGVzY3JpcHRcbiAqIGNvbnN0IGNsb2NrID0gbmV3IFZpcnR1YWxDbG9jaygpXG4gKiBjb25zdCBpbnN0YW5jZSA9IHZpcnR1YWxNb25vdG9uaWNDbG9ja0ltcGxlbWVudGF0aW9uLmNyZWF0ZSh7IGNsb2NrIH0pXG4gKlxuICogLy8gSW4gdGVzdHM6XG4gKiBjbG9jay5hZHZhbmNlKDFfMDAwXzAwMF8wMDBuKSAvLyBBZHZhbmNlIDEgc2Vjb25kXG4gKiBgYGBcbiAqL1xuZXhwb3J0IGNvbnN0IHZpcnR1YWxNb25vdG9uaWNDbG9ja0ltcGxlbWVudGF0aW9uOiBJbXBsZW1lbnRhdGlvbiA9IHtcbiAgbmFtZTogJ3ZpcnR1YWwnLFxuICBkZXNjcmlwdGlvbjogJ0RldGVybWluaXN0aWMgbW9ub3RvbmljIGNsb2NrIGZvciB0ZXN0aW5nJyxcbiAgY3JlYXRlKGNvbmZpZzogUGx1Z2luQ29uZmlnKTogUGx1Z2luSW5zdGFuY2Uge1xuICAgIGNvbnN0IHZpcnR1YWxDb25maWcgPSBjb25maWcgYXMgVmlydHVhbENsb2NrQ29uZmlnXG4gICAgY29uc3QgY2xvY2sgPSB2aXJ0dWFsQ29uZmlnLmNsb2NrID8/IG5ldyBWaXJ0dWFsQ2xvY2sodmlydHVhbENvbmZpZy5pbml0aWFsVGltZSlcbiAgICByZXR1cm4gbmV3IFZpcnR1YWxNb25vdG9uaWNDbG9ja0luc3RhbmNlKGNsb2NrLCBnbG9iYWxQb2xsYWJsZVJlZ2lzdHJ5KVxuICB9LFxufVxuXG4vKipcbiAqIFZpcnR1YWwgd2FsbCBjbG9jayBpbXBsZW1lbnRhdGlvblxuICovXG5leHBvcnQgY29uc3QgdmlydHVhbFdhbGxDbG9ja0ltcGxlbWVudGF0aW9uOiBJbXBsZW1lbnRhdGlvbiA9IHtcbiAgbmFtZTogJ3ZpcnR1YWwnLFxuICBkZXNjcmlwdGlvbjogJ0RldGVybWluaXN0aWMgd2FsbCBjbG9jayBmb3IgdGVzdGluZycsXG4gIGNyZWF0ZShjb25maWc6IFBsdWdpbkNvbmZpZyk6IFBsdWdpbkluc3RhbmNlIHtcbiAgICBjb25zdCB2aXJ0dWFsQ29uZmlnID0gY29uZmlnIGFzIFZpcnR1YWxDbG9ja0NvbmZpZ1xuICAgIGNvbnN0IGNsb2NrID0gdmlydHVhbENvbmZpZy5jbG9jayA/PyBuZXcgVmlydHVhbENsb2NrKHZpcnR1YWxDb25maWcuaW5pdGlhbFRpbWUpXG4gICAgcmV0dXJuIG5ldyBWaXJ0dWFsV2FsbENsb2NrSW5zdGFuY2UoY2xvY2spXG4gIH0sXG59XG5cbi8qKlxuICogQ29udHJvbGxhYmxlIHZpcnR1YWwgY2xvY2sgc3RvcmVcbiAqXG4gKiBQcm92aWRlcyBhIHNoYXJlZCBWaXJ0dWFsQ2xvY2sgaW5zdGFuY2UgYW5kIFdBU0kgaW1wb3J0c1xuICogZm9yIGJvdGggbW9ub3RvbmljIGFuZCB3YWxsIGNsb2Nrcy5cbiAqL1xuZXhwb3J0IGNsYXNzIENvbnRyb2xsYWJsZUNsb2NrU3RvcmUge1xuICByZWFkb25seSBjbG9jazogVmlydHVhbENsb2NrXG4gIHByaXZhdGUgbW9ub3RvbmljSW5zdGFuY2U6IFZpcnR1YWxNb25vdG9uaWNDbG9ja0luc3RhbmNlXG4gIHByaXZhdGUgd2FsbEluc3RhbmNlOiBWaXJ0dWFsV2FsbENsb2NrSW5zdGFuY2VcblxuICBjb25zdHJ1Y3Rvcihpbml0aWFsVGltZT86IERhdGUpIHtcbiAgICB0aGlzLmNsb2NrID0gbmV3IFZpcnR1YWxDbG9jayhpbml0aWFsVGltZSlcbiAgICB0aGlzLm1vbm90b25pY0luc3RhbmNlID0gbmV3IFZpcnR1YWxNb25vdG9uaWNDbG9ja0luc3RhbmNlKHRoaXMuY2xvY2ssIGdsb2JhbFBvbGxhYmxlUmVnaXN0cnkpXG4gICAgdGhpcy53YWxsSW5zdGFuY2UgPSBuZXcgVmlydHVhbFdhbGxDbG9ja0luc3RhbmNlKHRoaXMuY2xvY2spXG4gIH1cblxuICAvKipcbiAgICogR2V0IG1vbm90b25pYyBjbG9jayBpbXBvcnRzXG4gICAqL1xuICBnZXRNb25vdG9uaWNJbXBvcnRzKCk6IFJlY29yZDxzdHJpbmcsIHVua25vd24+IHtcbiAgICByZXR1cm4gdGhpcy5tb25vdG9uaWNJbnN0YW5jZS5nZXRJbXBvcnRzKClcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgd2FsbCBjbG9jayBpbXBvcnRzXG4gICAqL1xuICBnZXRXYWxsSW1wb3J0cygpOiBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPiB7XG4gICAgcmV0dXJuIHRoaXMud2FsbEluc3RhbmNlLmdldEltcG9ydHMoKVxuICB9XG5cbiAgLyoqXG4gICAqIEFkdmFuY2UgdGltZSBieSBuYW5vc2Vjb25kc1xuICAgKi9cbiAgYWR2YW5jZShuYW5vc2Vjb25kczogYmlnaW50KTogdm9pZCB7XG4gICAgdGhpcy5jbG9jay5hZHZhbmNlKG5hbm9zZWNvbmRzKVxuICB9XG5cbiAgLyoqXG4gICAqIEFkdmFuY2UgdGltZSBieSBtaWxsaXNlY29uZHMgKGNvbnZlbmllbmNlKVxuICAgKi9cbiAgYWR2YW5jZU1zKG1pbGxpc2Vjb25kczogbnVtYmVyKTogdm9pZCB7XG4gICAgdGhpcy5hZHZhbmNlKEJpZ0ludChtaWxsaXNlY29uZHMpICogMV8wMDBfMDAwbilcbiAgfVxuXG4gIC8qKlxuICAgKiBBZHZhbmNlIHRpbWUgYnkgc2Vjb25kcyAoY29udmVuaWVuY2UpXG4gICAqL1xuICBhZHZhbmNlU2Vjb25kcyhzZWNvbmRzOiBudW1iZXIpOiB2b2lkIHtcbiAgICB0aGlzLmFkdmFuY2UoQmlnSW50KHNlY29uZHMpICogMV8wMDBfMDAwXzAwMG4pXG4gIH1cblxuICAvKipcbiAgICogU2V0IHdhbGwgdGltZVxuICAgKi9cbiAgc2V0V2FsbFRpbWUoZGF0ZTogRGF0ZSk6IHZvaWQge1xuICAgIHRoaXMuY2xvY2suc2V0V2FsbFRpbWUoZGF0ZSlcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgY3VycmVudCBtb25vdG9uaWMgdGltZSBpbiBuYW5vc2Vjb25kc1xuICAgKi9cbiAgZ2V0IG1vbm90b25pY05vdygpOiBiaWdpbnQge1xuICAgIHJldHVybiB0aGlzLmNsb2NrLm1vbm90b25pY05vdygpXG4gIH1cblxuICAvKipcbiAgICogR2V0IGN1cnJlbnQgd2FsbCB0aW1lXG4gICAqL1xuICBnZXQgd2FsbE5vdygpOiB7IHNlY29uZHM6IGJpZ2ludDsgbmFub3NlY29uZHM6IG51bWJlciB9IHtcbiAgICByZXR1cm4gdGhpcy5jbG9jay53YWxsTm93KClcbiAgfVxuXG4gIC8qKlxuICAgKiBDbGVhbiB1cCByZXNvdXJjZXNcbiAgICovXG4gIGRlc3Ryb3koKTogdm9pZCB7XG4gICAgdGhpcy5tb25vdG9uaWNJbnN0YW5jZS5kZXN0cm95KClcbiAgICB0aGlzLndhbGxJbnN0YW5jZS5kZXN0cm95KClcbiAgfVxufVxuIiwgIi8qKlxuICogd2FzaTpjbG9ja3MgcGx1Z2luIGRlZmluaXRpb25zXG4gKlxuICogSW5jbHVkZXM6XG4gKiAtIHdhc2k6Y2xvY2tzL21vbm90b25pYy1jbG9jayAtIEhpZ2gtcmVzb2x1dGlvbiBtb25vdG9uaWMgdGltZVxuICogLSB3YXNpOmNsb2Nrcy93YWxsLWNsb2NrIC0gV2FsbCBjbG9jayB0aW1lIChyZWFsLXdvcmxkIHRpbWUpXG4gKlxuICogRWFjaCBpbnRlcmZhY2Ugc3VwcG9ydHMgbXVsdGlwbGUgaW1wbGVtZW50YXRpb25zOlxuICogLSBwZXJmb3JtYW5jZS9kYXRlOiBTdGFuZGFyZCBpbXBsZW1lbnRhdGlvbnMgdXNpbmcgYnJvd3NlciBBUElzXG4gKiAtIHZpcnR1YWw6IERldGVybWluaXN0aWMgaW1wbGVtZW50YXRpb25zIGZvciB0ZXN0aW5nXG4gKi9cblxuaW1wb3J0IHR5cGUgeyBXYXNpUGx1Z2luLCBXYXNpSW50ZXJmYWNlIH0gZnJvbSAnLi4vLi4vY29yZS90eXBlcy5qcydcbmltcG9ydCB7IGNyZWF0ZVBsdWdpbiB9IGZyb20gJy4uL3BsdWdpbi1iYXNlLmpzJ1xuaW1wb3J0IHsgcGVyZm9ybWFuY2VDbG9ja0ltcGxlbWVudGF0aW9uIH0gZnJvbSAnLi9pbXBsLXBlcmZvcm1hbmNlLmpzJ1xuaW1wb3J0IHsgZGF0ZUNsb2NrSW1wbGVtZW50YXRpb24gfSBmcm9tICcuL2ltcGwtZGF0ZS5qcydcbmltcG9ydCB7XG4gIHZpcnR1YWxNb25vdG9uaWNDbG9ja0ltcGxlbWVudGF0aW9uLFxuICB2aXJ0dWFsV2FsbENsb2NrSW1wbGVtZW50YXRpb24sXG59IGZyb20gJy4vaW1wbC12aXJ0dWFsLmpzJ1xuXG4vKipcbiAqIFdBU0kgbW9ub3RvbmljIGNsb2NrIGludGVyZmFjZSBkZWZpbml0aW9uXG4gKi9cbmV4cG9ydCBjb25zdCBNT05PVE9OSUNfQ0xPQ0tfSU5URVJGQUNFOiBXYXNpSW50ZXJmYWNlID0ge1xuICBwYWNrYWdlOiAnd2FzaTpjbG9ja3MnLFxuICBuYW1lOiAnbW9ub3RvbmljLWNsb2NrJyxcbiAgdmVyc2lvbjogJzAuMi4wJyxcbn1cblxuLyoqXG4gKiBXQVNJIHdhbGwgY2xvY2sgaW50ZXJmYWNlIGRlZmluaXRpb25cbiAqL1xuZXhwb3J0IGNvbnN0IFdBTExfQ0xPQ0tfSU5URVJGQUNFOiBXYXNpSW50ZXJmYWNlID0ge1xuICBwYWNrYWdlOiAnd2FzaTpjbG9ja3MnLFxuICBuYW1lOiAnd2FsbC1jbG9jaycsXG4gIHZlcnNpb246ICcwLjIuMCcsXG59XG5cbi8qKlxuICogd2FzaTpjbG9ja3MvbW9ub3RvbmljLWNsb2NrIHBsdWdpblxuICpcbiAqIFByb3ZpZGVzIGhpZ2gtcmVzb2x1dGlvbiBtb25vdG9uaWMgdGltZS5cbiAqXG4gKiBJbXBsZW1lbnRhdGlvbnM6XG4gKiAtIHBlcmZvcm1hbmNlOiBwZXJmb3JtYW5jZS5ub3coKSAoZGVmYXVsdCwgaGlnaCByZXNvbHV0aW9uKVxuICogLSB2aXJ0dWFsOiBEZXRlcm1pbmlzdGljIGNvbnRyb2xsYWJsZSB0aW1lIChmb3IgdGVzdGluZylcbiAqL1xuZXhwb3J0IGNvbnN0IG1vbm90b25pY0Nsb2NrUGx1Z2luOiBXYXNpUGx1Z2luID0gY3JlYXRlUGx1Z2luKFxuICBNT05PVE9OSUNfQ0xPQ0tfSU5URVJGQUNFLFxuICB7XG4gICAgcGVyZm9ybWFuY2U6IHBlcmZvcm1hbmNlQ2xvY2tJbXBsZW1lbnRhdGlvbixcbiAgICB2aXJ0dWFsOiB2aXJ0dWFsTW9ub3RvbmljQ2xvY2tJbXBsZW1lbnRhdGlvbixcbiAgfSxcbiAgJ3BlcmZvcm1hbmNlJ1xuKVxuXG4vKipcbiAqIHdhc2k6Y2xvY2tzL3dhbGwtY2xvY2sgcGx1Z2luXG4gKlxuICogUHJvdmlkZXMgd2FsbCBjbG9jayB0aW1lIChyZWFsLXdvcmxkIHRpbWUpLlxuICpcbiAqIEltcGxlbWVudGF0aW9uczpcbiAqIC0gZGF0ZTogRGF0ZS5ub3coKSAoZGVmYXVsdClcbiAqIC0gdmlydHVhbDogRGV0ZXJtaW5pc3RpYyBjb250cm9sbGFibGUgdGltZSAoZm9yIHRlc3RpbmcpXG4gKi9cbmV4cG9ydCBjb25zdCB3YWxsQ2xvY2tQbHVnaW46IFdhc2lQbHVnaW4gPSBjcmVhdGVQbHVnaW4oXG4gIFdBTExfQ0xPQ0tfSU5URVJGQUNFLFxuICB7XG4gICAgZGF0ZTogZGF0ZUNsb2NrSW1wbGVtZW50YXRpb24sXG4gICAgdmlydHVhbDogdmlydHVhbFdhbGxDbG9ja0ltcGxlbWVudGF0aW9uLFxuICB9LFxuICAnZGF0ZSdcbilcblxuLyoqXG4gKiBBbGwgY2xvY2sgcGx1Z2lucyBmb3IgY29udmVuaWVudCByZWdpc3RyYXRpb25cbiAqL1xuZXhwb3J0IGNvbnN0IGNsb2Nrc1BsdWdpbnM6IFdhc2lQbHVnaW5bXSA9IFtcbiAgbW9ub3RvbmljQ2xvY2tQbHVnaW4sXG4gIHdhbGxDbG9ja1BsdWdpbixcbl1cbiIsICJleHBvcnQgeyBDb250cm9sbGFibGVDbG9ja1N0b3JlLCBNT05PVE9OSUNfQ0xPQ0tfSU5URVJGQUNFLCBXQUxMX0NMT0NLX0lOVEVSRkFDRSwgY2xvY2tzUGx1Z2lucywgZGF0ZUNsb2NrSW1wbGVtZW50YXRpb24sIG1vbm90b25pY0Nsb2NrUGx1Z2luLCBwZXJmb3JtYW5jZUNsb2NrSW1wbGVtZW50YXRpb24sIHZpcnR1YWxNb25vdG9uaWNDbG9ja0ltcGxlbWVudGF0aW9uLCB2aXJ0dWFsV2FsbENsb2NrSW1wbGVtZW50YXRpb24sIHdhbGxDbG9ja1BsdWdpbiB9IGZyb20gJy4uLy4uLy4uL2NodW5rLUZHUFFaRzVOLmpzJztcbmltcG9ydCAnLi4vLi4vLi4vY2h1bmstU0c3NUpRUUIuanMnO1xuaW1wb3J0ICcuLi8uLi8uLi9jaHVuay1OQkoyUjdBQS5qcyc7XG5pbXBvcnQgJy4uLy4uLy4uL2NodW5rLVlMSk9XQlhQLmpzJztcbmltcG9ydCAnLi4vLi4vLi4vY2h1bmstVFYzNk9NQlguanMnO1xuaW1wb3J0ICcuLi8uLi8uLi9jaHVuay00UVZMT0FPSS5qcyc7XG5pbXBvcnQgJy4uLy4uLy4uL2NodW5rLVZOT0ZDT0dHLmpzJztcbmltcG9ydCAnLi4vLi4vLi4vY2h1bmstUFo1QVkzMkMuanMnO1xuLy8jIHNvdXJjZU1hcHBpbmdVUkw9aW5kZXguanMubWFwXG4vLyMgc291cmNlTWFwcGluZ1VSTD1pbmRleC5qcy5tYXAiLCAiLyoqXG4gKiBTdHJlYW0gaW1wbGVtZW50YXRpb25zIGZvciB3YXNpOmlvL3N0cmVhbXNcbiAqXG4gKiBQcm92aWRlcyBpbnB1dCBhbmQgb3V0cHV0IHN0cmVhbSBhYnN0cmFjdGlvbnMgdGhhdCBtYXAgdG9cbiAqIEphdmFTY3JpcHQgcmVhZGFibGUvd3JpdGFibGUgcGF0dGVybnMuXG4gKi9cblxuaW1wb3J0IHsgV2FzaUVycm9yLCBXYXNpRXJyb3JDb2RlIH0gZnJvbSAnLi4vLi4vLi4vc2hhcmVkL2Vycm9ycy5qcydcbmltcG9ydCB7IFBvbGxhYmxlUmVnaXN0cnksIGNyZWF0ZVJlYWR5UG9sbGFibGUgfSBmcm9tICcuL3BvbGxhYmxlLmpzJ1xuaW1wb3J0IHR5cGUgeyBQbHVnaW5Db25maWcgfSBmcm9tICcuLi8uLi9jb3JlL3R5cGVzLmpzJ1xuaW1wb3J0IHtcbiAgY29udGV4dEZyb21Db25maWcsXG4gIGdsb2JhbFJlc291cmNlQ29udGV4dCxcbn0gZnJvbSAnLi4vLi4vY29yZS9yZXNvdXJjZS1jb250ZXh0LmpzJ1xuXG4vKipcbiAqIFN0cmVhbSBlcnJvciB0eXBlIG1hdGNoaW5nIFdBU0kgc3RyZWFtLWVycm9yXG4gKi9cbmV4cG9ydCB0eXBlIFN0cmVhbUVycm9yID1cbiAgfCB7IHRhZzogJ2xhc3Qtb3BlcmF0aW9uLWZhaWxlZCc7IHZhbDogRXJyb3IgfVxuICB8IHsgdGFnOiAnY2xvc2VkJyB9XG5cbi8qKlxuICogQmFzZSBpbnRlcmZhY2UgZm9yIHN0cmVhbXNcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBTdHJlYW1CYXNlIHtcbiAgLyoqIFJlc291cmNlIGhhbmRsZSAqL1xuICByZWFkb25seSBoYW5kbGU6IG51bWJlclxuICAvKiogQ2hlY2sgaWYgdGhlIHN0cmVhbSBpcyBjbG9zZWQgKi9cbiAgaXNDbG9zZWQoKTogYm9vbGVhblxuICAvKiogQ2xvc2UgdGhlIHN0cmVhbSAqL1xuICBjbG9zZSgpOiB2b2lkXG59XG5cbi8qKlxuICogSW5wdXQgc3RyZWFtIGludGVyZmFjZSBtYXRjaGluZyB3YXNpOmlvL3N0cmVhbXMgaW5wdXQtc3RyZWFtXG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgSW5wdXRTdHJlYW0gZXh0ZW5kcyBTdHJlYW1CYXNlIHtcbiAgLyoqIFJlYWQgdXAgdG8gbGVuIGJ5dGVzICovXG4gIHJlYWQobGVuOiBiaWdpbnQpOiBVaW50OEFycmF5IHwgU3RyZWFtRXJyb3JcbiAgLyoqIEJsb2NraW5nIHJlYWQgLSByZXR1cm5zIGRhdGEgb3Igc3RyZWFtIGVycm9yICovXG4gIGJsb2NraW5nUmVhZChsZW46IGJpZ2ludCk6IChVaW50OEFycmF5IHwgU3RyZWFtRXJyb3IpIHwgUHJvbWlzZTxVaW50OEFycmF5IHwgU3RyZWFtRXJyb3I+XG4gIC8qKiBTa2lwIHVwIHRvIGxlbiBieXRlcyAqL1xuICBza2lwKGxlbjogYmlnaW50KTogYmlnaW50IHwgU3RyZWFtRXJyb3JcbiAgLyoqIEdldCBhIHBvbGxhYmxlIGZvciB3aGVuIGRhdGEgaXMgYXZhaWxhYmxlICovXG4gIHN1YnNjcmliZShyZWdpc3RyeTogUG9sbGFibGVSZWdpc3RyeSk6IG51bWJlclxufVxuXG4vKipcbiAqIE91dHB1dCBzdHJlYW0gaW50ZXJmYWNlIG1hdGNoaW5nIHdhc2k6aW8vc3RyZWFtcyBvdXRwdXQtc3RyZWFtXG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgT3V0cHV0U3RyZWFtIGV4dGVuZHMgU3RyZWFtQmFzZSB7XG4gIC8qKiBDaGVjayBob3cgbWFueSBieXRlcyBjYW4gYmUgd3JpdHRlbiB3aXRob3V0IGJsb2NraW5nICovXG4gIGNoZWNrV3JpdGUoKTogYmlnaW50IHwgU3RyZWFtRXJyb3JcbiAgLyoqIFdyaXRlIGJ5dGVzIChtYXkgd3JpdGUgZmV3ZXIgdGhhbiByZXF1ZXN0ZWQpICovXG4gIHdyaXRlKGNvbnRlbnRzOiBVaW50OEFycmF5KTogU3RyZWFtRXJyb3IgfCB1bmRlZmluZWRcbiAgLyoqIFdyaXRlIGJ5dGVzLCBibG9ja2luZyB1bnRpbCBhbGwgYXJlIHdyaXR0ZW4gKi9cbiAgYmxvY2tpbmdXcml0ZUFuZEZsdXNoKGNvbnRlbnRzOiBVaW50OEFycmF5KTogKFN0cmVhbUVycm9yIHwgdW5kZWZpbmVkKSB8IFByb21pc2U8U3RyZWFtRXJyb3IgfCB1bmRlZmluZWQ+XG4gIC8qKiBGbHVzaCB0aGUgc3RyZWFtICovXG4gIGZsdXNoKCk6IFN0cmVhbUVycm9yIHwgdW5kZWZpbmVkXG4gIC8qKiBCbG9ja2luZyBmbHVzaCAqL1xuICBibG9ja2luZ0ZsdXNoKCk6IChTdHJlYW1FcnJvciB8IHVuZGVmaW5lZCkgfCBQcm9taXNlPFN0cmVhbUVycm9yIHwgdW5kZWZpbmVkPlxuICAvKiogR2V0IGEgcG9sbGFibGUgZm9yIHdoZW4gdGhlIHN0cmVhbSBjYW4gYWNjZXB0IHdyaXRlcyAqL1xuICBzdWJzY3JpYmUocmVnaXN0cnk6IFBvbGxhYmxlUmVnaXN0cnkpOiBudW1iZXJcbiAgLyoqIFdyaXRlIHplcm9lcyAqL1xuICB3cml0ZVplcm9lcyhsZW46IGJpZ2ludCk6IFN0cmVhbUVycm9yIHwgdW5kZWZpbmVkXG4gIC8qKiBTcGxpY2UgZnJvbSBhbiBpbnB1dCBzdHJlYW0gKi9cbiAgc3BsaWNlKHNyYzogSW5wdXRTdHJlYW0sIGxlbjogYmlnaW50KTogYmlnaW50IHwgU3RyZWFtRXJyb3Jcbn1cblxuLyoqXG4gKiBTdHJlYW0gaGFuZGxlIG1hbmFnZXJcbiAqL1xuZXhwb3J0IGNsYXNzIFN0cmVhbVJlZ2lzdHJ5IHtcbiAgcHJpdmF0ZSBuZXh0SGFuZGxlID0gMVxuICBwcml2YXRlIHJlYWRvbmx5IHN0cmVhbXM6IE1hcDxudW1iZXIsIFN0cmVhbUJhc2U+ID0gbmV3IE1hcCgpXG5cbiAgLyoqXG4gICAqIFJlZ2lzdGVyIGEgc3RyZWFtIGFuZCByZXR1cm4gaXRzIGhhbmRsZVxuICAgKi9cbiAgcmVnaXN0ZXI8VCBleHRlbmRzIFN0cmVhbUJhc2U+KHN0cmVhbTogVCk6IG51bWJlciB7XG4gICAgY29uc3QgaGFuZGxlID0gdGhpcy5uZXh0SGFuZGxlKytcbiAgICA7KHN0cmVhbSBhcyB7IGhhbmRsZTogbnVtYmVyIH0pLmhhbmRsZSA9IGhhbmRsZVxuICAgIHRoaXMuc3RyZWFtcy5zZXQoaGFuZGxlLCBzdHJlYW0pXG4gICAgcmV0dXJuIGhhbmRsZVxuICB9XG5cbiAgLyoqXG4gICAqIEdldCBhIHN0cmVhbSBieSBoYW5kbGVcbiAgICovXG4gIGdldChoYW5kbGU6IG51bWJlcik6IFN0cmVhbUJhc2UgfCB1bmRlZmluZWQge1xuICAgIHJldHVybiB0aGlzLnN0cmVhbXMuZ2V0KGhhbmRsZSlcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgYW4gaW5wdXQgc3RyZWFtIGJ5IGhhbmRsZVxuICAgKi9cbiAgZ2V0SW5wdXQoaGFuZGxlOiBudW1iZXIpOiBJbnB1dFN0cmVhbSB8IHVuZGVmaW5lZCB7XG4gICAgY29uc3Qgc3RyZWFtID0gdGhpcy5zdHJlYW1zLmdldChoYW5kbGUpXG4gICAgaWYgKHN0cmVhbSAmJiAncmVhZCcgaW4gc3RyZWFtKSB7XG4gICAgICByZXR1cm4gc3RyZWFtIGFzIElucHV0U3RyZWFtXG4gICAgfVxuICAgIHJldHVybiB1bmRlZmluZWRcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgYW4gb3V0cHV0IHN0cmVhbSBieSBoYW5kbGVcbiAgICovXG4gIGdldE91dHB1dChoYW5kbGU6IG51bWJlcik6IE91dHB1dFN0cmVhbSB8IHVuZGVmaW5lZCB7XG4gICAgY29uc3Qgc3RyZWFtID0gdGhpcy5zdHJlYW1zLmdldChoYW5kbGUpXG4gICAgaWYgKHN0cmVhbSAmJiAnd3JpdGUnIGluIHN0cmVhbSkge1xuICAgICAgcmV0dXJuIHN0cmVhbSBhcyBPdXRwdXRTdHJlYW1cbiAgICB9XG4gICAgcmV0dXJuIHVuZGVmaW5lZFxuICB9XG5cbiAgLyoqXG4gICAqIERyb3AgYSBzdHJlYW1cbiAgICovXG4gIGRyb3AoaGFuZGxlOiBudW1iZXIpOiBib29sZWFuIHtcbiAgICBjb25zdCBzdHJlYW0gPSB0aGlzLnN0cmVhbXMuZ2V0KGhhbmRsZSlcbiAgICBpZiAoc3RyZWFtKSB7XG4gICAgICBzdHJlYW0uY2xvc2UoKVxuICAgICAgcmV0dXJuIHRoaXMuc3RyZWFtcy5kZWxldGUoaGFuZGxlKVxuICAgIH1cbiAgICByZXR1cm4gZmFsc2VcbiAgfVxuXG4gIC8qKlxuICAgKiBDbGVhciBhbGwgc3RyZWFtc1xuICAgKi9cbiAgY2xlYXIoKTogdm9pZCB7XG4gICAgZm9yIChjb25zdCBzdHJlYW0gb2YgdGhpcy5zdHJlYW1zLnZhbHVlcygpKSB7XG4gICAgICBzdHJlYW0uY2xvc2UoKVxuICAgIH1cbiAgICB0aGlzLnN0cmVhbXMuY2xlYXIoKVxuICB9XG5cbiAgLyoqXG4gICAqIEdldCB0aGUgbnVtYmVyIG9mIGFjdGl2ZSBzdHJlYW1zXG4gICAqL1xuICBnZXQgc2l6ZSgpOiBudW1iZXIge1xuICAgIHJldHVybiB0aGlzLnN0cmVhbXMuc2l6ZVxuICB9XG59XG5cbi8qKlxuICogTWVtb3J5LWJhY2tlZCBpbnB1dCBzdHJlYW1cbiAqL1xuZXhwb3J0IGNsYXNzIE1lbW9yeUlucHV0U3RyZWFtIGltcGxlbWVudHMgSW5wdXRTdHJlYW0ge1xuICBoYW5kbGUgPSAwXG4gIHByaXZhdGUgZGF0YTogVWludDhBcnJheVxuICBwcml2YXRlIHBvc2l0aW9uID0gMFxuICBwcml2YXRlIGNsb3NlZCA9IGZhbHNlXG5cbiAgY29uc3RydWN0b3IoZGF0YTogVWludDhBcnJheSkge1xuICAgIHRoaXMuZGF0YSA9IGRhdGFcbiAgfVxuXG4gIGlzQ2xvc2VkKCk6IGJvb2xlYW4ge1xuICAgIHJldHVybiB0aGlzLmNsb3NlZFxuICB9XG5cbiAgY2xvc2UoKTogdm9pZCB7XG4gICAgdGhpcy5jbG9zZWQgPSB0cnVlXG4gIH1cblxuICByZWFkKGxlbjogYmlnaW50KTogVWludDhBcnJheSB8IFN0cmVhbUVycm9yIHtcbiAgICBpZiAodGhpcy5jbG9zZWQpIHtcbiAgICAgIHJldHVybiB7IHRhZzogJ2Nsb3NlZCcgfVxuICAgIH1cblxuICAgIGNvbnN0IGxlbmd0aCA9IE1hdGgubWluKE51bWJlcihsZW4pLCB0aGlzLmRhdGEubGVuZ3RoIC0gdGhpcy5wb3NpdGlvbilcbiAgICBpZiAobGVuZ3RoID09PSAwICYmIHRoaXMucG9zaXRpb24gPj0gdGhpcy5kYXRhLmxlbmd0aCkge1xuICAgICAgcmV0dXJuIHsgdGFnOiAnY2xvc2VkJyB9XG4gICAgfVxuXG4gICAgY29uc3QgcmVzdWx0ID0gdGhpcy5kYXRhLnNsaWNlKHRoaXMucG9zaXRpb24sIHRoaXMucG9zaXRpb24gKyBsZW5ndGgpXG4gICAgdGhpcy5wb3NpdGlvbiArPSBsZW5ndGhcbiAgICByZXR1cm4gcmVzdWx0XG4gIH1cblxuICBibG9ja2luZ1JlYWQobGVuOiBiaWdpbnQpOiBVaW50OEFycmF5IHwgU3RyZWFtRXJyb3Ige1xuICAgIC8vIE1lbW9yeSBzdHJlYW1zIGFyZSBhbHdheXMgcmVhZHksIHNvIHRoaXMgaXMgdGhlIHNhbWUgYXMgcmVhZFxuICAgIHJldHVybiB0aGlzLnJlYWQobGVuKVxuICB9XG5cbiAgc2tpcChsZW46IGJpZ2ludCk6IGJpZ2ludCB8IFN0cmVhbUVycm9yIHtcbiAgICBpZiAodGhpcy5jbG9zZWQpIHtcbiAgICAgIHJldHVybiB7IHRhZzogJ2Nsb3NlZCcgfVxuICAgIH1cblxuICAgIGNvbnN0IHNraXBBbW91bnQgPSBNYXRoLm1pbihOdW1iZXIobGVuKSwgdGhpcy5kYXRhLmxlbmd0aCAtIHRoaXMucG9zaXRpb24pXG4gICAgdGhpcy5wb3NpdGlvbiArPSBza2lwQW1vdW50XG4gICAgcmV0dXJuIEJpZ0ludChza2lwQW1vdW50KVxuICB9XG5cbiAgc3Vic2NyaWJlKHJlZ2lzdHJ5OiBQb2xsYWJsZVJlZ2lzdHJ5KTogbnVtYmVyIHtcbiAgICAvLyBNZW1vcnkgc3RyZWFtcyBhcmUgYWx3YXlzIHJlYWR5XG4gICAgcmV0dXJuIGNyZWF0ZVJlYWR5UG9sbGFibGUocmVnaXN0cnkpXG4gIH1cblxuICAvKipcbiAgICogR2V0IHJlbWFpbmluZyBieXRlcyBhdmFpbGFibGVcbiAgICovXG4gIGF2YWlsYWJsZSgpOiBudW1iZXIge1xuICAgIHJldHVybiB0aGlzLmRhdGEubGVuZ3RoIC0gdGhpcy5wb3NpdGlvblxuICB9XG59XG5cbi8qKlxuICogSW5wdXQgc3RyZWFtIGJhY2tlZCBieSBhIFdIQVRXRyBgUmVhZGFibGVTdHJlYW08VWludDhBcnJheT5gIChlLmcuIGEgZmV0Y2hcbiAqIGBSZXNwb25zZS5ib2R5YCkuIEEgYmFja2dyb3VuZCBwdW1wIGRyYWlucyB0aGUgcmVhZGVyIGludG8gYW4gaW50ZXJuYWwgYnVmZmVyLFxuICogc28gdGhlIGJvZHkgaXMgY29uc3VtZWQgaW5jcmVtZW50YWxseSBpbnN0ZWFkIG9mIGJlaW5nIGZ1bGx5IG1hdGVyaWFsaXplZC5cbiAqXG4gKiBgcmVhZGAgaXMgbm9uLWJsb2NraW5nIChyZXR1cm5zIHdoYXRldmVyIGlzIGJ1ZmZlcmVkLCBwb3NzaWJseSBlbXB0eSk7XG4gKiBgYmxvY2tpbmdSZWFkYCBpcyBnZW51aW5lbHkgYXN5bmMgKGl0IGF3YWl0cyB0aGUgbmV4dCBjaHVuayksIHNvIHRoaXMgaXMgZm9yXG4gKiBhc3luYy9KU1BJIGV4ZWN1dGlvbiBjb250ZXh0cyDigJQgc3luY2hyb25vdXMgamNvIHRyYW1wb2xpbmVzIHNob3VsZCB1c2UgdGhlXG4gKiBidWZmZXJlZCB7QGxpbmsgTWVtb3J5SW5wdXRTdHJlYW19IGluc3RlYWQuXG4gKi9cbmV4cG9ydCBjbGFzcyBSZWFkYWJsZVN0cmVhbUlucHV0U3RyZWFtIGltcGxlbWVudHMgSW5wdXRTdHJlYW0ge1xuICBoYW5kbGUgPSAwXG4gIHByaXZhdGUgcmVhZG9ubHkgcmVhZGVyOiBSZWFkYWJsZVN0cmVhbURlZmF1bHRSZWFkZXI8VWludDhBcnJheT5cbiAgcHJpdmF0ZSByZWFkb25seSBjaHVua3M6IFVpbnQ4QXJyYXlbXSA9IFtdXG4gIHByaXZhdGUgb2Zmc2V0ID0gMFxuICBwcml2YXRlIGVuZGVkID0gZmFsc2VcbiAgcHJpdmF0ZSBjbG9zZWQgPSBmYWxzZVxuICBwcml2YXRlIGZhaWx1cmU6IEVycm9yIHwgbnVsbCA9IG51bGxcbiAgcHJpdmF0ZSB3YWl0ZXJzOiBBcnJheTwoKSA9PiB2b2lkPiA9IFtdXG5cbiAgY29uc3RydWN0b3Ioc3RyZWFtOiBSZWFkYWJsZVN0cmVhbTxVaW50OEFycmF5Pikge1xuICAgIHRoaXMucmVhZGVyID0gc3RyZWFtLmdldFJlYWRlcigpXG4gICAgdm9pZCB0aGlzLnB1bXAoKVxuICB9XG5cbiAgcHJpdmF0ZSBhc3luYyBwdW1wKCk6IFByb21pc2U8dm9pZD4ge1xuICAgIHRyeSB7XG4gICAgICBmb3IgKDs7KSB7XG4gICAgICAgIGNvbnN0IHsgZG9uZSwgdmFsdWUgfSA9IGF3YWl0IHRoaXMucmVhZGVyLnJlYWQoKVxuICAgICAgICBpZiAoZG9uZSkgYnJlYWtcbiAgICAgICAgaWYgKHZhbHVlICYmIHZhbHVlLmxlbmd0aCA+IDApIHtcbiAgICAgICAgICB0aGlzLmNodW5rcy5wdXNoKHZhbHVlKVxuICAgICAgICAgIHRoaXMud2FrZSgpXG4gICAgICAgIH1cbiAgICAgIH1cbiAgICB9IGNhdGNoIChlKSB7XG4gICAgICB0aGlzLmZhaWx1cmUgPSBlIGluc3RhbmNlb2YgRXJyb3IgPyBlIDogbmV3IEVycm9yKFN0cmluZyhlKSlcbiAgICB9IGZpbmFsbHkge1xuICAgICAgdGhpcy5lbmRlZCA9IHRydWVcbiAgICAgIHRoaXMud2FrZSgpXG4gICAgfVxuICB9XG5cbiAgcHJpdmF0ZSB3YWtlKCk6IHZvaWQge1xuICAgIGNvbnN0IHdhaXRlcnMgPSB0aGlzLndhaXRlcnNcbiAgICB0aGlzLndhaXRlcnMgPSBbXVxuICAgIGZvciAoY29uc3QgcmVzb2x2ZSBvZiB3YWl0ZXJzKSByZXNvbHZlKClcbiAgfVxuXG4gIHByaXZhdGUgYnVmZmVyZWRCeXRlcygpOiBudW1iZXIge1xuICAgIGxldCB0b3RhbCA9IC10aGlzLm9mZnNldFxuICAgIGZvciAoY29uc3QgYyBvZiB0aGlzLmNodW5rcykgdG90YWwgKz0gYy5sZW5ndGhcbiAgICByZXR1cm4gdG90YWxcbiAgfVxuXG4gIHByaXZhdGUgZHJhaW4obWF4TGVuOiBudW1iZXIpOiBVaW50OEFycmF5IHtcbiAgICBjb25zdCB0YWtlID0gTWF0aC5taW4obWF4TGVuLCB0aGlzLmJ1ZmZlcmVkQnl0ZXMoKSlcbiAgICBjb25zdCByZXN1bHQgPSBuZXcgVWludDhBcnJheShNYXRoLm1heCgwLCB0YWtlKSlcbiAgICBsZXQgd3JpdHRlbiA9IDBcbiAgICB3aGlsZSAod3JpdHRlbiA8IHRha2UgJiYgdGhpcy5jaHVua3MubGVuZ3RoID4gMCkge1xuICAgICAgY29uc3QgY2h1bmsgPSB0aGlzLmNodW5rc1swXSFcbiAgICAgIGNvbnN0IG4gPSBNYXRoLm1pbih0YWtlIC0gd3JpdHRlbiwgY2h1bmsubGVuZ3RoIC0gdGhpcy5vZmZzZXQpXG4gICAgICByZXN1bHQuc2V0KGNodW5rLnN1YmFycmF5KHRoaXMub2Zmc2V0LCB0aGlzLm9mZnNldCArIG4pLCB3cml0dGVuKVxuICAgICAgd3JpdHRlbiArPSBuXG4gICAgICB0aGlzLm9mZnNldCArPSBuXG4gICAgICBpZiAodGhpcy5vZmZzZXQgPj0gY2h1bmsubGVuZ3RoKSB7XG4gICAgICAgIHRoaXMuY2h1bmtzLnNoaWZ0KClcbiAgICAgICAgdGhpcy5vZmZzZXQgPSAwXG4gICAgICB9XG4gICAgfVxuICAgIHJldHVybiByZXN1bHRcbiAgfVxuXG4gIGlzQ2xvc2VkKCk6IGJvb2xlYW4ge1xuICAgIHJldHVybiB0aGlzLmNsb3NlZFxuICB9XG5cbiAgY2xvc2UoKTogdm9pZCB7XG4gICAgaWYgKHRoaXMuY2xvc2VkKSByZXR1cm5cbiAgICB0aGlzLmNsb3NlZCA9IHRydWVcbiAgICB2b2lkIHRoaXMucmVhZGVyLmNhbmNlbCgpLmNhdGNoKCgpID0+IHt9KVxuICAgIHRoaXMud2FrZSgpXG4gIH1cblxuICByZWFkKGxlbjogYmlnaW50KTogVWludDhBcnJheSB8IFN0cmVhbUVycm9yIHtcbiAgICBpZiAodGhpcy5jbG9zZWQpIHJldHVybiB7IHRhZzogJ2Nsb3NlZCcgfVxuICAgIGlmICh0aGlzLmJ1ZmZlcmVkQnl0ZXMoKSA+IDApIHJldHVybiB0aGlzLmRyYWluKE51bWJlcihsZW4pKVxuICAgIGlmICh0aGlzLmZhaWx1cmUpIHJldHVybiB7IHRhZzogJ2xhc3Qtb3BlcmF0aW9uLWZhaWxlZCcsIHZhbDogdGhpcy5mYWlsdXJlIH1cbiAgICBpZiAodGhpcy5lbmRlZCkgcmV0dXJuIHsgdGFnOiAnY2xvc2VkJyB9XG4gICAgcmV0dXJuIG5ldyBVaW50OEFycmF5KDApIC8vIG9wZW4sIGJ1dCBubyBkYXRhIHJlYWR5IHlldFxuICB9XG5cbiAgYXN5bmMgYmxvY2tpbmdSZWFkKGxlbjogYmlnaW50KTogUHJvbWlzZTxVaW50OEFycmF5IHwgU3RyZWFtRXJyb3I+IHtcbiAgICBmb3IgKDs7KSB7XG4gICAgICBpZiAodGhpcy5jbG9zZWQpIHJldHVybiB7IHRhZzogJ2Nsb3NlZCcgfVxuICAgICAgaWYgKHRoaXMuYnVmZmVyZWRCeXRlcygpID4gMCkgcmV0dXJuIHRoaXMuZHJhaW4oTnVtYmVyKGxlbikpXG4gICAgICBpZiAodGhpcy5mYWlsdXJlKSByZXR1cm4geyB0YWc6ICdsYXN0LW9wZXJhdGlvbi1mYWlsZWQnLCB2YWw6IHRoaXMuZmFpbHVyZSB9XG4gICAgICBpZiAodGhpcy5lbmRlZCkgcmV0dXJuIHsgdGFnOiAnY2xvc2VkJyB9XG4gICAgICBhd2FpdCBuZXcgUHJvbWlzZTx2b2lkPigocmVzb2x2ZSkgPT4gdGhpcy53YWl0ZXJzLnB1c2gocmVzb2x2ZSkpXG4gICAgfVxuICB9XG5cbiAgc2tpcChsZW46IGJpZ2ludCk6IGJpZ2ludCB8IFN0cmVhbUVycm9yIHtcbiAgICBpZiAodGhpcy5jbG9zZWQpIHJldHVybiB7IHRhZzogJ2Nsb3NlZCcgfVxuICAgIGlmICh0aGlzLmJ1ZmZlcmVkQnl0ZXMoKSA9PT0gMCkge1xuICAgICAgcmV0dXJuIHRoaXMuZW5kZWQgPyB7IHRhZzogJ2Nsb3NlZCcgfSA6IDBuXG4gICAgfVxuICAgIGNvbnN0IGJlZm9yZSA9IHRoaXMuYnVmZmVyZWRCeXRlcygpXG4gICAgdGhpcy5kcmFpbihOdW1iZXIobGVuKSlcbiAgICByZXR1cm4gQmlnSW50KGJlZm9yZSAtIHRoaXMuYnVmZmVyZWRCeXRlcygpKVxuICB9XG5cbiAgc3Vic2NyaWJlKHJlZ2lzdHJ5OiBQb2xsYWJsZVJlZ2lzdHJ5KTogbnVtYmVyIHtcbiAgICBpZiAodGhpcy5idWZmZXJlZEJ5dGVzKCkgPiAwIHx8IHRoaXMuZW5kZWQgfHwgdGhpcy5jbG9zZWQpIHtcbiAgICAgIHJldHVybiBjcmVhdGVSZWFkeVBvbGxhYmxlKHJlZ2lzdHJ5KVxuICAgIH1cbiAgICBjb25zdCBwcm9taXNlID0gbmV3IFByb21pc2U8dm9pZD4oKHJlc29sdmUpID0+IHRoaXMud2FpdGVycy5wdXNoKHJlc29sdmUpKVxuICAgIHJldHVybiByZWdpc3RyeS5jcmVhdGUocHJvbWlzZSlcbiAgfVxufVxuXG4vKipcbiAqIE1lbW9yeS1iYWNrZWQgb3V0cHV0IHN0cmVhbSAoZ3Jvd2FibGUgYnVmZmVyKVxuICovXG5leHBvcnQgY2xhc3MgTWVtb3J5T3V0cHV0U3RyZWFtIGltcGxlbWVudHMgT3V0cHV0U3RyZWFtIHtcbiAgaGFuZGxlID0gMFxuICBwcml2YXRlIGNodW5rczogVWludDhBcnJheVtdID0gW11cbiAgcHJpdmF0ZSB0b3RhbFNpemUgPSAwXG4gIHByaXZhdGUgY2xvc2VkID0gZmFsc2VcbiAgcHJpdmF0ZSByZWFkb25seSBtYXhTaXplOiBudW1iZXJcblxuICBjb25zdHJ1Y3RvcihtYXhTaXplID0gMTAyNCAqIDEwMjQgKiAxMCkge1xuICAgIC8vIERlZmF1bHQgMTBNQiBtYXhcbiAgICB0aGlzLm1heFNpemUgPSBtYXhTaXplXG4gIH1cblxuICBpc0Nsb3NlZCgpOiBib29sZWFuIHtcbiAgICByZXR1cm4gdGhpcy5jbG9zZWRcbiAgfVxuXG4gIGNsb3NlKCk6IHZvaWQge1xuICAgIHRoaXMuY2xvc2VkID0gdHJ1ZVxuICB9XG5cbiAgY2hlY2tXcml0ZSgpOiBiaWdpbnQgfCBTdHJlYW1FcnJvciB7XG4gICAgaWYgKHRoaXMuY2xvc2VkKSB7XG4gICAgICByZXR1cm4geyB0YWc6ICdjbG9zZWQnIH1cbiAgICB9XG4gICAgLy8gQWxsb3cgdXAgdG8gNjRLQiBhdCBhIHRpbWVcbiAgICByZXR1cm4gNjU1MzZuXG4gIH1cblxuICB3cml0ZShjb250ZW50czogVWludDhBcnJheSk6IFN0cmVhbUVycm9yIHwgdW5kZWZpbmVkIHtcbiAgICBpZiAodGhpcy5jbG9zZWQpIHtcbiAgICAgIHJldHVybiB7IHRhZzogJ2Nsb3NlZCcgfVxuICAgIH1cblxuICAgIGlmICh0aGlzLnRvdGFsU2l6ZSArIGNvbnRlbnRzLmxlbmd0aCA+IHRoaXMubWF4U2l6ZSkge1xuICAgICAgcmV0dXJuIHtcbiAgICAgICAgdGFnOiAnbGFzdC1vcGVyYXRpb24tZmFpbGVkJyxcbiAgICAgICAgdmFsOiBuZXcgV2FzaUVycm9yKFdhc2lFcnJvckNvZGUuT3V0T2ZNZW1vcnksICdTdHJlYW0gYnVmZmVyIGZ1bGwnKSxcbiAgICAgIH1cbiAgICB9XG5cbiAgICAvLyBDb3B5OiB0aGUgY2FsbGVyIG1heSByZXVzZSBpdHMgYnVmZmVyIGFmdGVyIHdyaXRlIHJldHVybnMuXG4gICAgdGhpcy5jaHVua3MucHVzaChjb250ZW50cy5zbGljZSgpKVxuICAgIHRoaXMudG90YWxTaXplICs9IGNvbnRlbnRzLmxlbmd0aFxuICAgIHJldHVybiB1bmRlZmluZWRcbiAgfVxuXG4gIGJsb2NraW5nV3JpdGVBbmRGbHVzaChcbiAgICBjb250ZW50czogVWludDhBcnJheVxuICApOiBTdHJlYW1FcnJvciB8IHVuZGVmaW5lZCB7XG4gICAgY29uc3QgZXJyb3IgPSB0aGlzLndyaXRlKGNvbnRlbnRzKVxuICAgIGlmIChlcnJvcikgcmV0dXJuIGVycm9yXG4gICAgcmV0dXJuIHRoaXMuZmx1c2goKVxuICB9XG5cbiAgZmx1c2goKTogU3RyZWFtRXJyb3IgfCB1bmRlZmluZWQge1xuICAgIGlmICh0aGlzLmNsb3NlZCkge1xuICAgICAgcmV0dXJuIHsgdGFnOiAnY2xvc2VkJyB9XG4gICAgfVxuICAgIC8vIE1lbW9yeSBzdHJlYW1zIGRvbid0IG5lZWQgZmx1c2hpbmdcbiAgICByZXR1cm4gdW5kZWZpbmVkXG4gIH1cblxuICBibG9ja2luZ0ZsdXNoKCk6IFN0cmVhbUVycm9yIHwgdW5kZWZpbmVkIHtcbiAgICByZXR1cm4gdGhpcy5mbHVzaCgpXG4gIH1cblxuICBzdWJzY3JpYmUocmVnaXN0cnk6IFBvbGxhYmxlUmVnaXN0cnkpOiBudW1iZXIge1xuICAgIC8vIE1lbW9yeSBzdHJlYW1zIGFyZSBhbHdheXMgcmVhZHkgZm9yIHdyaXRpbmdcbiAgICByZXR1cm4gY3JlYXRlUmVhZHlQb2xsYWJsZShyZWdpc3RyeSlcbiAgfVxuXG4gIHdyaXRlWmVyb2VzKGxlbjogYmlnaW50KTogU3RyZWFtRXJyb3IgfCB1bmRlZmluZWQge1xuICAgIGNvbnN0IHplcm9lcyA9IG5ldyBVaW50OEFycmF5KE51bWJlcihsZW4pKVxuICAgIHJldHVybiB0aGlzLndyaXRlKHplcm9lcylcbiAgfVxuXG4gIHNwbGljZShzcmM6IElucHV0U3RyZWFtLCBsZW46IGJpZ2ludCk6IGJpZ2ludCB8IFN0cmVhbUVycm9yIHtcbiAgICBjb25zdCBkYXRhID0gc3JjLnJlYWQobGVuKVxuICAgIGlmICghKGRhdGEgaW5zdGFuY2VvZiBVaW50OEFycmF5KSkge1xuICAgICAgcmV0dXJuIGRhdGFcbiAgICB9XG4gICAgY29uc3QgZXJyb3IgPSB0aGlzLndyaXRlKGRhdGEpXG4gICAgaWYgKGVycm9yKSByZXR1cm4gZXJyb3JcbiAgICByZXR1cm4gQmlnSW50KGRhdGEubGVuZ3RoKVxuICB9XG5cbiAgLyoqXG4gICAqIEdldCBhbGwgd3JpdHRlbiBkYXRhIGFzIGEgc2luZ2xlIGJ1ZmZlclxuICAgKi9cbiAgZ2V0QnVmZmVyKCk6IFVpbnQ4QXJyYXkge1xuICAgIGNvbnN0IHJlc3VsdCA9IG5ldyBVaW50OEFycmF5KHRoaXMudG90YWxTaXplKVxuICAgIGxldCBvZmZzZXQgPSAwXG4gICAgZm9yIChjb25zdCBjaHVuayBvZiB0aGlzLmNodW5rcykge1xuICAgICAgcmVzdWx0LnNldChjaHVuaywgb2Zmc2V0KVxuICAgICAgb2Zmc2V0ICs9IGNodW5rLmxlbmd0aFxuICAgIH1cbiAgICByZXR1cm4gcmVzdWx0XG4gIH1cblxuICAvKipcbiAgICogR2V0IGFsbCB3cml0dGVuIGRhdGEgYXMgYSBzdHJpbmcgKFVURi04KVxuICAgKi9cbiAgZ2V0U3RyaW5nKCk6IHN0cmluZyB7XG4gICAgcmV0dXJuIG5ldyBUZXh0RGVjb2RlcigpLmRlY29kZSh0aGlzLmdldEJ1ZmZlcigpKVxuICB9XG5cbiAgLyoqXG4gICAqIENsZWFyIHRoZSBidWZmZXJcbiAgICovXG4gIGNsZWFyKCk6IHZvaWQge1xuICAgIHRoaXMuY2h1bmtzID0gW11cbiAgICB0aGlzLnRvdGFsU2l6ZSA9IDBcbiAgfVxufVxuXG4vKipcbiAqIEdsb2JhbCBzdHJlYW0gcmVnaXN0cnkgKHVzZWQgZm9yIHN0YW5kYWxvbmUgcGx1Z2luIGluc3RhbnRpYXRpb24pLlxuICovXG5leHBvcnQgY29uc3QgZ2xvYmFsU3RyZWFtUmVnaXN0cnkgPSBuZXcgU3RyZWFtUmVnaXN0cnkoKVxuXG4vKiogUmVzb3VyY2VDb250ZXh0IGtleSBmb3IgdGhlIHBlci1wb2x5ZmlsbCBzdHJlYW0gcmVnaXN0cnkuICovXG5leHBvcnQgY29uc3QgU1RSRUFNX1JFR0lTVFJZX0tFWSA9IFN5bWJvbCgnd2FzaTppby9zdHJlYW0tcmVnaXN0cnknKVxuXG4vLyBTZWVkIHRoZSBnbG9iYWwgY29udGV4dCBzbyBzdGFuZGFsb25lL2dsb2JhbCB1c2Uga2VlcHMgdGhlIGdsb2JhbCByZWdpc3RyeSxcbi8vIHdoaWxlIGZyZXNoIHBlci1wb2x5ZmlsbCBjb250ZXh0cyBnZXQgaXNvbGF0ZWQgcmVnaXN0cmllcy5cbmdsb2JhbFJlc291cmNlQ29udGV4dC5nZXQoU1RSRUFNX1JFR0lTVFJZX0tFWSwgKCkgPT4gZ2xvYmFsU3RyZWFtUmVnaXN0cnkpXG5cbi8qKiBSZXNvbHZlIHRoZSBzdHJlYW0gcmVnaXN0cnkgZm9yIGEgcGx1Z2luIGNvbmZpZyAocGVyLXBvbHlmaWxsLCBlbHNlIGdsb2JhbCkuICovXG5leHBvcnQgZnVuY3Rpb24gcmVzb2x2ZVN0cmVhbVJlZ2lzdHJ5KGNvbmZpZzogUGx1Z2luQ29uZmlnKTogU3RyZWFtUmVnaXN0cnkge1xuICByZXR1cm4gY29udGV4dEZyb21Db25maWcoY29uZmlnKS5nZXQoXG4gICAgU1RSRUFNX1JFR0lTVFJZX0tFWSxcbiAgICAoKSA9PiBuZXcgU3RyZWFtUmVnaXN0cnkoKVxuICApXG59XG4iLCAiLyoqXG4gKiBFcnJvciBoYW5kbGluZyBmb3Igd2FzaTppby9lcnJvclxuICpcbiAqIFByb3ZpZGVzIHRoZSBlcnJvciByZXNvdXJjZSB0eXBlIHVzZWQgYnkgV0FTSSBJL08gb3BlcmF0aW9ucy5cbiAqL1xuXG5pbXBvcnQgdHlwZSB7IFBsdWdpbkNvbmZpZyB9IGZyb20gJy4uLy4uL2NvcmUvdHlwZXMuanMnXG5pbXBvcnQge1xuICBjb250ZXh0RnJvbUNvbmZpZyxcbiAgZ2xvYmFsUmVzb3VyY2VDb250ZXh0LFxufSBmcm9tICcuLi8uLi9jb3JlL3Jlc291cmNlLWNvbnRleHQuanMnXG5cbi8qKlxuICogRXJyb3IgcmVzb3VyY2UgZm9yIHdhc2k6aW8vZXJyb3JcbiAqXG4gKiBXcmFwcyBhbiBlcnJvciB3aXRoIGEgZGVidWcgbWVzc2FnZSBmb3IgV0FTSSBjb21wb25lbnRzLlxuICovXG5leHBvcnQgY2xhc3MgSW9FcnJvciB7XG4gIHJlYWRvbmx5IGhhbmRsZTogbnVtYmVyXG4gIHByaXZhdGUgcmVhZG9ubHkgZXJyb3I6IEVycm9yXG4gIHByaXZhdGUgcmVhZG9ubHkgZGVidWdNZXNzYWdlOiBzdHJpbmdcblxuICBjb25zdHJ1Y3RvcihoYW5kbGU6IG51bWJlciwgZXJyb3I6IEVycm9yLCBkZWJ1Z01lc3NhZ2U/OiBzdHJpbmcpIHtcbiAgICB0aGlzLmhhbmRsZSA9IGhhbmRsZVxuICAgIHRoaXMuZXJyb3IgPSBlcnJvclxuICAgIHRoaXMuZGVidWdNZXNzYWdlID0gZGVidWdNZXNzYWdlID8/IGVycm9yLm1lc3NhZ2VcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgYSBodW1hbi1yZWFkYWJsZSBkZWJ1ZyBtZXNzYWdlXG4gICAqL1xuICB0b0RlYnVnU3RyaW5nKCk6IHN0cmluZyB7XG4gICAgcmV0dXJuIHRoaXMuZGVidWdNZXNzYWdlXG4gIH1cblxuICAvKipcbiAgICogR2V0IHRoZSB1bmRlcmx5aW5nIGVycm9yXG4gICAqL1xuICBnZXRFcnJvcigpOiBFcnJvciB7XG4gICAgcmV0dXJuIHRoaXMuZXJyb3JcbiAgfVxufVxuXG4vKipcbiAqIEVycm9yIHJlZ2lzdHJ5IGZvciBtYW5hZ2luZyBlcnJvciByZXNvdXJjZXNcbiAqL1xuZXhwb3J0IGNsYXNzIEVycm9yUmVnaXN0cnkge1xuICBwcml2YXRlIG5leHRIYW5kbGUgPSAxXG4gIHByaXZhdGUgcmVhZG9ubHkgZXJyb3JzOiBNYXA8bnVtYmVyLCBJb0Vycm9yPiA9IG5ldyBNYXAoKVxuXG4gIC8qKlxuICAgKiBDcmVhdGUgYSBuZXcgZXJyb3IgYW5kIHJldHVybiBpdHMgaGFuZGxlXG4gICAqL1xuICBjcmVhdGUoZXJyb3I6IEVycm9yLCBkZWJ1Z01lc3NhZ2U/OiBzdHJpbmcpOiBudW1iZXIge1xuICAgIGNvbnN0IGhhbmRsZSA9IHRoaXMubmV4dEhhbmRsZSsrXG4gICAgY29uc3QgaW9FcnJvciA9IG5ldyBJb0Vycm9yKGhhbmRsZSwgZXJyb3IsIGRlYnVnTWVzc2FnZSlcbiAgICB0aGlzLmVycm9ycy5zZXQoaGFuZGxlLCBpb0Vycm9yKVxuICAgIHJldHVybiBoYW5kbGVcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgYW4gZXJyb3IgYnkgaGFuZGxlXG4gICAqL1xuICBnZXQoaGFuZGxlOiBudW1iZXIpOiBJb0Vycm9yIHwgdW5kZWZpbmVkIHtcbiAgICByZXR1cm4gdGhpcy5lcnJvcnMuZ2V0KGhhbmRsZSlcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgdGhlIGRlYnVnIHN0cmluZyBmb3IgYW4gZXJyb3JcbiAgICovXG4gIHRvRGVidWdTdHJpbmcoaGFuZGxlOiBudW1iZXIpOiBzdHJpbmcge1xuICAgIGNvbnN0IGVycm9yID0gdGhpcy5lcnJvcnMuZ2V0KGhhbmRsZSlcbiAgICByZXR1cm4gZXJyb3I/LnRvRGVidWdTdHJpbmcoKSA/PyAnVW5rbm93biBlcnJvcidcbiAgfVxuXG4gIC8qKlxuICAgKiBEcm9wIGFuIGVycm9yXG4gICAqL1xuICBkcm9wKGhhbmRsZTogbnVtYmVyKTogYm9vbGVhbiB7XG4gICAgcmV0dXJuIHRoaXMuZXJyb3JzLmRlbGV0ZShoYW5kbGUpXG4gIH1cblxuICAvKipcbiAgICogQ2xlYXIgYWxsIGVycm9yc1xuICAgKi9cbiAgY2xlYXIoKTogdm9pZCB7XG4gICAgdGhpcy5lcnJvcnMuY2xlYXIoKVxuICB9XG59XG5cbi8qKlxuICogR2xvYmFsIGVycm9yIHJlZ2lzdHJ5ICh1c2VkIGZvciBzdGFuZGFsb25lIHBsdWdpbiBpbnN0YW50aWF0aW9uKS5cbiAqL1xuZXhwb3J0IGNvbnN0IGdsb2JhbEVycm9yUmVnaXN0cnkgPSBuZXcgRXJyb3JSZWdpc3RyeSgpXG5cbi8qKiBSZXNvdXJjZUNvbnRleHQga2V5IGZvciB0aGUgcGVyLXBvbHlmaWxsIGVycm9yIHJlZ2lzdHJ5LiAqL1xuZXhwb3J0IGNvbnN0IEVSUk9SX1JFR0lTVFJZX0tFWSA9IFN5bWJvbCgnd2FzaTppby9lcnJvci1yZWdpc3RyeScpXG5cbi8vIFNlZWQgdGhlIGdsb2JhbCBjb250ZXh0IHdpdGggdGhlIGdsb2JhbCByZWdpc3RyeSwgc28gc3RhbmRhbG9uZS9nbG9iYWwgdXNlXG4vLyBrZWVwcyByZXR1cm5pbmcgaXQgd2hpbGUgZnJlc2ggcGVyLXBvbHlmaWxsIGNvbnRleHRzIGdldCBpc29sYXRlZCByZWdpc3RyaWVzLlxuZ2xvYmFsUmVzb3VyY2VDb250ZXh0LmdldChFUlJPUl9SRUdJU1RSWV9LRVksICgpID0+IGdsb2JhbEVycm9yUmVnaXN0cnkpXG5cbi8qKiBSZXNvbHZlIHRoZSBlcnJvciByZWdpc3RyeSBmb3IgYSBwbHVnaW4gY29uZmlnIChwZXItcG9seWZpbGwsIGVsc2UgZ2xvYmFsKS4gKi9cbmV4cG9ydCBmdW5jdGlvbiByZXNvbHZlRXJyb3JSZWdpc3RyeShjb25maWc6IFBsdWdpbkNvbmZpZyk6IEVycm9yUmVnaXN0cnkge1xuICByZXR1cm4gY29udGV4dEZyb21Db25maWcoY29uZmlnKS5nZXQoRVJST1JfUkVHSVNUUllfS0VZLCAoKSA9PiBuZXcgRXJyb3JSZWdpc3RyeSgpKVxufVxuIiwgIi8qKlxuICogd2FzaTppbyBwbHVnaW4gZGVmaW5pdGlvbnNcbiAqXG4gKiBJbmNsdWRlczpcbiAqIC0gd2FzaTppby9wb2xsIC0gUG9sbGluZyBmb3IgcmVhZGluZXNzXG4gKiAtIHdhc2k6aW8vc3RyZWFtcyAtIElucHV0L291dHB1dCBzdHJlYW1zXG4gKiAtIHdhc2k6aW8vZXJyb3IgLSBFcnJvciBoYW5kbGluZ1xuICovXG5cbmltcG9ydCB0eXBlIHtcbiAgV2FzaVBsdWdpbixcbiAgV2FzaUludGVyZmFjZSxcbiAgUGx1Z2luQ29uZmlnLFxuICBQbHVnaW5JbnN0YW5jZSxcbn0gZnJvbSAnLi4vLi4vY29yZS90eXBlcy5qcydcbmltcG9ydCB7IGNyZWF0ZVBsdWdpbiB9IGZyb20gJy4uL3BsdWdpbi1iYXNlLmpzJ1xuLy8gR2F0ZSB0aGUgZW1wdHktcmVhZCBtYWNyb3Rhc2sgeWllbGQgYmVoaW5kIGFuIG9wdC1pbiBmbGFnLiBPZmYgYnlcbi8vIGRlZmF1bHQgc28gc3luYy1tb2RlIHRyYW1wb2xpbmVzICh3aGljaCByZWplY3QgUHJvbWlzZSByZXR1cm5zKSBrZWVwXG4vLyB3b3JraW5nLiBDYWxsZXJzIHRoYXQgdHJhbnNwaWxlZCB3aXRoIEpTUEkgKyAtLWFzeW5jLWltcG9ydHMgZm9yXG4vLyBpbnB1dC1zdHJlYW0ucmVhZCBlbmFibGUgaXQgb25lIG9mIHR3byB3YXlzOlxuLy8gICAqIE5vZGU6ICAgIFdBU0lfUE9MWUZJTExfQVNZTkNfUkVBRF9ZSUVMRD0xIGluIHRoZSBlbnZpcm9ubWVudFxuLy8gICAqIEJyb3dzZXI6IHNldEFzeW5jUmVhZFlpZWxkKHRydWUpIGJlZm9yZSBpbml0aWFsaXppbmcgdGhlIHBvbHlmaWxsXG4vLyBCb3RoIGdhdGUgdGhlIHNhbWUgY29kZSBwYXRoLlxubGV0IF9hc3luY1JlYWRZaWVsZE92ZXJyaWRlOiBib29sZWFuIHwgdW5kZWZpbmVkXG5leHBvcnQgZnVuY3Rpb24gc2V0QXN5bmNSZWFkWWllbGQoZW5hYmxlZDogYm9vbGVhbik6IHZvaWQge1xuICBfYXN5bmNSZWFkWWllbGRPdmVycmlkZSA9IGVuYWJsZWRcbn1cbmZ1bmN0aW9uIHNob3VsZFlpZWxkT25FbXB0eVJlYWQoKTogYm9vbGVhbiB7XG4gIGlmIChfYXN5bmNSZWFkWWllbGRPdmVycmlkZSAhPT0gdW5kZWZpbmVkKSByZXR1cm4gX2FzeW5jUmVhZFlpZWxkT3ZlcnJpZGVcbiAgaWYgKHR5cGVvZiBwcm9jZXNzID09PSAndW5kZWZpbmVkJykgcmV0dXJuIGZhbHNlXG4gIHJldHVybiBwcm9jZXNzLmVudj8uWydXQVNJX1BPTFlGSUxMX0FTWU5DX1JFQURfWUlFTEQnXSA9PT0gJzEnXG59XG5cbi8vIHNldEltbWVkaWF0ZSBpcyBub2RlLW9ubHkuIEluIHRoZSBicm93c2VyLCBxdWV1ZU1pY3JvdGFzayBydW5zIGJlZm9yZVxuLy8gYW55IEkvTyAod29uJ3QgbGV0IGEgV2ViU29ja2V0IG9ubWVzc2FnZSBmaXJlKSwgc28gd2UgbmVlZCBhIHJlYWxcbi8vIG1hY3JvdGFzazogc2V0VGltZW91dCgwKS4gVXNlIHdoaWNoZXZlcidzIGF2YWlsYWJsZTsgYm90aCB5aWVsZCB0byB0aGVcbi8vIGhvc3QgZXZlbnQgbG9vcCBsb25nIGVub3VnaCBmb3IgcGVuZGluZyBXUyBmcmFtZXMgdG8gYmUgZGVsaXZlcmVkLlxuY29uc3QgeWllbGRUb0V2ZW50TG9vcDogKGNiOiAoKSA9PiB2b2lkKSA9PiB2b2lkID1cbiAgdHlwZW9mIHNldEltbWVkaWF0ZSA9PT0gJ2Z1bmN0aW9uJ1xuICAgID8gKGNiKSA9PiB7IHNldEltbWVkaWF0ZShjYikgfVxuICAgIDogKGNiKSA9PiB7IHNldFRpbWVvdXQoY2IsIDApIH1cblxuaW1wb3J0IHtcbiAgUG9sbGFibGVSZWdpc3RyeSxcbiAgZ2xvYmFsUG9sbGFibGVSZWdpc3RyeSxcbn0gZnJvbSAnLi9wb2xsYWJsZS5qcydcbmltcG9ydCB7XG4gIFN0cmVhbVJlZ2lzdHJ5LFxuICBnbG9iYWxTdHJlYW1SZWdpc3RyeSxcbn0gZnJvbSAnLi9zdHJlYW1zLmpzJ1xuaW1wb3J0IHsgRXJyb3JSZWdpc3RyeSwgcmVzb2x2ZUVycm9yUmVnaXN0cnkgfSBmcm9tICcuL2Vycm9yLmpzJ1xuXG4vKipcbiAqIFdBU0kgcG9sbCBpbnRlcmZhY2UgZGVmaW5pdGlvblxuICovXG5leHBvcnQgY29uc3QgUE9MTF9JTlRFUkZBQ0U6IFdhc2lJbnRlcmZhY2UgPSB7XG4gIHBhY2thZ2U6ICd3YXNpOmlvJyxcbiAgbmFtZTogJ3BvbGwnLFxuICB2ZXJzaW9uOiAnMC4yLjAnLFxufVxuXG4vKipcbiAqIFdBU0kgc3RyZWFtcyBpbnRlcmZhY2UgZGVmaW5pdGlvblxuICovXG5leHBvcnQgY29uc3QgU1RSRUFNU19JTlRFUkZBQ0U6IFdhc2lJbnRlcmZhY2UgPSB7XG4gIHBhY2thZ2U6ICd3YXNpOmlvJyxcbiAgbmFtZTogJ3N0cmVhbXMnLFxuICB2ZXJzaW9uOiAnMC4yLjAnLFxufVxuXG4vKipcbiAqIFdBU0kgZXJyb3IgaW50ZXJmYWNlIGRlZmluaXRpb25cbiAqL1xuZXhwb3J0IGNvbnN0IEVSUk9SX0lOVEVSRkFDRTogV2FzaUludGVyZmFjZSA9IHtcbiAgcGFja2FnZTogJ3dhc2k6aW8nLFxuICBuYW1lOiAnZXJyb3InLFxuICB2ZXJzaW9uOiAnMC4yLjAnLFxufVxuXG4vKipcbiAqIFBvbGwgcGx1Z2luIGluc3RhbmNlXG4gKi9cbmNsYXNzIFBvbGxJbnN0YW5jZSBpbXBsZW1lbnRzIFBsdWdpbkluc3RhbmNlIHtcbiAgcHJpdmF0ZSByZWFkb25seSByZWdpc3RyeTogUG9sbGFibGVSZWdpc3RyeVxuXG4gIGNvbnN0cnVjdG9yKHJlZ2lzdHJ5OiBQb2xsYWJsZVJlZ2lzdHJ5KSB7XG4gICAgdGhpcy5yZWdpc3RyeSA9IHJlZ2lzdHJ5XG4gIH1cblxuICBnZXRJbXBvcnRzKCk6IFJlY29yZDxzdHJpbmcsIHVua25vd24+IHtcbiAgICByZXR1cm4ge1xuICAgICAgcG9sbDogdGhpcy5wb2xsLmJpbmQodGhpcyksXG4gICAgICAnW21ldGhvZF1wb2xsYWJsZS5yZWFkeSc6IHRoaXMucG9sbGFibGVSZWFkeS5iaW5kKHRoaXMpLFxuICAgICAgJ1ttZXRob2RdcG9sbGFibGUuYmxvY2snOiB0aGlzLnBvbGxhYmxlQmxvY2suYmluZCh0aGlzKSxcbiAgICAgICdbcmVzb3VyY2UtZHJvcF1wb2xsYWJsZSc6IHRoaXMuZHJvcFBvbGxhYmxlLmJpbmQodGhpcyksXG4gICAgfVxuICB9XG5cbiAgZGVzdHJveSgpOiB2b2lkIHtcbiAgICAvLyBEb24ndCBjbGVhciB0aGUgZ2xvYmFsIHJlZ2lzdHJ5XG4gIH1cblxuICAvKipcbiAgICogUG9sbCBtdWx0aXBsZSBwb2xsYWJsZXMgZm9yIHJlYWRpbmVzc1xuICAgKlxuICAgKiBAcGFyYW0gaGFuZGxlcyAtIEFycmF5IG9mIHBvbGxhYmxlIGhhbmRsZXNcbiAgICogQHJldHVybnMgQXJyYXkgb2YgaW5kaWNlcyB0aGF0IGFyZSByZWFkeVxuICAgKi9cbiAgcHJpdmF0ZSBhc3luYyBwb2xsKGhhbmRsZXM6IG51bWJlcltdKTogUHJvbWlzZTxudW1iZXJbXT4ge1xuICAgIHJldHVybiB0aGlzLnJlZ2lzdHJ5LnBvbGwoaGFuZGxlcywgdHJ1ZSlcbiAgfVxuXG4gIC8qKlxuICAgKiBDaGVjayB3aGV0aGVyIGEgcG9sbGFibGUgaXMgcmVhZHkgKG5vbi1ibG9ja2luZykuXG4gICAqL1xuICBwcml2YXRlIHBvbGxhYmxlUmVhZHkoaGFuZGxlOiBudW1iZXIpOiBib29sZWFuIHtcbiAgICByZXR1cm4gdGhpcy5yZWdpc3RyeS5yZWFkeShoYW5kbGUpXG4gIH1cblxuICAvKipcbiAgICogQmxvY2sgdW50aWwgYSBwb2xsYWJsZSBpcyByZWFkeS5cbiAgICovXG4gIHByaXZhdGUgcG9sbGFibGVCbG9jayhoYW5kbGU6IG51bWJlcik6IFByb21pc2U8dm9pZD4ge1xuICAgIHJldHVybiB0aGlzLnJlZ2lzdHJ5LmJsb2NrKGhhbmRsZSlcbiAgfVxuXG4gIC8qKlxuICAgKiBEcm9wIGEgcG9sbGFibGUgcmVzb3VyY2VcbiAgICovXG4gIHByaXZhdGUgZHJvcFBvbGxhYmxlKGhhbmRsZTogbnVtYmVyKTogdm9pZCB7XG4gICAgdGhpcy5yZWdpc3RyeS5kcm9wKGhhbmRsZSlcbiAgfVxufVxuXG4vKipcbiAqIFN0cmVhbXMgcGx1Z2luIGluc3RhbmNlXG4gKi9cbmNsYXNzIFN0cmVhbXNJbnN0YW5jZSBpbXBsZW1lbnRzIFBsdWdpbkluc3RhbmNlIHtcbiAgcHJpdmF0ZSByZWFkb25seSBzdHJlYW1SZWdpc3RyeTogU3RyZWFtUmVnaXN0cnlcbiAgcHJpdmF0ZSByZWFkb25seSBwb2xsYWJsZVJlZ2lzdHJ5OiBQb2xsYWJsZVJlZ2lzdHJ5XG5cbiAgY29uc3RydWN0b3IoXG4gICAgc3RyZWFtUmVnaXN0cnk6IFN0cmVhbVJlZ2lzdHJ5LFxuICAgIHBvbGxhYmxlUmVnaXN0cnk6IFBvbGxhYmxlUmVnaXN0cnlcbiAgKSB7XG4gICAgdGhpcy5zdHJlYW1SZWdpc3RyeSA9IHN0cmVhbVJlZ2lzdHJ5XG4gICAgdGhpcy5wb2xsYWJsZVJlZ2lzdHJ5ID0gcG9sbGFibGVSZWdpc3RyeVxuICB9XG5cbiAgZ2V0SW1wb3J0cygpOiBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPiB7XG4gICAgcmV0dXJuIHtcbiAgICAgIC8vIElucHV0IHN0cmVhbSBtZXRob2RzXG4gICAgICAnW21ldGhvZF1pbnB1dC1zdHJlYW0ucmVhZCc6IHRoaXMuaW5wdXRTdHJlYW1SZWFkLmJpbmQodGhpcyksXG4gICAgICAnW21ldGhvZF1pbnB1dC1zdHJlYW0uYmxvY2tpbmctcmVhZCc6IHRoaXMuaW5wdXRTdHJlYW1CbG9ja2luZ1JlYWQuYmluZCh0aGlzKSxcbiAgICAgICdbbWV0aG9kXWlucHV0LXN0cmVhbS5za2lwJzogdGhpcy5pbnB1dFN0cmVhbVNraXAuYmluZCh0aGlzKSxcbiAgICAgICdbbWV0aG9kXWlucHV0LXN0cmVhbS5ibG9ja2luZy1za2lwJzogdGhpcy5pbnB1dFN0cmVhbUJsb2NraW5nU2tpcC5iaW5kKHRoaXMpLFxuICAgICAgJ1ttZXRob2RdaW5wdXQtc3RyZWFtLnN1YnNjcmliZSc6IHRoaXMuaW5wdXRTdHJlYW1TdWJzY3JpYmUuYmluZCh0aGlzKSxcbiAgICAgICdbcmVzb3VyY2UtZHJvcF1pbnB1dC1zdHJlYW0nOiB0aGlzLmRyb3BJbnB1dFN0cmVhbS5iaW5kKHRoaXMpLFxuXG4gICAgICAvLyBPdXRwdXQgc3RyZWFtIG1ldGhvZHNcbiAgICAgICdbbWV0aG9kXW91dHB1dC1zdHJlYW0uY2hlY2std3JpdGUnOiB0aGlzLm91dHB1dFN0cmVhbUNoZWNrV3JpdGUuYmluZCh0aGlzKSxcbiAgICAgICdbbWV0aG9kXW91dHB1dC1zdHJlYW0ud3JpdGUnOiB0aGlzLm91dHB1dFN0cmVhbVdyaXRlLmJpbmQodGhpcyksXG4gICAgICAnW21ldGhvZF1vdXRwdXQtc3RyZWFtLmJsb2NraW5nLXdyaXRlLWFuZC1mbHVzaCc6IHRoaXMub3V0cHV0U3RyZWFtQmxvY2tpbmdXcml0ZUFuZEZsdXNoLmJpbmQodGhpcyksXG4gICAgICAnW21ldGhvZF1vdXRwdXQtc3RyZWFtLmZsdXNoJzogdGhpcy5vdXRwdXRTdHJlYW1GbHVzaC5iaW5kKHRoaXMpLFxuICAgICAgJ1ttZXRob2Rdb3V0cHV0LXN0cmVhbS5ibG9ja2luZy1mbHVzaCc6IHRoaXMub3V0cHV0U3RyZWFtQmxvY2tpbmdGbHVzaC5iaW5kKHRoaXMpLFxuICAgICAgJ1ttZXRob2Rdb3V0cHV0LXN0cmVhbS5zdWJzY3JpYmUnOiB0aGlzLm91dHB1dFN0cmVhbVN1YnNjcmliZS5iaW5kKHRoaXMpLFxuICAgICAgJ1ttZXRob2Rdb3V0cHV0LXN0cmVhbS53cml0ZS16ZXJvZXMnOiB0aGlzLm91dHB1dFN0cmVhbVdyaXRlWmVyb2VzLmJpbmQodGhpcyksXG4gICAgICAnW21ldGhvZF1vdXRwdXQtc3RyZWFtLmJsb2NraW5nLXdyaXRlLXplcm9lcy1hbmQtZmx1c2gnOiB0aGlzLm91dHB1dFN0cmVhbUJsb2NraW5nV3JpdGVaZXJvZXNBbmRGbHVzaC5iaW5kKHRoaXMpLFxuICAgICAgJ1ttZXRob2Rdb3V0cHV0LXN0cmVhbS5zcGxpY2UnOiB0aGlzLm91dHB1dFN0cmVhbVNwbGljZS5iaW5kKHRoaXMpLFxuICAgICAgJ1ttZXRob2Rdb3V0cHV0LXN0cmVhbS5ibG9ja2luZy1zcGxpY2UnOiB0aGlzLm91dHB1dFN0cmVhbUJsb2NraW5nU3BsaWNlLmJpbmQodGhpcyksXG4gICAgICAnW3Jlc291cmNlLWRyb3Bdb3V0cHV0LXN0cmVhbSc6IHRoaXMuZHJvcE91dHB1dFN0cmVhbS5iaW5kKHRoaXMpLFxuICAgIH1cbiAgfVxuXG4gIGRlc3Ryb3koKTogdm9pZCB7XG4gICAgLy8gRG9uJ3QgY2xlYXIgZ2xvYmFsIHJlZ2lzdHJpZXNcbiAgfVxuXG4gIC8vIElucHV0IHN0cmVhbSBtZXRob2RzXG4gIHByaXZhdGUgaW5wdXRTdHJlYW1SZWFkKGhhbmRsZTogbnVtYmVyLCBsZW46IGJpZ2ludCk6IFVpbnQ4QXJyYXkgfCBQcm9taXNlPFVpbnQ4QXJyYXk+IHtcbiAgICBjb25zdCBzdHJlYW0gPSB0aGlzLnN0cmVhbVJlZ2lzdHJ5LmdldElucHV0KGhhbmRsZSlcbiAgICBpZiAoIXN0cmVhbSkge1xuICAgICAgdGhyb3cgbmV3IEVycm9yKGBJbnZhbGlkIGlucHV0IHN0cmVhbSBoYW5kbGU6ICR7aGFuZGxlfWApXG4gICAgfVxuICAgIGNvbnN0IHJlc3VsdCA9IHN0cmVhbS5yZWFkKGxlbilcbiAgICBpZiAocmVzdWx0IGluc3RhbmNlb2YgVWludDhBcnJheSkge1xuICAgICAgLy8gRm9yIHR1bm5lbGVkIHN0cmVhbXMgdGhhdCByZXR1cm5lZCBlbXB0eSBBTkQgd2UncmUgaW4gSlNQSVxuICAgICAgLy8gbW9kZSAodGhlIHJlYWQgdHJhbXBvbGluZSBpcyBtYW51YWxseUFzeW5jKSwgeWllbGQgYSBtaWNyb3Rhc2tcbiAgICAgIC8vIHNvIHRoZSBob3N0IGV2ZW50IGxvb3AgY2FuIHByb2Nlc3MgcGVuZGluZyBJL08gKFdTIGZyYW1lcyxcbiAgICAgIC8vIGNsb3NlIG5vdGlmaWNhdGlvbnMpIC0tIFB5dGhvbidzIHJlY3YgdHJhbnNsYXRlcyB0byBhIHRpZ2h0XG4gICAgICAvLyBzeW5jIHJlYWQtcG9sbCBsb29wIHRoYXQgd291bGQgb3RoZXJ3aXNlIHN0YXJ2ZSB0aGUgbG9vcCBhbmRcbiAgICAgIC8vIE9PTS4gU3luYyB0cmFuc3BpbGUgYnVuZGxlcyBuZXZlciBlbnRlciB0aGlzIGJyYW5jaCB3aXRoIGFcbiAgICAgIC8vIFByb21pc2UgcmV0dXJuIGJlY2F1c2UgdGhlaXIgdHJhbXBvbGluZXMgcmVqZWN0IFByb21pc2VzO1xuICAgICAgLy8gd2UgZ2F0ZSB0aGUgeWllbGQgYmVoaW5kIHRoZSB0cmFtcG9saW5lIHN1cHBvcnQgZmxhZyB0aGVcbiAgICAgIC8vIHBvbHlmaWxsIHNlZXMgdmlhIGVudiAoV0FTSV9QT0xZRklMTF9BU1lOQ19SRUFEX1lJRUxEPTEpLlxuICAgICAgaWYgKHJlc3VsdC5sZW5ndGggPT09IDAgJiYgc2hvdWxkWWllbGRPbkVtcHR5UmVhZCgpKSB7XG4gICAgICAgIHJldHVybiBuZXcgUHJvbWlzZTxVaW50OEFycmF5PigocmVzb2x2ZSwgcmVqZWN0KSA9PlxuICAgICAgICAgIHlpZWxkVG9FdmVudExvb3AoKCkgPT4ge1xuICAgICAgICAgICAgY29uc3QgZnJlc2ggPSBzdHJlYW0ucmVhZChsZW4pXG4gICAgICAgICAgICBpZiAoZnJlc2ggaW5zdGFuY2VvZiBVaW50OEFycmF5KSByZXR1cm4gcmVzb2x2ZShmcmVzaClcbiAgICAgICAgICAgIC8vIFJlamVjdCAobm90IHRocm93KSBzbyBqY28ncyBhd2FpdCBjaGFpbiBjb252ZXJ0cyB0aGlzIHRvXG4gICAgICAgICAgICAvLyBhIHJlc3VsdDo6ZXJyIG9uIHRoZSB3YXNtIHNpZGUuIEEgdGhyb3cgaW5zaWRlIHRoZVxuICAgICAgICAgICAgLy8geWllbGRUb0V2ZW50TG9vcCBjYWxsYmFjayBpcyB1bmNhdWdodCBhbmQgY3Jhc2hlcyBub2RlLlxuICAgICAgICAgICAgaWYgKGZyZXNoLnRhZyA9PT0gJ2Nsb3NlZCcpIHJldHVybiByZWplY3QoeyB0YWc6ICdjbG9zZWQnIH0pXG4gICAgICAgICAgICByZXR1cm4gcmVqZWN0KGZyZXNoLnZhbClcbiAgICAgICAgICB9KVxuICAgICAgICApXG4gICAgICB9XG4gICAgICByZXR1cm4gcmVzdWx0XG4gICAgfVxuICAgIGlmIChyZXN1bHQudGFnID09PSAnY2xvc2VkJykge1xuICAgICAgdGhyb3cgeyB0YWc6ICdjbG9zZWQnIH1cbiAgICB9XG4gICAgdGhyb3cgcmVzdWx0LnZhbFxuICB9XG5cbiAgcHJpdmF0ZSBhc3luYyBpbnB1dFN0cmVhbUJsb2NraW5nUmVhZChcbiAgICBoYW5kbGU6IG51bWJlcixcbiAgICBsZW46IGJpZ2ludFxuICApOiBQcm9taXNlPFVpbnQ4QXJyYXk+IHtcbiAgICBjb25zdCBzdHJlYW0gPSB0aGlzLnN0cmVhbVJlZ2lzdHJ5LmdldElucHV0KGhhbmRsZSlcbiAgICBpZiAoIXN0cmVhbSkge1xuICAgICAgdGhyb3cgbmV3IEVycm9yKGBJbnZhbGlkIGlucHV0IHN0cmVhbSBoYW5kbGU6ICR7aGFuZGxlfWApXG4gICAgfVxuICAgIGNvbnN0IHJlc3VsdCA9IGF3YWl0IHN0cmVhbS5ibG9ja2luZ1JlYWQobGVuKVxuICAgIGlmIChyZXN1bHQgaW5zdGFuY2VvZiBVaW50OEFycmF5KSB7XG4gICAgICByZXR1cm4gcmVzdWx0XG4gICAgfVxuICAgIGlmIChyZXN1bHQudGFnID09PSAnY2xvc2VkJykge1xuICAgICAgdGhyb3cgeyB0YWc6ICdjbG9zZWQnIH1cbiAgICB9XG4gICAgdGhyb3cgcmVzdWx0LnZhbFxuICB9XG5cbiAgcHJpdmF0ZSBpbnB1dFN0cmVhbVNraXAoaGFuZGxlOiBudW1iZXIsIGxlbjogYmlnaW50KTogYmlnaW50IHtcbiAgICBjb25zdCBzdHJlYW0gPSB0aGlzLnN0cmVhbVJlZ2lzdHJ5LmdldElucHV0KGhhbmRsZSlcbiAgICBpZiAoIXN0cmVhbSkge1xuICAgICAgdGhyb3cgbmV3IEVycm9yKGBJbnZhbGlkIGlucHV0IHN0cmVhbSBoYW5kbGU6ICR7aGFuZGxlfWApXG4gICAgfVxuICAgIGNvbnN0IHJlc3VsdCA9IHN0cmVhbS5za2lwKGxlbilcbiAgICBpZiAodHlwZW9mIHJlc3VsdCA9PT0gJ2JpZ2ludCcpIHtcbiAgICAgIHJldHVybiByZXN1bHRcbiAgICB9XG4gICAgaWYgKHJlc3VsdC50YWcgPT09ICdjbG9zZWQnKSB7XG4gICAgICB0aHJvdyB7IHRhZzogJ2Nsb3NlZCcgfVxuICAgIH1cbiAgICB0aHJvdyByZXN1bHQudmFsXG4gIH1cblxuICBwcml2YXRlIGlucHV0U3RyZWFtQmxvY2tpbmdTa2lwKFxuICAgIGhhbmRsZTogbnVtYmVyLFxuICAgIGxlbjogYmlnaW50XG4gICk6IGJpZ2ludCB7XG4gICAgLy8gRm9yIG1lbW9yeSBzdHJlYW1zLCBza2lwIGlzIHRoZSBzYW1lIGJsb2NraW5nIG9yIG5vdFxuICAgIHJldHVybiB0aGlzLmlucHV0U3RyZWFtU2tpcChoYW5kbGUsIGxlbilcbiAgfVxuXG4gIHByaXZhdGUgaW5wdXRTdHJlYW1TdWJzY3JpYmUoaGFuZGxlOiBudW1iZXIpOiBudW1iZXIge1xuICAgIGNvbnN0IHN0cmVhbSA9IHRoaXMuc3RyZWFtUmVnaXN0cnkuZ2V0SW5wdXQoaGFuZGxlKVxuICAgIGlmICghc3RyZWFtKSB7XG4gICAgICB0aHJvdyBuZXcgRXJyb3IoYEludmFsaWQgaW5wdXQgc3RyZWFtIGhhbmRsZTogJHtoYW5kbGV9YClcbiAgICB9XG4gICAgcmV0dXJuIHN0cmVhbS5zdWJzY3JpYmUodGhpcy5wb2xsYWJsZVJlZ2lzdHJ5KVxuICB9XG5cbiAgcHJpdmF0ZSBkcm9wSW5wdXRTdHJlYW0oaGFuZGxlOiBudW1iZXIpOiB2b2lkIHtcbiAgICB0aGlzLnN0cmVhbVJlZ2lzdHJ5LmRyb3AoaGFuZGxlKVxuICB9XG5cbiAgLy8gT3V0cHV0IHN0cmVhbSBtZXRob2RzXG4gIHByaXZhdGUgb3V0cHV0U3RyZWFtQ2hlY2tXcml0ZShoYW5kbGU6IG51bWJlcik6IGJpZ2ludCB7XG4gICAgY29uc3Qgc3RyZWFtID0gdGhpcy5zdHJlYW1SZWdpc3RyeS5nZXRPdXRwdXQoaGFuZGxlKVxuICAgIGlmICghc3RyZWFtKSB7XG4gICAgICB0aHJvdyBuZXcgRXJyb3IoYEludmFsaWQgb3V0cHV0IHN0cmVhbSBoYW5kbGU6ICR7aGFuZGxlfWApXG4gICAgfVxuICAgIGNvbnN0IHJlc3VsdCA9IHN0cmVhbS5jaGVja1dyaXRlKClcbiAgICBpZiAodHlwZW9mIHJlc3VsdCA9PT0gJ2JpZ2ludCcpIHtcbiAgICAgIHJldHVybiByZXN1bHRcbiAgICB9XG4gICAgaWYgKHJlc3VsdC50YWcgPT09ICdjbG9zZWQnKSB7XG4gICAgICB0aHJvdyB7IHRhZzogJ2Nsb3NlZCcgfVxuICAgIH1cbiAgICB0aHJvdyByZXN1bHQudmFsXG4gIH1cblxuICBwcml2YXRlIG91dHB1dFN0cmVhbVdyaXRlKGhhbmRsZTogbnVtYmVyLCBjb250ZW50czogVWludDhBcnJheSk6IHZvaWQge1xuICAgIGNvbnN0IHN0cmVhbSA9IHRoaXMuc3RyZWFtUmVnaXN0cnkuZ2V0T3V0cHV0KGhhbmRsZSlcbiAgICBpZiAoIXN0cmVhbSkge1xuICAgICAgdGhyb3cgbmV3IEVycm9yKGBJbnZhbGlkIG91dHB1dCBzdHJlYW0gaGFuZGxlOiAke2hhbmRsZX1gKVxuICAgIH1cbiAgICBjb25zdCBlcnJvciA9IHN0cmVhbS53cml0ZShjb250ZW50cylcbiAgICBpZiAoZXJyb3IpIHtcbiAgICAgIGlmIChlcnJvci50YWcgPT09ICdjbG9zZWQnKSB7XG4gICAgICAgIHRocm93IHsgdGFnOiAnY2xvc2VkJyB9XG4gICAgICB9XG4gICAgICB0aHJvdyBlcnJvci52YWxcbiAgICB9XG4gIH1cblxuICBwcml2YXRlIGFzeW5jIG91dHB1dFN0cmVhbUJsb2NraW5nV3JpdGVBbmRGbHVzaChcbiAgICBoYW5kbGU6IG51bWJlcixcbiAgICBjb250ZW50czogVWludDhBcnJheVxuICApOiBQcm9taXNlPHZvaWQ+IHtcbiAgICBjb25zdCBzdHJlYW0gPSB0aGlzLnN0cmVhbVJlZ2lzdHJ5LmdldE91dHB1dChoYW5kbGUpXG4gICAgaWYgKCFzdHJlYW0pIHtcbiAgICAgIHRocm93IG5ldyBFcnJvcihgSW52YWxpZCBvdXRwdXQgc3RyZWFtIGhhbmRsZTogJHtoYW5kbGV9YClcbiAgICB9XG4gICAgY29uc3QgcmVzdWx0ID0gYXdhaXQgc3RyZWFtLmJsb2NraW5nV3JpdGVBbmRGbHVzaChjb250ZW50cylcbiAgICBpZiAocmVzdWx0KSB7XG4gICAgICBpZiAocmVzdWx0LnRhZyA9PT0gJ2Nsb3NlZCcpIHtcbiAgICAgICAgdGhyb3cgeyB0YWc6ICdjbG9zZWQnIH1cbiAgICAgIH1cbiAgICAgIHRocm93IHJlc3VsdC52YWxcbiAgICB9XG4gIH1cblxuICBwcml2YXRlIG91dHB1dFN0cmVhbUZsdXNoKGhhbmRsZTogbnVtYmVyKTogdm9pZCB7XG4gICAgY29uc3Qgc3RyZWFtID0gdGhpcy5zdHJlYW1SZWdpc3RyeS5nZXRPdXRwdXQoaGFuZGxlKVxuICAgIGlmICghc3RyZWFtKSB7XG4gICAgICB0aHJvdyBuZXcgRXJyb3IoYEludmFsaWQgb3V0cHV0IHN0cmVhbSBoYW5kbGU6ICR7aGFuZGxlfWApXG4gICAgfVxuICAgIGNvbnN0IGVycm9yID0gc3RyZWFtLmZsdXNoKClcbiAgICBpZiAoZXJyb3IpIHtcbiAgICAgIGlmIChlcnJvci50YWcgPT09ICdjbG9zZWQnKSB7XG4gICAgICAgIHRocm93IHsgdGFnOiAnY2xvc2VkJyB9XG4gICAgICB9XG4gICAgICB0aHJvdyBlcnJvci52YWxcbiAgICB9XG4gIH1cblxuICBwcml2YXRlIGFzeW5jIG91dHB1dFN0cmVhbUJsb2NraW5nRmx1c2goaGFuZGxlOiBudW1iZXIpOiBQcm9taXNlPHZvaWQ+IHtcbiAgICBjb25zdCBzdHJlYW0gPSB0aGlzLnN0cmVhbVJlZ2lzdHJ5LmdldE91dHB1dChoYW5kbGUpXG4gICAgaWYgKCFzdHJlYW0pIHtcbiAgICAgIHRocm93IG5ldyBFcnJvcihgSW52YWxpZCBvdXRwdXQgc3RyZWFtIGhhbmRsZTogJHtoYW5kbGV9YClcbiAgICB9XG4gICAgLy8gYmxvY2tpbmdGbHVzaCBtYXkgcmV0dXJuIFByb21pc2UgKHR1bm5lbGVkIHN0cmVhbXMpIG9yIHZhbHVlXG4gICAgLy8gKGluLXByb2Nlc3Mgc3RyZWFtcykuIEF3YWl0IGlzIHNhZmUgaW4gZWl0aGVyIGNhc2U7IHRoZSBwb2x5ZmlsbFxuICAgIC8vIHdyYXBzIHRoaXMgbWV0aG9kIHZpYSBKU1BJIHdoZW4gYXN5bmMtbW9kZSBpcyBlbmFibGVkLCBvdGhlcndpc2VcbiAgICAvLyBqY29Db21wYXQncyBndWFyZCBzdXJmYWNlcyB0aGUgUHJvbWlzZSBhcyBhbiBlcnJvciAoc3luYy1tb2RlXG4gICAgLy8gY2FuJ3QgbGVnYWxseSBzdXNwZW5kKS5cbiAgICBjb25zdCByZXN1bHQgPSBhd2FpdCBzdHJlYW0uYmxvY2tpbmdGbHVzaCgpXG4gICAgaWYgKHJlc3VsdCkge1xuICAgICAgaWYgKHJlc3VsdC50YWcgPT09ICdjbG9zZWQnKSB7XG4gICAgICAgIHRocm93IHsgdGFnOiAnY2xvc2VkJyB9XG4gICAgICB9XG4gICAgICB0aHJvdyByZXN1bHQudmFsXG4gICAgfVxuICB9XG5cbiAgcHJpdmF0ZSBvdXRwdXRTdHJlYW1TdWJzY3JpYmUoaGFuZGxlOiBudW1iZXIpOiBudW1iZXIge1xuICAgIGNvbnN0IHN0cmVhbSA9IHRoaXMuc3RyZWFtUmVnaXN0cnkuZ2V0T3V0cHV0KGhhbmRsZSlcbiAgICBpZiAoIXN0cmVhbSkge1xuICAgICAgdGhyb3cgbmV3IEVycm9yKGBJbnZhbGlkIG91dHB1dCBzdHJlYW0gaGFuZGxlOiAke2hhbmRsZX1gKVxuICAgIH1cbiAgICByZXR1cm4gc3RyZWFtLnN1YnNjcmliZSh0aGlzLnBvbGxhYmxlUmVnaXN0cnkpXG4gIH1cblxuICBwcml2YXRlIG91dHB1dFN0cmVhbVdyaXRlWmVyb2VzKGhhbmRsZTogbnVtYmVyLCBsZW46IGJpZ2ludCk6IHZvaWQge1xuICAgIGNvbnN0IHN0cmVhbSA9IHRoaXMuc3RyZWFtUmVnaXN0cnkuZ2V0T3V0cHV0KGhhbmRsZSlcbiAgICBpZiAoIXN0cmVhbSkge1xuICAgICAgdGhyb3cgbmV3IEVycm9yKGBJbnZhbGlkIG91dHB1dCBzdHJlYW0gaGFuZGxlOiAke2hhbmRsZX1gKVxuICAgIH1cbiAgICBjb25zdCBlcnJvciA9IHN0cmVhbS53cml0ZVplcm9lcyhsZW4pXG4gICAgaWYgKGVycm9yKSB7XG4gICAgICBpZiAoZXJyb3IudGFnID09PSAnY2xvc2VkJykge1xuICAgICAgICB0aHJvdyB7IHRhZzogJ2Nsb3NlZCcgfVxuICAgICAgfVxuICAgICAgdGhyb3cgZXJyb3IudmFsXG4gICAgfVxuICB9XG5cbiAgcHJpdmF0ZSBvdXRwdXRTdHJlYW1CbG9ja2luZ1dyaXRlWmVyb2VzQW5kRmx1c2goXG4gICAgaGFuZGxlOiBudW1iZXIsXG4gICAgbGVuOiBiaWdpbnRcbiAgKTogdm9pZCB7XG4gICAgdGhpcy5vdXRwdXRTdHJlYW1Xcml0ZVplcm9lcyhoYW5kbGUsIGxlbilcbiAgICB0aGlzLm91dHB1dFN0cmVhbUJsb2NraW5nRmx1c2goaGFuZGxlKVxuICB9XG5cbiAgcHJpdmF0ZSBvdXRwdXRTdHJlYW1TcGxpY2UoXG4gICAgaGFuZGxlOiBudW1iZXIsXG4gICAgc3JjSGFuZGxlOiBudW1iZXIsXG4gICAgbGVuOiBiaWdpbnRcbiAgKTogYmlnaW50IHtcbiAgICBjb25zdCBzdHJlYW0gPSB0aGlzLnN0cmVhbVJlZ2lzdHJ5LmdldE91dHB1dChoYW5kbGUpXG4gICAgY29uc3Qgc3JjID0gdGhpcy5zdHJlYW1SZWdpc3RyeS5nZXRJbnB1dChzcmNIYW5kbGUpXG4gICAgaWYgKCFzdHJlYW0pIHtcbiAgICAgIHRocm93IG5ldyBFcnJvcihgSW52YWxpZCBvdXRwdXQgc3RyZWFtIGhhbmRsZTogJHtoYW5kbGV9YClcbiAgICB9XG4gICAgaWYgKCFzcmMpIHtcbiAgICAgIHRocm93IG5ldyBFcnJvcihgSW52YWxpZCBpbnB1dCBzdHJlYW0gaGFuZGxlOiAke3NyY0hhbmRsZX1gKVxuICAgIH1cbiAgICBjb25zdCByZXN1bHQgPSBzdHJlYW0uc3BsaWNlKHNyYywgbGVuKVxuICAgIGlmICh0eXBlb2YgcmVzdWx0ID09PSAnYmlnaW50Jykge1xuICAgICAgcmV0dXJuIHJlc3VsdFxuICAgIH1cbiAgICBpZiAocmVzdWx0LnRhZyA9PT0gJ2Nsb3NlZCcpIHtcbiAgICAgIHRocm93IHsgdGFnOiAnY2xvc2VkJyB9XG4gICAgfVxuICAgIHRocm93IHJlc3VsdC52YWxcbiAgfVxuXG4gIHByaXZhdGUgb3V0cHV0U3RyZWFtQmxvY2tpbmdTcGxpY2UoXG4gICAgaGFuZGxlOiBudW1iZXIsXG4gICAgc3JjSGFuZGxlOiBudW1iZXIsXG4gICAgbGVuOiBiaWdpbnRcbiAgKTogYmlnaW50IHtcbiAgICByZXR1cm4gdGhpcy5vdXRwdXRTdHJlYW1TcGxpY2UoaGFuZGxlLCBzcmNIYW5kbGUsIGxlbilcbiAgfVxuXG4gIHByaXZhdGUgZHJvcE91dHB1dFN0cmVhbShoYW5kbGU6IG51bWJlcik6IHZvaWQge1xuICAgIHRoaXMuc3RyZWFtUmVnaXN0cnkuZHJvcChoYW5kbGUpXG4gIH1cbn1cblxuLyoqXG4gKiBFcnJvciBwbHVnaW4gaW5zdGFuY2VcbiAqL1xuY2xhc3MgRXJyb3JJbnN0YW5jZSBpbXBsZW1lbnRzIFBsdWdpbkluc3RhbmNlIHtcbiAgcHJpdmF0ZSByZWFkb25seSByZWdpc3RyeTogRXJyb3JSZWdpc3RyeVxuXG4gIGNvbnN0cnVjdG9yKHJlZ2lzdHJ5OiBFcnJvclJlZ2lzdHJ5KSB7XG4gICAgdGhpcy5yZWdpc3RyeSA9IHJlZ2lzdHJ5XG4gIH1cblxuICBnZXRJbXBvcnRzKCk6IFJlY29yZDxzdHJpbmcsIHVua25vd24+IHtcbiAgICByZXR1cm4ge1xuICAgICAgJ1ttZXRob2RdZXJyb3IudG8tZGVidWctc3RyaW5nJzogdGhpcy50b0RlYnVnU3RyaW5nLmJpbmQodGhpcyksXG4gICAgICAnW3Jlc291cmNlLWRyb3BdZXJyb3InOiB0aGlzLmRyb3BFcnJvci5iaW5kKHRoaXMpLFxuICAgIH1cbiAgfVxuXG4gIGRlc3Ryb3koKTogdm9pZCB7XG4gICAgLy8gRG9uJ3QgY2xlYXIgZ2xvYmFsIHJlZ2lzdHJ5XG4gIH1cblxuICBwcml2YXRlIHRvRGVidWdTdHJpbmcoaGFuZGxlOiBudW1iZXIpOiBzdHJpbmcge1xuICAgIHJldHVybiB0aGlzLnJlZ2lzdHJ5LnRvRGVidWdTdHJpbmcoaGFuZGxlKVxuICB9XG5cbiAgcHJpdmF0ZSBkcm9wRXJyb3IoaGFuZGxlOiBudW1iZXIpOiB2b2lkIHtcbiAgICB0aGlzLnJlZ2lzdHJ5LmRyb3AoaGFuZGxlKVxuICB9XG59XG5cbi8qKlxuICogd2FzaTppby9wb2xsIHBsdWdpblxuICovXG5leHBvcnQgY29uc3QgcG9sbFBsdWdpbjogV2FzaVBsdWdpbiA9IGNyZWF0ZVBsdWdpbihcbiAgUE9MTF9JTlRFUkZBQ0UsXG4gIHtcbiAgICBkZWZhdWx0OiB7XG4gICAgICBuYW1lOiAnZGVmYXVsdCcsXG4gICAgICBkZXNjcmlwdGlvbjogJ0RlZmF1bHQgcG9sbCBpbXBsZW1lbnRhdGlvbiB1c2luZyBQcm9taXNlcycsXG4gICAgICBjcmVhdGUoX2NvbmZpZzogUGx1Z2luQ29uZmlnKTogUGx1Z2luSW5zdGFuY2Uge1xuICAgICAgICAvLyBQb2xsYWJsZXMgc3RheSBvbiB0aGUgZ2xvYmFsIHJlZ2lzdHJ5IHVudGlsIHRoZSBmaWxlc3lzdGVtIHNpbmdsZXRvblxuICAgICAgICAvLyBhbmQgdGhlIGRlZXAgc3RyZWFtL3BvbGxhYmxlIHVzZXJzIGFyZSBjb252ZXJ0ZWQgdG9nZXRoZXIg4oCUIG90aGVyd2lzZVxuICAgICAgICAvLyBwb2xsKCkgKGNvbnRleHQtc2NvcGVkKSB3b3VsZG4ndCBzZWUgcG9sbGFibGVzIGNyZWF0ZWQgZWxzZXdoZXJlXG4gICAgICAgIC8vIChnbG9iYWwpLiBUcmFja2VkIGFzIHRoZSByZW1haW5pbmcgY291cGxlZC1zcGFjZSB3b3JrIGluIFJFTUVESUFUSU9OLVBMQU4uXG4gICAgICAgIHJldHVybiBuZXcgUG9sbEluc3RhbmNlKGdsb2JhbFBvbGxhYmxlUmVnaXN0cnkpXG4gICAgICB9LFxuICAgIH0sXG4gIH0sXG4gICdkZWZhdWx0J1xuKVxuXG4vKipcbiAqIHdhc2k6aW8vc3RyZWFtcyBwbHVnaW5cbiAqL1xuZXhwb3J0IGNvbnN0IHN0cmVhbXNQbHVnaW46IFdhc2lQbHVnaW4gPSBjcmVhdGVQbHVnaW4oXG4gIFNUUkVBTVNfSU5URVJGQUNFLFxuICB7XG4gICAgZGVmYXVsdDoge1xuICAgICAgbmFtZTogJ2RlZmF1bHQnLFxuICAgICAgZGVzY3JpcHRpb246ICdEZWZhdWx0IHN0cmVhbXMgaW1wbGVtZW50YXRpb24nLFxuICAgICAgY3JlYXRlKF9jb25maWc6IFBsdWdpbkNvbmZpZyk6IFBsdWdpbkluc3RhbmNlIHtcbiAgICAgICAgLy8gU3RyZWFtcyBhbmQgcG9sbGFibGVzIHN0YXkgb24gdGhlIGdsb2JhbCByZWdpc3RyaWVzIHVudGlsIHRoZSBjb3VwbGVkXG4gICAgICAgIC8vIHNwYWNlIChmcyBzaW5nbGV0b24gKyBkZWVwIGZzL2NsaS9odHRwIHN0cmVhbSB1c2VycykgaXMgY29udmVydGVkXG4gICAgICAgIC8vIHRvZ2V0aGVyIOKAlCBzZWUgUkVNRURJQVRJT04tUExBTi4gZXJyb3JzIChzZWxmLWNvbnRhaW5lZCkgaXMgaXNvbGF0ZWQuXG4gICAgICAgIHJldHVybiBuZXcgU3RyZWFtc0luc3RhbmNlKGdsb2JhbFN0cmVhbVJlZ2lzdHJ5LCBnbG9iYWxQb2xsYWJsZVJlZ2lzdHJ5KVxuICAgICAgfSxcbiAgICB9LFxuICB9LFxuICAnZGVmYXVsdCdcbilcblxuLyoqXG4gKiB3YXNpOmlvL2Vycm9yIHBsdWdpblxuICovXG5leHBvcnQgY29uc3QgZXJyb3JQbHVnaW46IFdhc2lQbHVnaW4gPSBjcmVhdGVQbHVnaW4oXG4gIEVSUk9SX0lOVEVSRkFDRSxcbiAge1xuICAgIGRlZmF1bHQ6IHtcbiAgICAgIG5hbWU6ICdkZWZhdWx0JyxcbiAgICAgIGRlc2NyaXB0aW9uOiAnRGVmYXVsdCBlcnJvciBpbXBsZW1lbnRhdGlvbicsXG4gICAgICBjcmVhdGUoY29uZmlnOiBQbHVnaW5Db25maWcpOiBQbHVnaW5JbnN0YW5jZSB7XG4gICAgICAgIHJldHVybiBuZXcgRXJyb3JJbnN0YW5jZShyZXNvbHZlRXJyb3JSZWdpc3RyeShjb25maWcpKVxuICAgICAgfSxcbiAgICB9LFxuICB9LFxuICAnZGVmYXVsdCdcbilcblxuLyoqXG4gKiBBbGwgaW8gcGx1Z2lucyBmb3IgY29udmVuaWVudCByZWdpc3RyYXRpb25cbiAqL1xuZXhwb3J0IGNvbnN0IGlvUGx1Z2luczogV2FzaVBsdWdpbltdID0gW3BvbGxQbHVnaW4sIHN0cmVhbXNQbHVnaW4sIGVycm9yUGx1Z2luXVxuIiwgIi8vIE5vZGUtbGFuZSBsb2FkZXIgZm9yIHRoZSBSQVcgYHdhc21jbV9ydW50aW1lX2d1ZXN0Lndhc21gIGNvcmUgbW9kdWxlLlxuLy9cbi8vICMgU2hhcGUgcGFyaXR5IHdpdGggZXhpc3RpbmcgbGFuZXNcbi8vXG4vLyBUaGlzIGlzIHRoZSBOb2RlIGFuYWxvZyBvZiB0aHJlZSBleGlzdGluZyBsb2FkZXJzOlxuLy9cbi8vICAgKiBKVk0gRW5kaXZlL0NoaWNvcnkgXHUyMDE0XG4vLyAgICAgYH4vZ2l0L3dhc20tY20vYWRhcHRlcnMvZW5kaXZlL3NyYy9tYWluL2phdmEvXHUyMDI2L1dhc21jbVJ1bnRpbWVHdWVzdExvYWRlci5qYXZhYFxuLy8gICAgIGxvYWRzIHRoZSByYXcgcnVudGltZS1ndWVzdCBieXRlcyB2aWEgQ2hpY29yeSwgYmluZHNcbi8vICAgICBgd2FzbW9zOmhvc3QvdHJhbnNwb3J0QDAuMS4wYCAvIGB3YXNtb3M6aG9zdC9lbWJlZGRlci1jYWxsYmFja3NAMC4xLjBgXG4vLyAgICAgYXMgY29yZS1XYXNtIGltcG9ydHMsIGFuZCBkcml2ZXMgdGhlIHJhdyBDLUFCSSBleHBvcnRzXG4vLyAgICAgKGB3YXNtY21fcGFyc2VfdjJgLCBgd2FzbWNtX2luc3RhbnRpYXRlX3dpdGhfaW1wb3J0c192MmAsXG4vLyAgICAgYHdhc21jbV9jYWxsX2V4cG9ydF92MmAsIFx1MjAyNikuXG4vL1xuLy8gICAqIFJ1c3Qgd2FzbXRpbWUgXHUyMDE0IGB+L2dpdC93YXNtLWNtL2hvc3RzL3J1c3Qvc3JjL3ByaW1pdGl2ZXMucnNgXG4vLyAgICAgYmluZHMgdGhlIHNhbWUgV0lUIG1vZHVsZSBuYW1lcyB2aWEgYHdhc210aW1lOjpMaW5rZXI6OmZ1bmNfd3JhcGBcbi8vICAgICBhbmQgZHJpdmVzIHRoZSBzYW1lIHJhdyBDLUFCSSBleHBvcnRzLlxuLy9cbi8vICAgKiBgaG9zdHMvanMtY20vc3JjL3J1bnRpbWVfZ3Vlc3QubWpzYCBcdTIwMTQgdGhlIHdhc20tY20tb3duZWQgSlNcbi8vICAgICBkcml2ZXIgdGhhdCBwcmVkYXRlcyB0aGlzIGZpbGU7IHVzZWQgdGhlIHByZS1QaGFzZS0yQVxuLy8gICAgIGBlbnYuaG9zdF8qYCByYXctZXh0ZXJuIHdpcmUgKGFsc28gcmF3LWNvcmUtV2FzbSBzaGFwZSwgb2xkZXJcbi8vICAgICBuYW1lcykuXG4vL1xuLy8gIyBUaGUgcGF0dGVyblxuLy9cbi8vICAgMS4gYFdlYkFzc2VtYmx5LmNvbXBpbGUocmF3Qnl0ZXMpYCBcdTIwMTQgdGhlIHJhdyBjb3JlIG1vZHVsZS5cbi8vICAgMi4gQnVpbGQgYSBwbGFpbiBpbXBvcnRzIG9iamVjdCBiaW5kaW5nOlxuLy8gICAgICAgICogYHdhc21vczpob3N0L3RyYW5zcG9ydEAwLjEuMGAgXHUyMDE0IDEwIHByaW1pdGl2ZXMgKFdJVFxuLy8gICAgICAgICAgQ2Fub25pY2FsLUFCSSBzaGFwZWQ7IHNlZSBgd3JhcFRyYW5zcG9ydCpgIGJlbG93KS5cbi8vICAgICAgICAqIGB3YXNtb3M6aG9zdC9lbWJlZGRlci1jYWxsYmFja3NAMC4xLjBgIFx1MjAxNCBgaG9zdC1jYWxsYC5cbi8vICAgICAgICAqIGBbZXhwb3J0XXdhc21vczpob3N0L2VtYmVkZGVyLWFwaUAwLjEuMGAgXHUyMDE0IHJlc291cmNlXG4vLyAgICAgICAgICBsaWZlY3ljbGUgc3R1YnMuIHdpdC1iaW5kZ2VuIHN5bnRoZXNpc2VzIHRoZXNlIHdoZW4gYVxuLy8gICAgICAgICAgZ3Vlc3QgbW9kdWxlIGV4cG9ydHMgV0lUIHJlc291cmNlczsgc2luY2Ugd2UgZHJpdmUgdGhlXG4vLyAgICAgICAgICByYXcgQy1BQkkgZXhwb3J0cyBkaXJlY3RseSAobm90IHRoZSBXSVQgcmVzb3VyY2UgbWV0aG9kcylcbi8vICAgICAgICAgIHRoZXNlIGFyZSBuZXZlciBjYWxsZWQgYXQgcnVudGltZSwgYnV0IHRoZSBtb2R1bGUgbXVzdFxuLy8gICAgICAgICAgbGluay4gU2ltcGxlIGhhbmRsZS10YWJsZSBzdHVicyBzdWZmaWNlLlxuLy8gICAzLiBgbmV3IFdlYkFzc2VtYmx5Lkluc3RhbmNlKG1vZHVsZSwgaW1wb3J0cylgIFx1MjAxNCBsaW5rIGV2ZXJ5dGhpbmcuXG4vLyAgIDQuIEhhbmQgdGhlIHJlc3VsdGluZyBgbWVtb3J5YCArIGBjYWJpX3JlYWxsb2NgICtcbi8vICAgICAgYHdhc21jbV9kaXNwYXRjaF9ob3N0X2Z1bmNgIHRvIGB0cmFuc3BvcnQtaW1wbC5tanNgIHZpYVxuLy8gICAgICBgc2V0R3Vlc3RNZW1vcnlgIHNvIHRoZSB0cmFuc3BvcnQgcHJpbWl0aXZlcyBjYW4gcmVhZC93cml0ZVxuLy8gICAgICBndWVzdCBtZW1vcnkgd2hlbiB0aGV5IG5lZWQgdG8gKGUuZy4gdGhlIGNyZWF0ZS1ob3N0LWZ1bmNcbi8vICAgICAgdHJhbXBvbGluZSdzIHJhdy1leHRlcm4gZmFsbGJhY2spLlxuLy8gICA1LiBFeHBvc2UgdGhpbiBKUyBoZWxwZXJzIHRoYXQgc3BlYWsgdGhlIHJhdyBDLUFCSVxuLy8gICAgICAoYHBhcnNlQ29tcG9uZW50YCwgYHJlZ2lzdGVySG9zdFByb3ZpZGVyYCwgYGluc3RhbnRpYXRlV2l0aEltcG9ydHNgLFxuLy8gICAgICBgY2FsbEV4cG9ydGApIHNvIHRoZSBoYXJuZXNzIGNhbiBkcml2ZSB0aGUgc2FuZHdpY2ggZml4dHVyZVxuLy8gICAgICB0aGUgc2FtZSB3YXkgYGhvc3RzL3J1c3QvdGVzdHMvc21va2UucnNgIGFuZCB0aGUgSlZNXG4vLyAgICAgIGBXYXNtY21GdWxsU2FuZHdpY2hUZXN0YCBkby5cbi8vXG4vLyAjIGpjbyBpcyBub3QgdXNlZFxuLy9cbi8vIGpjbyBzcGVjaWFsaXNlcyBhIGNvbXBvbmVudCBpbnRvIGJlc3Bva2UgSlMgKyBjb3JlLVdhc20gZ2x1ZSBwZXJcbi8vIGNvbXBvbmVudC4gVGhhdCBpcyB0aGUgYW50aS1wYXR0ZXJuIFdhc21DTSBlbGltaW5hdGVzOiB1bmRlclxuLy8gQURSLTAwOSB0aGUgcnVudGltZS1ndWVzdCBpcyB0aGUgcG9ydGFibGUgZXhlY3V0b3IgYW5kIGhhbmRsZXMgQ01cbi8vIG5hdGl2ZWx5IHZpYSBpdHMgb3duIGludGVycHJldGF0aW9uLiBPbmNlIHRoZSByYXcgY29yZSBibG9iIGlzXG4vLyBsaW5rZWQsIGV2ZXJ5IGNvbXBvbmVudGl6ZWQgd29ya2xvYWQgdGhlIGhhcm5lc3MgY2FyZXMgYWJvdXRcbi8vIChzYW5kd2ljaC5jb21wb25lbnQud2FzbSwgZXRjLikgZmxvd3MgdGhyb3VnaCB0aGUgcnVudGltZS1ndWVzdCdzXG4vLyBvd24gcGFyc2VyICsgaW5zdGFudGlhdG9yIFx1MjAxNCBubyBwZXItY29tcG9uZW50IHRyYW5zcGlsZSBzdGVwLlxuXG5pbXBvcnQgeyByZWFkRmlsZSB9IGZyb20gXCJub2RlOmZzL3Byb21pc2VzXCI7XG5pbXBvcnQgKiBhcyB0IGZyb20gXCIuL3RyYW5zcG9ydC1pbXBsLm1qc1wiO1xuaW1wb3J0ICogYXMgY2IgZnJvbSBcIi4vZW1iZWRkZXItY2FsbGJhY2tzLWltcGwubWpzXCI7XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBFcnJvciAvIGNhcGFiaWxpdHkgY29uc3RhbnRzIChrZXB0IGluIHN5bmMgd2l0aFxuLy8gYH4vZ2l0L3dhc20tY20vY3JhdGVzL3dhc21jbS1ydW50aW1lLWd1ZXN0L3NyYy9ob3N0X2ltcG9ydHMucnNgKS5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG5cbmNvbnN0IEhPU1RfT0sgPSAwO1xuY29uc3QgSE9TVF9FUlJfSU5WQUxJRCA9IDI7XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBTbWFsbCBtZW1vcnkgaGVscGVycyBrZXllZCBvbiB0aGUgZ3Vlc3QgaW5zdGFuY2UncyBleHBvcnRzLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuY2xhc3MgR3Vlc3RNZW1vcnkge1xuICBjb25zdHJ1Y3RvcihtZW1vcnksIHJlYWxsb2MpIHtcbiAgICB0aGlzLm1lbW9yeSA9IG1lbW9yeTtcbiAgICB0aGlzLnJlYWxsb2MgPSByZWFsbG9jO1xuICB9XG4gIHZpZXcoKSB7XG4gICAgcmV0dXJuIG5ldyBEYXRhVmlldyh0aGlzLm1lbW9yeS5idWZmZXIpO1xuICB9XG4gIHU4KCkge1xuICAgIHJldHVybiBuZXcgVWludDhBcnJheSh0aGlzLm1lbW9yeS5idWZmZXIpO1xuICB9XG4gIHJlYWRCeXRlcyhwdHIsIGxlbikge1xuICAgIHJldHVybiB0aGlzLnU4KCkuc2xpY2UocHRyLCBwdHIgKyBsZW4pO1xuICB9XG4gIHJlYWRTdHJpbmcocHRyLCBsZW4pIHtcbiAgICBpZiAobGVuID09PSAwKSByZXR1cm4gXCJcIjtcbiAgICByZXR1cm4gbmV3IFRleHREZWNvZGVyKFwidXRmLThcIikuZGVjb2RlKHRoaXMudTgoKS5zdWJhcnJheShwdHIsIHB0ciArIGxlbikpO1xuICB9XG4gIHdyaXRlQnl0ZXMocHRyLCBzcmMpIHtcbiAgICB0aGlzLnU4KCkuc2V0KHNyYywgcHRyKTtcbiAgfVxuICB3cml0ZVN0cmluZyhzdHIpIHtcbiAgICBjb25zdCBieXRlcyA9IG5ldyBUZXh0RW5jb2RlcigpLmVuY29kZShzdHIpO1xuICAgIGlmIChieXRlcy5sZW5ndGggPT09IDApIHJldHVybiBbMCwgMF07XG4gICAgY29uc3QgcHRyID0gdGhpcy5yZWFsbG9jKDAsIDAsIDEsIGJ5dGVzLmxlbmd0aCk7XG4gICAgdGhpcy53cml0ZUJ5dGVzKHB0ciwgYnl0ZXMpO1xuICAgIHJldHVybiBbcHRyLCBieXRlcy5sZW5ndGhdO1xuICB9XG4gIC8qKiBBbGxvY2F0ZSBgbGVuYCBieXRlcyBpbnNpZGUgdGhlIGd1ZXN0IGFuZCBjb3B5IGBzcmNgIGluLiBSZXR1cm5zIHB0ci4gKi9cbiAgY29weUludG9HdWVzdChzcmMsIGFsaWduID0gMSkge1xuICAgIGlmIChzcmMubGVuZ3RoID09PSAwKSByZXR1cm4gMDtcbiAgICBjb25zdCBwdHIgPSB0aGlzLnJlYWxsb2MoMCwgMCwgYWxpZ24sIHNyYy5sZW5ndGgpO1xuICAgIHRoaXMud3JpdGVCeXRlcyhwdHIsIHNyYyk7XG4gICAgcmV0dXJuIHB0cjtcbiAgfVxufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gQ2Fub25pY2FsLUFCSSByZXQtYXJlYSB3cml0ZXJzIGZvciB0aGUgdHJhbnNwb3J0IGhhbmRsZXJzLlxuLy9cbi8vIFJldCBhcmVhIGxheW91dHMgKHdpdC1iaW5kZ2VuIDAuMzYgZm9yIHdhc20zMik6XG4vLyAgIHJlc3VsdDx1NjQsIGVycm9yPiAgICAgICA6IDI0IGJ5dGVzICAoZGlzY0AwLCBib2R5QDgpXG4vLyAgIHJlc3VsdDx1MzIsIGVycm9yPiAgICAgICA6IDIwIGJ5dGVzICAoZGlzY0AwLCBib2R5QDQpXG4vLyAgIHJlc3VsdDxfLCAgIGVycm9yPiAgICAgICA6IDIwIGJ5dGVzICAoZGlzY0AwLCBlcnJANClcbi8vICAgcmVzdWx0PGxpc3Q8dTg+LCBlcnJvcj4gIDogMjAgYnl0ZXMgIChkaXNjQDAsIGxpc3QgcHRyK2xlbiBANC9AOClcbi8vICAgcmVzdWx0PGxpc3Q8dTg+LCBzdHJpbmc+IDogMTIgYnl0ZXMgIChkaXNjQDAsIGxpc3QgcHRyK2xlbiBANC9AOClcbi8vXG4vLyBgZXJyb3IgPSB7IHUzMiB0YWcsIHN0cmluZyBtZXNzYWdlLCB1MzIgdHJhcC1zdWJ0YWcgfWAgPSAxNiBieXRlcy5cbi8vIFN0cmluZ3MvbGlzdHMgcmVmZXJlbmNlZCBmcm9tIHRoZSByZXQgYXJlYSBsaXZlIGluIGd1ZXN0IG1lbW9yeVxuLy8gKGFsbG9jYXRlZCB2aWEgY2FiaV9yZWFsbG9jKTsgdGhlIGd1ZXN0IHJlYWRzIHRoZW0gYW5kIGZyZWVzIHZpYVxuLy8gd2FzbWNtX2ZyZWUgb3IgdGhlIHdpdC1iaW5kZ2VuIHBvc3QtcmV0dXJuIHBhdGguXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG5mdW5jdGlvbiB3cml0ZUVycm9yUmVjb3JkKG1lbSwgcmVjb3JkUHRyLCB0YWcsIG1lc3NhZ2UsIHRyYXBTdWJ0YWcgPSAwKSB7XG4gIGxldCBtc2dQdHIgPSAwO1xuICBsZXQgbXNnTGVuID0gMDtcbiAgaWYgKG1lc3NhZ2UgJiYgbWVzc2FnZS5sZW5ndGggPiAwKSB7XG4gICAgY29uc3QgW3AsIG5dID0gbWVtLndyaXRlU3RyaW5nKG1lc3NhZ2UpO1xuICAgIG1zZ1B0ciA9IHA7XG4gICAgbXNnTGVuID0gbjtcbiAgfVxuICBjb25zdCBkdiA9IG1lbS52aWV3KCk7XG4gIGR2LnNldFVpbnQzMihyZWNvcmRQdHIsIHRhZyA+Pj4gMCwgdHJ1ZSk7XG4gIGR2LnNldFVpbnQzMihyZWNvcmRQdHIgKyA0LCBtc2dQdHIsIHRydWUpO1xuICBkdi5zZXRVaW50MzIocmVjb3JkUHRyICsgOCwgbXNnTGVuLCB0cnVlKTtcbiAgZHYuc2V0VWludDMyKHJlY29yZFB0ciArIDEyLCB0cmFwU3VidGFnID4+PiAwLCB0cnVlKTtcbn1cblxuZnVuY3Rpb24gd3JpdGVPa0Rpc2MobWVtLCByZXRQdHIpIHtcbiAgbWVtLnZpZXcoKS5zZXRVaW50MzIocmV0UHRyLCAwLCB0cnVlKTtcbn1cblxuZnVuY3Rpb24gd3JpdGVFcnJEaXNjKG1lbSwgcmV0UHRyLCBib2R5T2Zmc2V0LCBlcnIpIHtcbiAgbWVtLnZpZXcoKS5zZXRVaW50MzIocmV0UHRyLCAxLCB0cnVlKTtcbiAgY29uc3QgdGFnID0gKGVyciAmJiB0eXBlb2YgZXJyLnRhZyA9PT0gXCJudW1iZXJcIikgPyBlcnIudGFnIDogSE9TVF9FUlJfSU5WQUxJRDtcbiAgY29uc3QgbXNnID0gKGVyciAmJiBlcnIubWVzc2FnZSkgPyBTdHJpbmcoZXJyLm1lc3NhZ2UpIDogU3RyaW5nKGVyciA/PyBcIlwiKTtcbiAgY29uc3QgdHJhcFN1YiA9IChlcnIgJiYgdHlwZW9mIGVyci50cmFwU3VidGFnID09PSBcIm51bWJlclwiKSA/IGVyci50cmFwU3VidGFnIDogMDtcbiAgd3JpdGVFcnJvclJlY29yZChtZW0sIHJldFB0ciArIGJvZHlPZmZzZXQsIHRhZywgbXNnLCB0cmFwU3ViKTtcbn1cblxuLy8gcmVzdWx0PHU2NCwgZXJyb3I+IGF0IHJldF9wdHIgKDI0IGJ5dGVzKVxuZnVuY3Rpb24gd3JpdGVSZXN1bHRVNjQobWVtLCByZXRQdHIsIGZuKSB7XG4gIHRyeSB7XG4gICAgY29uc3QgdmFsdWUgPSBmbigpO1xuICAgIHdyaXRlT2tEaXNjKG1lbSwgcmV0UHRyKTtcbiAgICBtZW0udmlldygpLnNldEJpZ1VpbnQ2NChyZXRQdHIgKyA4LCBCaWdJbnQuYXNVaW50Tig2NCwgdmFsdWUpLCB0cnVlKTtcbiAgfSBjYXRjaCAoZXJyKSB7XG4gICAgd3JpdGVFcnJEaXNjKG1lbSwgcmV0UHRyLCA4LCBlcnIpO1xuICB9XG59XG5cbi8vIHJlc3VsdDxfLCBlcnJvcj4gYXQgcmV0X3B0ciAoMjAgYnl0ZXMpIFx1MjAxNCB1c2VkIGJ5IHJlbGVhc2UtKiArIG1lbW9yeS13cml0ZVxuZnVuY3Rpb24gd3JpdGVSZXN1bHRVbml0KG1lbSwgcmV0UHRyLCBmbikge1xuICB0cnkge1xuICAgIGZuKCk7XG4gICAgd3JpdGVPa0Rpc2MobWVtLCByZXRQdHIpO1xuICB9IGNhdGNoIChlcnIpIHtcbiAgICB3cml0ZUVyckRpc2MobWVtLCByZXRQdHIsIDQsIGVycik7XG4gIH1cbn1cblxuLy8gcmVzdWx0PGxpc3Q8dTg+LCBlcnJvcj4gYXQgcmV0X3B0ciAoMjAgYnl0ZXMpXG5mdW5jdGlvbiB3cml0ZVJlc3VsdExpc3RVOChtZW0sIHJldFB0ciwgZm4pIHtcbiAgdHJ5IHtcbiAgICBjb25zdCBieXRlcyA9IGZuKCk7XG4gICAgd3JpdGVPa0Rpc2MobWVtLCByZXRQdHIpO1xuICAgIGNvbnN0IHNyYyA9IGJ5dGVzIGluc3RhbmNlb2YgVWludDhBcnJheSA/IGJ5dGVzIDogbmV3IFVpbnQ4QXJyYXkoYnl0ZXMgPz8gMCk7XG4gICAgY29uc3QgcHRyID0gbWVtLmNvcHlJbnRvR3Vlc3Qoc3JjLCAxKTtcbiAgICBjb25zdCBkdiA9IG1lbS52aWV3KCk7XG4gICAgZHYuc2V0VWludDMyKHJldFB0ciArIDQsIHB0ciwgdHJ1ZSk7XG4gICAgZHYuc2V0VWludDMyKHJldFB0ciArIDgsIHNyYy5sZW5ndGgsIHRydWUpO1xuICB9IGNhdGNoIChlcnIpIHtcbiAgICB3cml0ZUVyckRpc2MobWVtLCByZXRQdHIsIDQsIGVycik7XG4gIH1cbn1cblxuLy8gcmVzdWx0PGxpc3Q8dTg+LCBzdHJpbmc+IGF0IHJldF9wdHIgKDEyIGJ5dGVzKSBcdTIwMTQgZW1iZWRkZXItY2FsbGJhY2tzIGhvc3QtY2FsbFxuZnVuY3Rpb24gd3JpdGVSZXN1bHRMaXN0VThPclN0cmluZyhtZW0sIHJldFB0ciwgZm4pIHtcbiAgdHJ5IHtcbiAgICBjb25zdCBieXRlcyA9IGZuKCk7XG4gICAgY29uc3Qgc3JjID0gYnl0ZXMgaW5zdGFuY2VvZiBVaW50OEFycmF5ID8gYnl0ZXMgOiBuZXcgVWludDhBcnJheShieXRlcyA/PyAwKTtcbiAgICAvLyBDb3B5IGludG8gZ3Vlc3QgRklSU1QgKG1heSBncm93IG1lbW9yeSksIHRoZW4gd3JpdGUgZGlzYyArIHB0ci9sZW5cbiAgICAvLyB1c2luZyBhIGZyZXNoIERhdGFWaWV3IHNvIHRoZSB3cml0ZXMgbGFuZCBpbiB0aGUgY3VycmVudCBidWZmZXIuXG4gICAgY29uc3QgcHRyID0gbWVtLmNvcHlJbnRvR3Vlc3Qoc3JjLCAxKTtcbiAgICBjb25zdCBkdiA9IG1lbS52aWV3KCk7XG4gICAgZHYuc2V0VWludDMyKHJldFB0ciwgMCwgdHJ1ZSk7XG4gICAgZHYuc2V0VWludDMyKHJldFB0ciArIDQsIHB0ciwgdHJ1ZSk7XG4gICAgZHYuc2V0VWludDMyKHJldFB0ciArIDgsIHNyYy5sZW5ndGgsIHRydWUpO1xuICB9IGNhdGNoIChlcnIpIHtcbiAgICAvLyBzdHJpbmcgZXJyb3IgYnJhbmNoOiAocHRyLCBsZW4pIGF0IHJldFB0cis0LCByZXRQdHIrOFxuICAgIGNvbnN0IG1zZyA9IChlcnIgJiYgZXJyLm1lc3NhZ2UpID8gU3RyaW5nKGVyci5tZXNzYWdlKSA6IFN0cmluZyhlcnIgPz8gXCJcIik7XG4gICAgY29uc3QgW3B0ciwgbGVuXSA9IG1lbS53cml0ZVN0cmluZyhtc2cpO1xuICAgIGNvbnN0IGR2ID0gbWVtLnZpZXcoKTtcbiAgICBkdi5zZXRVaW50MzIocmV0UHRyLCAxLCB0cnVlKTtcbiAgICBkdi5zZXRVaW50MzIocmV0UHRyICsgNCwgcHRyLCB0cnVlKTtcbiAgICBkdi5zZXRVaW50MzIocmV0UHRyICsgOCwgbGVuLCB0cnVlKTtcbiAgfVxufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gd2l0LWJpbmRnZW4gcmVzb3VyY2UtbGlmZWN5Y2xlIHN0dWJzLlxuLy9cbi8vIFRoZSByYXcgcnVudGltZS1ndWVzdCBkZWNsYXJlczpcbi8vICAgW2V4cG9ydF13YXNtb3M6aG9zdC9lbWJlZGRlci1hcGlAMC4xLjA6OltyZXNvdXJjZS1uZXddaG9zdC1wcm92aWRlclxuLy8gICBbZXhwb3J0XXdhc21vczpob3N0L2VtYmVkZGVyLWFwaUAwLjEuMDo6W3Jlc291cmNlLWRyb3BdaG9zdC1wcm92aWRlclxuLy8gICBbZXhwb3J0XXdhc21vczpob3N0L2VtYmVkZGVyLWFwaUAwLjEuMDo6W3Jlc291cmNlLW5ld11ydW50aW1lLWluc3RhbmNlXG4vLyAgIFtleHBvcnRdd2FzbW9zOmhvc3QvZW1iZWRkZXItYXBpQDAuMS4wOjpbcmVzb3VyY2UtZHJvcF1ydW50aW1lLWluc3RhbmNlXG4vL1xuLy8gVGhlc2UgYXJlIGNvbnN1bWVkIGJ5IHRoZSB3aXQtYmluZGdlbi1nZW5lcmF0ZWQgcmVzb3VyY2Ugd3JhcHBlcnNcbi8vIChgW21ldGhvZF1ydW50aW1lLWluc3RhbmNlLmluc3RhbnRpYXRlYCwgZXRjLikuIFNpbmNlIHRoaXMgbG9hZGVyXG4vLyBkcml2ZXMgdGhlIHJhdyBDLUFCSSBleHBvcnRzIGRpcmVjdGx5LCB0aGUgV0lUIHJlc291cmNlIG1ldGhvZHNcbi8vIGFyZSBuZXZlciByZWFjaGVkIGFuZCB0aGUgbGlmZWN5Y2xlIGhvb2tzIGFyZSBuZXZlciBpbnZva2VkIFx1MjAxNFxuLy8gYnV0IHRoZSBtb2R1bGUgbXVzdCBzdGlsbCBsaW5rLCBzbyB3ZSBwcm92aWRlIGhhbmRsZS10YWJsZSBzdHVic1xuLy8gKHJlcCAtPiBoYW5kbGUsIGRyb3ApLiBTYW1lIHBhdHRlcm4gYXNcbi8vIGB+L2dpdC93YXNtLWNtL2hvc3RzL2pzL3NyYy9zaGltLm1qczo6d2l0QmluZGdlblN0dWJgLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuZnVuY3Rpb24gbWFrZVJlc291cmNlVGFibGUoKSB7XG4gIGNvbnN0IHNsb3RzID0gW251bGxdO1xuICBjb25zdCBmcmVlID0gW107XG4gIHJldHVybiB7XG4gICAgbmV3SGFuZGxlKHJlcCkge1xuICAgICAgaWYgKGZyZWUubGVuZ3RoID4gMCkge1xuICAgICAgICBjb25zdCBzbG90ID0gZnJlZS5wb3AoKTtcbiAgICAgICAgc2xvdHNbc2xvdF0gPSByZXA7XG4gICAgICAgIHJldHVybiBzbG90O1xuICAgICAgfVxuICAgICAgY29uc3Qgc2xvdCA9IHNsb3RzLmxlbmd0aDtcbiAgICAgIHNsb3RzLnB1c2gocmVwKTtcbiAgICAgIHJldHVybiBzbG90O1xuICAgIH0sXG4gICAgZHJvcChoYW5kbGUpIHtcbiAgICAgIGlmIChoYW5kbGUgPCAxIHx8IGhhbmRsZSA+PSBzbG90cy5sZW5ndGgpIHJldHVybjtcbiAgICAgIGlmIChzbG90c1toYW5kbGVdID09PSBudWxsKSByZXR1cm47XG4gICAgICBzbG90c1toYW5kbGVdID0gbnVsbDtcbiAgICAgIGZyZWUucHVzaChoYW5kbGUpO1xuICAgIH0sXG4gIH07XG59XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBUaGUgbG9hZGVyLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuLyoqXG4gKiBMb2FkIHRoZSByYXcgd2FzbWNtX3J1bnRpbWVfZ3Vlc3Qud2FzbSBibG9iIGZyb20gZGlzay5cbiAqIEBwYXJhbSB7c3RyaW5nfSBwYXRoXG4gKiBAcmV0dXJucyB7UHJvbWlzZTxVaW50OEFycmF5Pn1cbiAqL1xuZXhwb3J0IGFzeW5jIGZ1bmN0aW9uIHJlYWRSdW50aW1lR3Vlc3RCeXRlcyhwYXRoKSB7XG4gIHJldHVybiBhd2FpdCByZWFkRmlsZShwYXRoKTtcbn1cblxuLyoqXG4gKiBJbnN0YW50aWF0ZSBhIHJhdyBydW50aW1lLWd1ZXN0IG1vZHVsZSB3aXRoIHRoZSBXYXNtQ00gaG9zdC1zaWRlXG4gKiBXSVQgaW1wb3J0cyBzYXRpc2ZpZWQgYnkgdGhlIGNsb3N1cmVzIGluIGB0cmFuc3BvcnQtaW1wbC5tanNgIC9cbiAqIGBlbWJlZGRlci1jYWxsYmFja3MtaW1wbC5tanNgLiBSZXR1cm5zIGEgZHJpdmVyIGJ1bmRsZTpcbiAqXG4gKiAgIHsgaW5zdGFuY2UsIG1lbW9yeSwgZXgsIGRyaXZlciB9XG4gKlxuICogd2hlcmUgYGRyaXZlcmAgY2FycmllcyB0aGUgcmF3LUMtQUJJIGhlbHBlcnMgdGhlIGhhcm5lc3MgdXNlcy5cbiAqL1xuZXhwb3J0IGFzeW5jIGZ1bmN0aW9uIGJvb3RSdW50aW1lR3Vlc3QocmF3Qnl0ZXMpIHtcbiAgY29uc3QgbW9kdWxlID0gYXdhaXQgV2ViQXNzZW1ibHkuY29tcGlsZShyYXdCeXRlcyk7XG5cbiAgY29uc3QgaG9zdFByb3ZpZGVyVGFibGUgPSBtYWtlUmVzb3VyY2VUYWJsZSgpO1xuICBjb25zdCBydW50aW1lSW5zdGFuY2VUYWJsZSA9IG1ha2VSZXNvdXJjZVRhYmxlKCk7XG5cbiAgLy8gU25hcHNob3QgdGhlIGltcG9ydHMgdGhlIG1vZHVsZSBhY3R1YWxseSBkZWNsYXJlcyBcdTIwMTQgd2UgYmluZCBvbmx5XG4gIC8vIHRob3NlLCBtYXRjaGluZyB0aGUgRW5kaXZlIGBJbXBvcnRTZWN0aW9uYCB3YWxrZXIncyBzaGFwZS5cbiAgY29uc3QgZGVjbCA9IFdlYkFzc2VtYmx5Lk1vZHVsZS5pbXBvcnRzKG1vZHVsZSk7XG4gIGNvbnN0IG5lZWQgPSBuZXcgTWFwKCk7XG4gIGZvciAoY29uc3QgaW1wIG9mIGRlY2wpIHtcbiAgICBpZiAoIW5lZWQuaGFzKGltcC5tb2R1bGUpKSBuZWVkLnNldChpbXAubW9kdWxlLCBuZXcgU2V0KCkpO1xuICAgIG5lZWQuZ2V0KGltcC5tb2R1bGUpLmFkZChpbXAubmFtZSk7XG4gIH1cblxuICAvLyBCdWlsZCB0aGUgaW1wb3J0cyBvYmplY3QuIGBtZW1gIGlzIGNhcHR1cmVkIGxhemlseSBiZWNhdXNlXG4gIC8vIHdpdC1iaW5kZ2VuIGltcG9ydHMgYXJlIGludm9rZWQgZnJvbSBpbnNpZGUgZ3Vlc3QgY29kZSwgd2VsbFxuICAvLyBhZnRlciB3ZSByZXR1cm4gZnJvbSBgbmV3IFdlYkFzc2VtYmx5Lkluc3RhbmNlYC5cbiAgbGV0IG1lbSA9IG51bGw7XG5cbiAgLy8gLS0tLS0tLS0tIHdhc21vczpob3N0L3RyYW5zcG9ydEAwLjEuMCAoQ2Fub25pY2FsLUFCSSB3aXJlKSAtLS0tLS0tLVxuICBjb25zdCB0cmFuc3BvcnQgPSB7XG4gICAgLy8gaG9zdC1lbmdpbmUtY2FwYWJpbGl0aWVzOiBmdW5jKCkgLT4gdTY0IChubyByZXQgYXJlYTsgc2NhbGFyKVxuICAgIFwiaG9zdC1lbmdpbmUtY2FwYWJpbGl0aWVzXCI6ICgpID0+IHQuaG9zdEVuZ2luZUNhcGFiaWxpdGllcygpLFxuICAgIC8vIGhvc3QtbW9kdWxlLWltcG9ydHMtY291bnQ6IGZ1bmMobWg6IHU2NCkgLT4gdTMyXG4gICAgXCJob3N0LW1vZHVsZS1pbXBvcnRzLWNvdW50XCI6IChtaCkgPT4gdC5ob3N0TW9kdWxlSW1wb3J0c0NvdW50KG1oKSA+Pj4gMCxcbiAgICAvLyBob3N0LW1vZHVsZS1leHBvcnRzLWNvdW50OiBmdW5jKG1oOiB1NjQpIC0+IHUzMlxuICAgIFwiaG9zdC1tb2R1bGUtZXhwb3J0cy1jb3VudFwiOiAobWgpID0+IHQuaG9zdE1vZHVsZUV4cG9ydHNDb3VudChtaCkgPj4+IDAsXG4gICAgLy8gaG9zdC1tb2R1bGUtaW1wb3J0LWF0OiBmdW5jKG1oOiB1NjQsIGluZGV4OiB1MzIpIC0+IGxpc3Q8dTg+XG4gICAgLy8gd2lyZTogKGk2NCBtaCwgaTMyIGlkeCwgaTMyIHJldF9wdHIpIFx1MjAxNCByZXQgYXJlYSA4QiAocHRyK2xlbilcbiAgICBcImhvc3QtbW9kdWxlLWltcG9ydC1hdFwiOiAobWgsIGluZGV4LCByZXRQdHIpID0+IHtcbiAgICAgIGNvbnN0IGJ5dGVzID0gdC5ob3N0TW9kdWxlSW1wb3J0QXQobWgsIGluZGV4ID4+PiAwKTtcbiAgICAgIGNvbnN0IHNyYyA9IGJ5dGVzIGluc3RhbmNlb2YgVWludDhBcnJheSA/IGJ5dGVzIDogbmV3IFVpbnQ4QXJyYXkoYnl0ZXMgPz8gMCk7XG4gICAgICBjb25zdCBwdHIgPSBtZW0uY29weUludG9HdWVzdChzcmMsIDEpO1xuICAgICAgY29uc3QgZHYgPSBtZW0udmlldygpO1xuICAgICAgZHYuc2V0VWludDMyKHJldFB0ciwgcHRyLCB0cnVlKTtcbiAgICAgIGR2LnNldFVpbnQzMihyZXRQdHIgKyA0LCBzcmMubGVuZ3RoLCB0cnVlKTtcbiAgICB9LFxuICAgIC8vIGhvc3QtbW9kdWxlLWV4cG9ydC1hdDogc2FtZSBzaGFwZVxuICAgIFwiaG9zdC1tb2R1bGUtZXhwb3J0LWF0XCI6IChtaCwgaW5kZXgsIHJldFB0cikgPT4ge1xuICAgICAgY29uc3QgYnl0ZXMgPSB0Lmhvc3RNb2R1bGVFeHBvcnRBdChtaCwgaW5kZXggPj4+IDApO1xuICAgICAgY29uc3Qgc3JjID0gYnl0ZXMgaW5zdGFuY2VvZiBVaW50OEFycmF5ID8gYnl0ZXMgOiBuZXcgVWludDhBcnJheShieXRlcyA/PyAwKTtcbiAgICAgIGNvbnN0IHB0ciA9IG1lbS5jb3B5SW50b0d1ZXN0KHNyYywgMSk7XG4gICAgICBjb25zdCBkdiA9IG1lbS52aWV3KCk7XG4gICAgICBkdi5zZXRVaW50MzIocmV0UHRyLCBwdHIsIHRydWUpO1xuICAgICAgZHYuc2V0VWludDMyKHJldFB0ciArIDQsIHNyYy5sZW5ndGgsIHRydWUpO1xuICAgIH0sXG4gICAgLy8gaG9zdC1jb21waWxlOiBmdW5jKGJ5dGVzOiBsaXN0PHU4PikgLT4gcmVzdWx0PHU2NCwgZXJyb3I+XG4gICAgLy8gd2lyZTogKGkzMiBieXRlc19wdHIsIGkzMiBieXRlc19sZW4sIGkzMiByZXRfcHRyKSBcdTIwMTQgcmV0IDI0QlxuICAgIFwiaG9zdC1jb21waWxlXCI6IChieXRlc1B0ciwgYnl0ZXNMZW4sIHJldFB0cikgPT4ge1xuICAgICAgd3JpdGVSZXN1bHRVNjQobWVtLCByZXRQdHIsICgpID0+IHtcbiAgICAgICAgY29uc3QgYnl0ZXMgPSBtZW0ucmVhZEJ5dGVzKGJ5dGVzUHRyLCBieXRlc0xlbiA+Pj4gMCk7XG4gICAgICAgIHJldHVybiB0Lmhvc3RDb21waWxlKGJ5dGVzKTtcbiAgICAgIH0pO1xuICAgIH0sXG4gICAgLy8gaG9zdC1pbnN0YW50aWF0ZTogZnVuYyhtaDogdTY0KSAtPiByZXN1bHQ8dTY0LCBlcnJvcj5cbiAgICAvLyB3aXJlOiAoaTY0IG1oLCBpMzIgcmV0X3B0cikgXHUyMDE0IHJldCAyNEJcbiAgICBcImhvc3QtaW5zdGFudGlhdGVcIjogKG1oLCByZXRQdHIpID0+IHtcbiAgICAgIHdyaXRlUmVzdWx0VTY0KG1lbSwgcmV0UHRyLCAoKSA9PiB0Lmhvc3RJbnN0YW50aWF0ZShtaCkpO1xuICAgIH0sXG4gICAgLy8gaG9zdC1pbnN0YW50aWF0ZS13aXRoLWltcG9ydHM6XG4gICAgLy8gICBmdW5jKG1oOiB1NjQsIGZyYW1lOiBsaXN0PHU4PikgLT4gcmVzdWx0PHU2NCwgZXJyb3I+XG4gICAgLy8gd2lyZTogKGk2NCBtaCwgaTMyIGZyYW1lX3B0ciwgaTMyIGZyYW1lX2xlbiwgaTMyIHJldF9wdHIpIFx1MjAxNCByZXQgMjRCXG4gICAgXCJob3N0LWluc3RhbnRpYXRlLXdpdGgtaW1wb3J0c1wiOiAobWgsIGZyYW1lUHRyLCBmcmFtZUxlbiwgcmV0UHRyKSA9PiB7XG4gICAgICB3cml0ZVJlc3VsdFU2NChtZW0sIHJldFB0ciwgKCkgPT4ge1xuICAgICAgICBjb25zdCBmcmFtZSA9IG1lbS5yZWFkQnl0ZXMoZnJhbWVQdHIsIGZyYW1lTGVuID4+PiAwKTtcbiAgICAgICAgcmV0dXJuIHQuaG9zdEluc3RhbnRpYXRlV2l0aEltcG9ydHMobWgsIGZyYW1lKTtcbiAgICAgIH0pO1xuICAgIH0sXG4gICAgLy8gaG9zdC1pbnN0YW5jZS1leHBvcnQtZnVuYzogZnVuYyhpaDogdTY0LCBuYW1lOiBzdHJpbmcpIC0+IHJlc3VsdDx1NjQsIGVycm9yPlxuICAgIC8vIHdpcmU6IChpNjQgaWgsIGkzMiBuYW1lX3B0ciwgaTMyIG5hbWVfbGVuLCBpMzIgcmV0X3B0cikgXHUyMDE0IHJldCAyNEJcbiAgICBcImhvc3QtaW5zdGFuY2UtZXhwb3J0LWZ1bmNcIjogKGloLCBuYW1lUHRyLCBuYW1lTGVuLCByZXRQdHIpID0+IHtcbiAgICAgIHdyaXRlUmVzdWx0VTY0KG1lbSwgcmV0UHRyLCAoKSA9PiB7XG4gICAgICAgIGNvbnN0IG5hbWUgPSBtZW0ucmVhZFN0cmluZyhuYW1lUHRyLCBuYW1lTGVuID4+PiAwKTtcbiAgICAgICAgcmV0dXJuIHQuaG9zdEluc3RhbmNlRXhwb3J0RnVuYyhpaCwgbmFtZSk7XG4gICAgICB9KTtcbiAgICB9LFxuICAgIFwiaG9zdC1pbnN0YW5jZS1leHBvcnQtbWVtb3J5XCI6IChpaCwgbmFtZVB0ciwgbmFtZUxlbiwgcmV0UHRyKSA9PiB7XG4gICAgICB3cml0ZVJlc3VsdFU2NChtZW0sIHJldFB0ciwgKCkgPT4ge1xuICAgICAgICBjb25zdCBuYW1lID0gbWVtLnJlYWRTdHJpbmcobmFtZVB0ciwgbmFtZUxlbiA+Pj4gMCk7XG4gICAgICAgIHJldHVybiB0Lmhvc3RJbnN0YW5jZUV4cG9ydE1lbW9yeShpaCwgbmFtZSk7XG4gICAgICB9KTtcbiAgICB9LFxuICAgIFwiaG9zdC1pbnN0YW5jZS1leHBvcnQtdGFibGVcIjogKGloLCBuYW1lUHRyLCBuYW1lTGVuLCByZXRQdHIpID0+IHtcbiAgICAgIHdyaXRlUmVzdWx0VTY0KG1lbSwgcmV0UHRyLCAoKSA9PiB7XG4gICAgICAgIGNvbnN0IG5hbWUgPSBtZW0ucmVhZFN0cmluZyhuYW1lUHRyLCBuYW1lTGVuID4+PiAwKTtcbiAgICAgICAgcmV0dXJuIHQuaG9zdEluc3RhbmNlRXhwb3J0VGFibGUoaWgsIG5hbWUpO1xuICAgICAgfSk7XG4gICAgfSxcbiAgICBcImhvc3QtaW5zdGFuY2UtZXhwb3J0LWdsb2JhbFwiOiAoaWgsIG5hbWVQdHIsIG5hbWVMZW4sIHJldFB0cikgPT4ge1xuICAgICAgd3JpdGVSZXN1bHRVNjQobWVtLCByZXRQdHIsICgpID0+IHtcbiAgICAgICAgY29uc3QgbmFtZSA9IG1lbS5yZWFkU3RyaW5nKG5hbWVQdHIsIG5hbWVMZW4gPj4+IDApO1xuICAgICAgICByZXR1cm4gdC5ob3N0SW5zdGFuY2VFeHBvcnRHbG9iYWwoaWgsIG5hbWUpO1xuICAgICAgfSk7XG4gICAgfSxcbiAgICAvLyBob3N0LWZ1bmMtdHlwZS1vZjogZnVuYyhmaDogdTY0KSAtPiBsaXN0PHU4PlxuICAgIC8vIHdpcmU6IChpNjQgZmgsIGkzMiByZXRfcHRyKSBcdTIwMTQgcmV0IGFyZWEgOEIgKHB0citsZW4pXG4gICAgXCJob3N0LWZ1bmMtdHlwZS1vZlwiOiAoZmgsIHJldFB0cikgPT4ge1xuICAgICAgY29uc3QgYnl0ZXMgPSB0Lmhvc3RGdW5jVHlwZU9mKGZoKTtcbiAgICAgIGNvbnN0IHNyYyA9IGJ5dGVzIGluc3RhbmNlb2YgVWludDhBcnJheSA/IGJ5dGVzIDogbmV3IFVpbnQ4QXJyYXkoYnl0ZXMgPz8gMCk7XG4gICAgICBjb25zdCBwdHIgPSBtZW0uY29weUludG9HdWVzdChzcmMsIDEpO1xuICAgICAgY29uc3QgZHYgPSBtZW0udmlldygpO1xuICAgICAgZHYuc2V0VWludDMyKHJldFB0ciwgcHRyLCB0cnVlKTtcbiAgICAgIGR2LnNldFVpbnQzMihyZXRQdHIgKyA0LCBzcmMubGVuZ3RoLCB0cnVlKTtcbiAgICB9LFxuICAgIC8vIGhvc3QtZnVuYy10eXBlLXNpemU6IGZ1bmMoZmg6IHU2NCkgLT4gdTMyXG4gICAgXCJob3N0LWZ1bmMtdHlwZS1zaXplXCI6IChmaCkgPT4gdC5ob3N0RnVuY1R5cGVTaXplKGZoKSA+Pj4gMCxcbiAgICAvLyBob3N0LWNhbGw6IGZ1bmMoZmg6IHU2NCwgYXJnczogbGlzdDx1OD4pIC0+IHJlc3VsdDxsaXN0PHU4PiwgZXJyb3I+XG4gICAgLy8gd2lyZTogKGk2NCBmaCwgaTMyIGFyZ3NfcHRyLCBpMzIgYXJnc19sZW4sIGkzMiByZXRfcHRyKSBcdTIwMTQgcmV0IDIwQlxuICAgIFwiaG9zdC1jYWxsXCI6IChmaCwgYXJnc1B0ciwgYXJnc0xlbiwgcmV0UHRyKSA9PiB7XG4gICAgICB3cml0ZVJlc3VsdExpc3RVOChtZW0sIHJldFB0ciwgKCkgPT4ge1xuICAgICAgICBjb25zdCBhcmdzID0gbWVtLnJlYWRCeXRlcyhhcmdzUHRyLCBhcmdzTGVuID4+PiAwKTtcbiAgICAgICAgcmV0dXJuIHQuaG9zdENhbGwoZmgsIGFyZ3MpO1xuICAgICAgfSk7XG4gICAgfSxcbiAgICAvLyBob3N0LWNyZWF0ZS1ob3N0LWZ1bmM6IGZ1bmMoY2I6IHU2NCwgdHk6IGxpc3Q8dTg+KSAtPiByZXN1bHQ8dTY0LCBlcnJvcj5cbiAgICAvLyB3aXJlOiAoaTY0IGNiLCBpMzIgdHlfcHRyLCBpMzIgdHlfbGVuLCBpMzIgcmV0X3B0cikgXHUyMDE0IHJldCAyNEJcbiAgICBcImhvc3QtY3JlYXRlLWhvc3QtZnVuY1wiOiAoY2JJZCwgdHlQdHIsIHR5TGVuLCByZXRQdHIpID0+IHtcbiAgICAgIHdyaXRlUmVzdWx0VTY0KG1lbSwgcmV0UHRyLCAoKSA9PiB7XG4gICAgICAgIGNvbnN0IHR5ID0gbWVtLnJlYWRCeXRlcyh0eVB0ciwgdHlMZW4gPj4+IDApO1xuICAgICAgICByZXR1cm4gdC5ob3N0Q3JlYXRlSG9zdEZ1bmMoY2JJZCwgdHkpO1xuICAgICAgfSk7XG4gICAgfSxcbiAgICAvLyBob3N0LW1lbW9yeS10eXBlLW9mOiBmdW5jKG1oOiB1NjQpIC0+IGxpc3Q8dTg+XG4gICAgLy8gd2lyZTogKGk2NCBtaCwgaTMyIHJldF9wdHIpIFx1MjAxNCByZXQgYXJlYSA4QiAocHRyK2xlbilcbiAgICBcImhvc3QtbWVtb3J5LXR5cGUtb2ZcIjogKG1oLCByZXRQdHIpID0+IHtcbiAgICAgIGNvbnN0IGJ5dGVzID0gdC5ob3N0TWVtb3J5VHlwZU9mKG1oKTtcbiAgICAgIGNvbnN0IHNyYyA9IGJ5dGVzIGluc3RhbmNlb2YgVWludDhBcnJheSA/IGJ5dGVzIDogbmV3IFVpbnQ4QXJyYXkoYnl0ZXMgPz8gMCk7XG4gICAgICBjb25zdCBwdHIgPSBtZW0uY29weUludG9HdWVzdChzcmMsIDEpO1xuICAgICAgY29uc3QgZHYgPSBtZW0udmlldygpO1xuICAgICAgZHYuc2V0VWludDMyKHJldFB0ciwgcHRyLCB0cnVlKTtcbiAgICAgIGR2LnNldFVpbnQzMihyZXRQdHIgKyA0LCBzcmMubGVuZ3RoLCB0cnVlKTtcbiAgICB9LFxuICAgIFwiaG9zdC1tZW1vcnktc2l6ZS1wYWdlc1wiOiAobWgpID0+IHQuaG9zdE1lbW9yeVNpemVQYWdlcyhtaCksXG4gICAgXCJob3N0LW1lbW9yeS1ncm93XCI6IChtaCwgZGVsdGFQYWdlcywgcmV0UHRyKSA9PiB7XG4gICAgICB3cml0ZVJlc3VsdFU2NChtZW0sIHJldFB0ciwgKCkgPT4gdC5ob3N0TWVtb3J5R3JvdyhtaCwgZGVsdGFQYWdlcykpO1xuICAgIH0sXG4gICAgLy8gaG9zdC1tZW1vcnktcmVhZDogZnVuYyhtaDogdTY0LCBvZmZzZXQ6IHU2NCwgbGVuZ3RoOiB1NjQpIC0+IHJlc3VsdDxsaXN0PHU4PiwgZXJyb3I+XG4gICAgLy8gd2lyZTogKGk2NCBtaCwgaTY0IG9mZnNldCwgaTY0IGxlbmd0aCwgaTMyIHJldF9wdHIpIFx1MjAxNCByZXQgMjBCXG4gICAgXCJob3N0LW1lbW9yeS1yZWFkXCI6IChtaCwgb2Zmc2V0LCBsZW5ndGgsIHJldFB0cikgPT4ge1xuICAgICAgd3JpdGVSZXN1bHRMaXN0VTgobWVtLCByZXRQdHIsICgpID0+IHtcbiAgICAgICAgcmV0dXJuIHQuaG9zdE1lbW9yeVJlYWQobWgsIG9mZnNldCwgbGVuZ3RoKTtcbiAgICAgIH0pO1xuICAgIH0sXG4gICAgLy8gaG9zdC1tZW1vcnktd3JpdGU6IGZ1bmMobWg6IHU2NCwgb2Zmc2V0OiB1NjQsIHNyYzogbGlzdDx1OD4pIC0+IHJlc3VsdDxfLCBlcnJvcj5cbiAgICAvLyB3aXJlOiAoaTY0IG1oLCBpNjQgb2Zmc2V0LCBpMzIgc3JjX3B0ciwgaTMyIHNyY19sZW4sIGkzMiByZXRfcHRyKSBcdTIwMTQgcmV0IDIwQlxuICAgIFwiaG9zdC1tZW1vcnktd3JpdGVcIjogKG1oLCBvZmZzZXQsIHNyY1B0ciwgc3JjTGVuLCByZXRQdHIpID0+IHtcbiAgICAgIHdyaXRlUmVzdWx0VW5pdChtZW0sIHJldFB0ciwgKCkgPT4ge1xuICAgICAgICBjb25zdCBieXRlcyA9IG1lbS5yZWFkQnl0ZXMoc3JjUHRyLCBzcmNMZW4gPj4+IDApO1xuICAgICAgICByZXR1cm4gdC5ob3N0TWVtb3J5V3JpdGUobWgsIG9mZnNldCwgYnl0ZXMpO1xuICAgICAgfSk7XG4gICAgfSxcbiAgICAvLyBTY2FsYXIgbWVtb3J5IHJlYWQvd3JpdGUgaGVscGVycy4gRWFjaCByZXR1cm5zIHRoZSByYXcgc2NhbGFyXG4gICAgLy8gb3Igd3JpdGVzIHJlc3VsdDxfLCBlcnJvcj4gYXQgcmV0X3B0ciwgcGVyIHRoZSBXSVQgc2lnbmF0dXJlLlxuICAgIC8vIEZvciByZWFkOiBgZnVuYyhtaDogdTY0LCBvZmZzZXQ6IHU2NCkgLT4gcmVzdWx0PHVOLCBlcnJvcj5gO1xuICAgIC8vIGZvciB3cml0ZTogYGZ1bmMobWg6IHU2NCwgb2Zmc2V0OiB1NjQsIHY6IHVOKSAtPiByZXN1bHQ8XywgZXJyb3I+YC5cbiAgICBcImhvc3QtbWVtb3J5LXJlYWQtdThcIjogKG1oLCBvZmZzZXQsIHJldFB0cikgPT4ge1xuICAgICAgd3JpdGVSZXN1bHRVNjQobWVtLCByZXRQdHIsICgpID0+IEJpZ0ludCh0Lmhvc3RNZW1vcnlSZWFkVTgobWgsIG9mZnNldCkpKTtcbiAgICB9LFxuICAgIFwiaG9zdC1tZW1vcnktcmVhZC11MTZcIjogKG1oLCBvZmZzZXQsIHJldFB0cikgPT4ge1xuICAgICAgd3JpdGVSZXN1bHRVNjQobWVtLCByZXRQdHIsICgpID0+IEJpZ0ludCh0Lmhvc3RNZW1vcnlSZWFkVTE2KG1oLCBvZmZzZXQpKSk7XG4gICAgfSxcbiAgICBcImhvc3QtbWVtb3J5LXJlYWQtdTMyXCI6IChtaCwgb2Zmc2V0LCByZXRQdHIpID0+IHtcbiAgICAgIHdyaXRlUmVzdWx0VTY0KG1lbSwgcmV0UHRyLCAoKSA9PiBCaWdJbnQodC5ob3N0TWVtb3J5UmVhZFUzMihtaCwgb2Zmc2V0KSkpO1xuICAgIH0sXG4gICAgXCJob3N0LW1lbW9yeS1yZWFkLXU2NFwiOiAobWgsIG9mZnNldCwgcmV0UHRyKSA9PiB7XG4gICAgICB3cml0ZVJlc3VsdFU2NChtZW0sIHJldFB0ciwgKCkgPT4gdC5ob3N0TWVtb3J5UmVhZFU2NChtaCwgb2Zmc2V0KSk7XG4gICAgfSxcbiAgICBcImhvc3QtbWVtb3J5LXJlYWQtZjMyXCI6IChtaCwgb2Zmc2V0LCByZXRQdHIpID0+IHtcbiAgICAgIHdyaXRlUmVzdWx0VTY0KG1lbSwgcmV0UHRyLCAoKSA9PiB7XG4gICAgICAgIGNvbnN0IHYgPSB0Lmhvc3RNZW1vcnlSZWFkRjMyKG1oLCBvZmZzZXQpO1xuICAgICAgICBjb25zdCBhYiA9IG5ldyBBcnJheUJ1ZmZlcig0KTtcbiAgICAgICAgbmV3IERhdGFWaWV3KGFiKS5zZXRGbG9hdDMyKDAsIHYsIHRydWUpO1xuICAgICAgICByZXR1cm4gQmlnSW50KG5ldyBEYXRhVmlldyhhYikuZ2V0VWludDMyKDAsIHRydWUpKTtcbiAgICAgIH0pO1xuICAgIH0sXG4gICAgXCJob3N0LW1lbW9yeS1yZWFkLWY2NFwiOiAobWgsIG9mZnNldCwgcmV0UHRyKSA9PiB7XG4gICAgICB3cml0ZVJlc3VsdFU2NChtZW0sIHJldFB0ciwgKCkgPT4ge1xuICAgICAgICBjb25zdCB2ID0gdC5ob3N0TWVtb3J5UmVhZEY2NChtaCwgb2Zmc2V0KTtcbiAgICAgICAgY29uc3QgYWIgPSBuZXcgQXJyYXlCdWZmZXIoOCk7XG4gICAgICAgIG5ldyBEYXRhVmlldyhhYikuc2V0RmxvYXQ2NCgwLCB2LCB0cnVlKTtcbiAgICAgICAgcmV0dXJuIG5ldyBEYXRhVmlldyhhYikuZ2V0QmlnVWludDY0KDAsIHRydWUpO1xuICAgICAgfSk7XG4gICAgfSxcbiAgICBcImhvc3QtbWVtb3J5LXdyaXRlLXU4XCI6IChtaCwgb2Zmc2V0LCB2LCByZXRQdHIpID0+IHtcbiAgICAgIHdyaXRlUmVzdWx0VW5pdChtZW0sIHJldFB0ciwgKCkgPT4gdC5ob3N0TWVtb3J5V3JpdGVVOChtaCwgb2Zmc2V0LCB2ICYgMHhmZikpO1xuICAgIH0sXG4gICAgXCJob3N0LW1lbW9yeS13cml0ZS11MTZcIjogKG1oLCBvZmZzZXQsIHYsIHJldFB0cikgPT4ge1xuICAgICAgd3JpdGVSZXN1bHRVbml0KG1lbSwgcmV0UHRyLCAoKSA9PiB0Lmhvc3RNZW1vcnlXcml0ZVUxNihtaCwgb2Zmc2V0LCB2ICYgMHhmZmZmKSk7XG4gICAgfSxcbiAgICBcImhvc3QtbWVtb3J5LXdyaXRlLXUzMlwiOiAobWgsIG9mZnNldCwgdiwgcmV0UHRyKSA9PiB7XG4gICAgICB3cml0ZVJlc3VsdFVuaXQobWVtLCByZXRQdHIsICgpID0+IHQuaG9zdE1lbW9yeVdyaXRlVTMyKG1oLCBvZmZzZXQsIHYgPj4+IDApKTtcbiAgICB9LFxuICAgIFwiaG9zdC1tZW1vcnktd3JpdGUtdTY0XCI6IChtaCwgb2Zmc2V0LCB2LCByZXRQdHIpID0+IHtcbiAgICAgIHdyaXRlUmVzdWx0VW5pdChtZW0sIHJldFB0ciwgKCkgPT4gdC5ob3N0TWVtb3J5V3JpdGVVNjQobWgsIG9mZnNldCwgdikpO1xuICAgIH0sXG4gICAgXCJob3N0LW1lbW9yeS13cml0ZS1mMzJcIjogKG1oLCBvZmZzZXQsIHZCaXRzLCByZXRQdHIpID0+IHtcbiAgICAgIHdyaXRlUmVzdWx0VW5pdChtZW0sIHJldFB0ciwgKCkgPT4ge1xuICAgICAgICBjb25zdCBhYiA9IG5ldyBBcnJheUJ1ZmZlcig0KTtcbiAgICAgICAgbmV3IERhdGFWaWV3KGFiKS5zZXRVaW50MzIoMCwgdkJpdHMgPj4+IDAsIHRydWUpO1xuICAgICAgICB0Lmhvc3RNZW1vcnlXcml0ZUYzMihtaCwgb2Zmc2V0LCBuZXcgRGF0YVZpZXcoYWIpLmdldEZsb2F0MzIoMCwgdHJ1ZSkpO1xuICAgICAgfSk7XG4gICAgfSxcbiAgICBcImhvc3QtbWVtb3J5LXdyaXRlLWY2NFwiOiAobWgsIG9mZnNldCwgdkJpdHMsIHJldFB0cikgPT4ge1xuICAgICAgd3JpdGVSZXN1bHRVbml0KG1lbSwgcmV0UHRyLCAoKSA9PiB7XG4gICAgICAgIGNvbnN0IGFiID0gbmV3IEFycmF5QnVmZmVyKDgpO1xuICAgICAgICBuZXcgRGF0YVZpZXcoYWIpLnNldEJpZ1VpbnQ2NCgwLCBCaWdJbnQuYXNVaW50Tig2NCwgdkJpdHMpLCB0cnVlKTtcbiAgICAgICAgdC5ob3N0TWVtb3J5V3JpdGVGNjQobWgsIG9mZnNldCwgbmV3IERhdGFWaWV3KGFiKS5nZXRGbG9hdDY0KDAsIHRydWUpKTtcbiAgICAgIH0pO1xuICAgIH0sXG4gICAgLy8gVGFibGVzICsgZ2xvYmFscyBcdTIwMTQgc2FtZSBzaGFwZSBhcyBtZW1vcnkgc2NhbGFycy5cbiAgICBcImhvc3QtdGFibGUtdHlwZS1vZlwiOiAodGgsIHJldFB0cikgPT4ge1xuICAgICAgY29uc3QgYnl0ZXMgPSB0Lmhvc3RUYWJsZVR5cGVPZih0aCk7XG4gICAgICBjb25zdCBzcmMgPSBieXRlcyBpbnN0YW5jZW9mIFVpbnQ4QXJyYXkgPyBieXRlcyA6IG5ldyBVaW50OEFycmF5KGJ5dGVzID8/IDApO1xuICAgICAgY29uc3QgcHRyID0gbWVtLmNvcHlJbnRvR3Vlc3Qoc3JjLCAxKTtcbiAgICAgIGNvbnN0IGR2ID0gbWVtLnZpZXcoKTtcbiAgICAgIGR2LnNldFVpbnQzMihyZXRQdHIsIHB0ciwgdHJ1ZSk7XG4gICAgICBkdi5zZXRVaW50MzIocmV0UHRyICsgNCwgc3JjLmxlbmd0aCwgdHJ1ZSk7XG4gICAgfSxcbiAgICBcImhvc3QtdGFibGUtc2l6ZVwiOiAodGgpID0+IHQuaG9zdFRhYmxlU2l6ZSh0aCkgPj4+IDAsXG4gICAgXCJob3N0LXRhYmxlLWdyb3dcIjogKHRoLCBkZWx0YSwgaW5pdFRhZywgaW5pdExvLCBpbml0SGksIHJldFB0cikgPT4ge1xuICAgICAgd3JpdGVSZXN1bHRVNjQobWVtLCByZXRQdHIsICgpID0+IEJpZ0ludCh0Lmhvc3RUYWJsZUdyb3codGgsIGRlbHRhLCBpbml0VGFnLCBpbml0TG8sIGluaXRIaSkpKTtcbiAgICB9LFxuICAgIFwiaG9zdC10YWJsZS1nZXRcIjogKHRoLCBpbmRleCwgcmV0UHRyKSA9PiB7XG4gICAgICB3cml0ZVJlc3VsdExpc3RVOChtZW0sIHJldFB0ciwgKCkgPT4gdC5ob3N0VGFibGVHZXQodGgsIGluZGV4KSk7XG4gICAgfSxcbiAgICBcImhvc3QtdGFibGUtc2V0XCI6ICh0aCwgaW5kZXgsIHZhbFRhZywgdmFsTG8sIHZhbEhpLCByZXRQdHIpID0+IHtcbiAgICAgIHdyaXRlUmVzdWx0VW5pdChtZW0sIHJldFB0ciwgKCkgPT4gdC5ob3N0VGFibGVTZXQodGgsIGluZGV4LCB2YWxUYWcsIHZhbExvLCB2YWxIaSkpO1xuICAgIH0sXG4gICAgXCJob3N0LWdsb2JhbC10eXBlLW9mXCI6IChnaCkgPT4gdC5ob3N0R2xvYmFsVHlwZU9mKGdoKSxcbiAgICBcImhvc3QtZ2xvYmFsLWdldFwiOiAoZ2gsIHJldFB0cikgPT4ge1xuICAgICAgY29uc3QgYnl0ZXMgPSB0Lmhvc3RHbG9iYWxHZXQoZ2gpO1xuICAgICAgY29uc3Qgc3JjID0gYnl0ZXMgaW5zdGFuY2VvZiBVaW50OEFycmF5ID8gYnl0ZXMgOiBuZXcgVWludDhBcnJheShieXRlcyA/PyAwKTtcbiAgICAgIGNvbnN0IHB0ciA9IG1lbS5jb3B5SW50b0d1ZXN0KHNyYywgMSk7XG4gICAgICBjb25zdCBkdiA9IG1lbS52aWV3KCk7XG4gICAgICBkdi5zZXRVaW50MzIocmV0UHRyLCBwdHIsIHRydWUpO1xuICAgICAgZHYuc2V0VWludDMyKHJldFB0ciArIDQsIHNyYy5sZW5ndGgsIHRydWUpO1xuICAgIH0sXG4gICAgXCJob3N0LWdsb2JhbC1zZXRcIjogKGdoLCB2YWxUYWcsIHZhbExvLCB2YWxIaSwgcmV0UHRyKSA9PiB7XG4gICAgICB3cml0ZVJlc3VsdFVuaXQobWVtLCByZXRQdHIsICgpID0+IHQuaG9zdEdsb2JhbFNldChnaCwgdmFsVGFnLCB2YWxMbywgdmFsSGkpKTtcbiAgICB9LFxuICAgIC8vIFJlbGVhc2UgcHJpbWl0aXZlcyBcdTIwMTQgZWFjaCByZXR1cm5zIHJlc3VsdDxfLCBlcnJvcj4gKDIwQikuXG4gICAgXCJob3N0LXJlbGVhc2UtbW9kdWxlXCI6IChoLCByZXRQdHIpID0+IHdyaXRlUmVzdWx0VW5pdChtZW0sIHJldFB0ciwgKCkgPT4gdC5ob3N0UmVsZWFzZU1vZHVsZShoKSksXG4gICAgXCJob3N0LXJlbGVhc2UtaW5zdGFuY2VcIjogKGgsIHJldFB0cikgPT4gd3JpdGVSZXN1bHRVbml0KG1lbSwgcmV0UHRyLCAoKSA9PiB0Lmhvc3RSZWxlYXNlSW5zdGFuY2UoaCkpLFxuICAgIFwiaG9zdC1yZWxlYXNlLWZ1bmNcIjogKGgsIHJldFB0cikgPT4gd3JpdGVSZXN1bHRVbml0KG1lbSwgcmV0UHRyLCAoKSA9PiB0Lmhvc3RSZWxlYXNlRnVuYyhoKSksXG4gICAgXCJob3N0LXJlbGVhc2UtbWVtb3J5XCI6IChoLCByZXRQdHIpID0+IHdyaXRlUmVzdWx0VW5pdChtZW0sIHJldFB0ciwgKCkgPT4gdC5ob3N0UmVsZWFzZU1lbW9yeShoKSksXG4gICAgXCJob3N0LXJlbGVhc2UtdGFibGVcIjogKGgsIHJldFB0cikgPT4gd3JpdGVSZXN1bHRVbml0KG1lbSwgcmV0UHRyLCAoKSA9PiB0Lmhvc3RSZWxlYXNlVGFibGUoaCkpLFxuICAgIFwiaG9zdC1yZWxlYXNlLWdsb2JhbFwiOiAoaCwgcmV0UHRyKSA9PiB3cml0ZVJlc3VsdFVuaXQobWVtLCByZXRQdHIsICgpID0+IHQuaG9zdFJlbGVhc2VHbG9iYWwoaCkpLFxuICB9O1xuXG4gIC8vIC0tLS0tLS0tLSB3YXNtb3M6aG9zdC9lbWJlZGRlci1jYWxsYmFja3NAMC4xLjAgLS0tLS0tLS1cbiAgY29uc3QgZW1iZWRkZXJDYWxsYmFja3MgPSB7XG4gICAgLy8gaG9zdC1jYWxsOiBmdW5jKHByb3ZpZGVyOiB1MzIsIGZ1bmM6IHUzMiwgYXJnczogbGlzdDx1OD4pXG4gICAgLy8gICAtPiByZXN1bHQ8bGlzdDx1OD4sIHN0cmluZz5cbiAgICAvLyB3aXJlOiAoaTMyIHByb3ZpZGVyLCBpMzIgZnVuYywgaTMyIGFyZ3NfcHRyLCBpMzIgYXJnc19sZW4sIGkzMiByZXRfcHRyKSBcdTIwMTQgMTJCIHJldFxuICAgIFwiaG9zdC1jYWxsXCI6IChwcm92aWRlckhhbmRsZSwgZnVuY0lkeCwgYXJnc1B0ciwgYXJnc0xlbiwgcmV0UHRyKSA9PiB7XG4gICAgICB3cml0ZVJlc3VsdExpc3RVOE9yU3RyaW5nKG1lbSwgcmV0UHRyLCAoKSA9PiB7XG4gICAgICAgIGNvbnN0IGFyZ0J5dGVzID0gbWVtLnJlYWRCeXRlcyhhcmdzUHRyLCBhcmdzTGVuID4+PiAwKTtcbiAgICAgICAgcmV0dXJuIGNiLmhvc3RDYWxsKHByb3ZpZGVySGFuZGxlID4+PiAwLCBmdW5jSWR4ID4+PiAwLCBhcmdCeXRlcyk7XG4gICAgICB9KTtcbiAgICB9LFxuICB9O1xuXG4gIC8vIEZpbHRlciB0byBvbmx5IHRoZSBpbXBvcnRzIHRoZSBtb2R1bGUgYWN0dWFsbHkgZGVjbGFyZXMgc28gd2VcbiAgLy8gZG9uJ3Qgc2hpcCBkZWFkIGJpbmRpbmdzLlxuICBmdW5jdGlvbiBwaWNrRGVjbGFyZWQobW9kdWxlTmFtZSwgdGFibGUpIHtcbiAgICBjb25zdCBkZWNsYXJlZCA9IG5lZWQuZ2V0KG1vZHVsZU5hbWUpO1xuICAgIGlmICghZGVjbGFyZWQpIHJldHVybiB7fTtcbiAgICBjb25zdCBvdXQgPSB7fTtcbiAgICBmb3IgKGNvbnN0IGtleSBvZiBkZWNsYXJlZCkge1xuICAgICAgaWYgKCEoa2V5IGluIHRhYmxlKSkge1xuICAgICAgICB0aHJvdyBuZXcgRXJyb3IoXG4gICAgICAgICAgYHdhc21jbS1ydW50aW1lLWd1ZXN0LWxvYWRlcjogbW9kdWxlIGRlY2xhcmVzICR7bW9kdWxlTmFtZX06OiR7a2V5fSBgICtcbiAgICAgICAgICAgIFwid2hpY2ggaXMgbm90IGltcGxlbWVudGVkIGJ5IHRyYW5zcG9ydC9lbWJlZGRlci1jYWxsYmFja3MgYmluZGluZ3NcIixcbiAgICAgICAgKTtcbiAgICAgIH1cbiAgICAgIG91dFtrZXldID0gdGFibGVba2V5XTtcbiAgICB9XG4gICAgcmV0dXJuIG91dDtcbiAgfVxuXG4gIGNvbnN0IGltcG9ydHNPYmplY3QgPSB7XG4gICAgXCJ3YXNtb3M6aG9zdC90cmFuc3BvcnRAMC4xLjBcIjogcGlja0RlY2xhcmVkKFwid2FzbW9zOmhvc3QvdHJhbnNwb3J0QDAuMS4wXCIsIHRyYW5zcG9ydCksXG4gICAgXCJ3YXNtb3M6aG9zdC9lbWJlZGRlci1jYWxsYmFja3NAMC4xLjBcIjogcGlja0RlY2xhcmVkKFxuICAgICAgXCJ3YXNtb3M6aG9zdC9lbWJlZGRlci1jYWxsYmFja3NAMC4xLjBcIixcbiAgICAgIGVtYmVkZGVyQ2FsbGJhY2tzLFxuICAgICksXG4gICAgLy8gd2l0LWJpbmRnZW4gcmVzb3VyY2UtbGlmZWN5Y2xlIHN0dWJzIGZvciB0aGUgZ3Vlc3QncyBleHBvcnRlZFxuICAgIC8vIFdJVCByZXNvdXJjZXMgKGhvc3QtcHJvdmlkZXIsIHJ1bnRpbWUtaW5zdGFuY2UpLiBOZXZlciBpbnZva2VkXG4gICAgLy8gb24gdGhlIHJhdy1DLUFCSSBwYXRoIHRoaXMgbG9hZGVyIGRyaXZlcywgYnV0IHRoZXkgbXVzdCBsaW5rLlxuICAgIFwiW2V4cG9ydF13YXNtb3M6aG9zdC9lbWJlZGRlci1hcGlAMC4xLjBcIjoge1xuICAgICAgXCJbcmVzb3VyY2UtbmV3XWhvc3QtcHJvdmlkZXJcIjogKHJlcCkgPT4gaG9zdFByb3ZpZGVyVGFibGUubmV3SGFuZGxlKHJlcCA+Pj4gMCksXG4gICAgICBcIltyZXNvdXJjZS1kcm9wXWhvc3QtcHJvdmlkZXJcIjogKGhhbmRsZSkgPT4gaG9zdFByb3ZpZGVyVGFibGUuZHJvcChoYW5kbGUgPj4+IDApLFxuICAgICAgXCJbcmVzb3VyY2UtbmV3XXJ1bnRpbWUtaW5zdGFuY2VcIjogKHJlcCkgPT4gcnVudGltZUluc3RhbmNlVGFibGUubmV3SGFuZGxlKHJlcCA+Pj4gMCksXG4gICAgICBcIltyZXNvdXJjZS1kcm9wXXJ1bnRpbWUtaW5zdGFuY2VcIjogKGhhbmRsZSkgPT4gcnVudGltZUluc3RhbmNlVGFibGUuZHJvcChoYW5kbGUgPj4+IDApLFxuICAgIH0sXG4gIH07XG5cbiAgY29uc3QgaW5zdGFuY2UgPSBuZXcgV2ViQXNzZW1ibHkuSW5zdGFuY2UobW9kdWxlLCBpbXBvcnRzT2JqZWN0KTtcbiAgY29uc3QgZXggPSBpbnN0YW5jZS5leHBvcnRzO1xuICBjb25zdCBtZW1vcnkgPSBleC5tZW1vcnk7XG4gIGlmICghKG1lbW9yeSBpbnN0YW5jZW9mIFdlYkFzc2VtYmx5Lk1lbW9yeSkpIHtcbiAgICB0aHJvdyBuZXcgRXJyb3IoXCJ3YXNtY20tcnVudGltZS1ndWVzdC1sb2FkZXI6IGd1ZXN0IGRpZCBub3QgZXhwb3J0IGBtZW1vcnlgXCIpO1xuICB9XG4gIGNvbnN0IHJlYWxsb2MgPSBleC5jYWJpX3JlYWxsb2M7XG4gIGlmICh0eXBlb2YgcmVhbGxvYyAhPT0gXCJmdW5jdGlvblwiKSB7XG4gICAgdGhyb3cgbmV3IEVycm9yKFwid2FzbWNtLXJ1bnRpbWUtZ3Vlc3QtbG9hZGVyOiBndWVzdCBkaWQgbm90IGV4cG9ydCBgY2FiaV9yZWFsbG9jYFwiKTtcbiAgfVxuICBtZW0gPSBuZXcgR3Vlc3RNZW1vcnkobWVtb3J5LCByZWFsbG9jKTtcblxuICBjb25zdCBkaXNwYXRjaEhvc3RGdW5jID0gdHlwZW9mIGV4Lndhc21jbV9kaXNwYXRjaF9ob3N0X2Z1bmMgPT09IFwiZnVuY3Rpb25cIlxuICAgID8gZXgud2FzbWNtX2Rpc3BhdGNoX2hvc3RfZnVuY1xuICAgIDogbnVsbDtcbiAgdC5zZXRHdWVzdE1lbW9yeShtZW1vcnksIHJlYWxsb2MsIGRpc3BhdGNoSG9zdEZ1bmMpO1xuXG4gIC8vIElmIHRoZSBndWVzdCBwdWJsaXNoZXMgdGhlIENNLW5hdGl2ZSBkaXNwYXRjaC1ob3N0LWNhbGxiYWNrIFdJVFxuICAvLyBleHBvcnQgKFRhc2sgNjFCKSwgd2lyZSBpdCBpbnRvIHRoZSB0cmFuc3BvcnQgdHJhbXBvbGluZSBzb1xuICAvLyBjcmVhdGUtaG9zdC1mdW5jIHJvdXRlcyB0aHJvdWdoIHRoZSBzYW5jdGlvbmVkIENNIGNoYW5uZWwgcmF0aGVyXG4gIC8vIHRoYW4gdGhlIHJhdy1leHRlcm4gZmFsbGJhY2suIFNhbWUgc2hhcGUgYXMgdGhlIEpWTS9SdXN0IGhvc3RzLlxuICAvL1xuICAvLyB3aXQtYmluZGdlbiAwLjM2IGNvcmUtd2FzbSBzaWduYXR1cmUgZm9yXG4gIC8vICAgYGRpc3BhdGNoLWhvc3QtY2FsbGJhY2soY2FsbGJhY2tfaWQ6IHU2NCwgYXJncy1mcmFtZTogbGlzdDx1OD4pXG4gIC8vICAgICAtPiByZXN1bHQ8bGlzdDx1OD4sIGVycm9yPmBcbiAgLy8gaXMgYChwYXJhbSBpNjQgaTMyIGkzMikgKHJlc3VsdCBpMzIpYCBcdTIwMTQgdGhlIHJldHVybmVkIGkzMiBpcyB0aGVcbiAgLy8gcG9pbnRlciB0byBhIHdpdC1iaW5kZ2VuLW1hbmFnZWQgcmV0IGFyZWEgbGFpZCBvdXQgYXMgdGhlIFdJVFxuICAvLyBgcmVzdWx0PGxpc3Q8dTg+LCBlcnJvcj5gIHZhcmlhbnQuIFBvc3QtcmVhZCB3ZSBpbnZva2UgdGhlXG4gIC8vIGBjYWJpX3Bvc3RfKmAgZXhwb3J0IHRvIHJlbGVhc2UgdGhhdCBhcmVhIChzYW1lIGRpc2NpcGxpbmUgdGhlXG4gIC8vIEpWTS9SdXN0IGhvc3RzIHVzZSkuXG4gIC8vXG4gIC8vIExheW91dCBhdCB0aGUgcmV0dXJuZWQgcmV0X3B0cjpcbiAgLy8gICBkaXNjIEAgMCAgICAgICAgKHUzMiwgMD1vaywgMT1lcnIpXG4gIC8vICAgcGF5bG9hZCBAIDQgICAgIChtYXgoc2l6ZShsaXN0PHU4Pik9OCwgc2l6ZShlcnJvcik9MTIpID0gMTIgYnl0ZXMpXG4gIC8vICAgICBvazogIGxpc3QgcHRyIEAgNCwgbGlzdCBsZW4gQCA4XG4gIC8vICAgICBlcnI6IGNvZGUgKGVudW0sIHU4K3BhZDQpIEAgNCwgbXNnIHB0ciBAIDgsIG1zZyBsZW4gQCAxMlxuICAvLyBUb3RhbCA9IDE2IGJ5dGVzLlxuICBjb25zdCBkaXNwYXRjaENhbGxiYWNrTmFtZSA9XG4gICAgXCJ3YXNtb3M6aG9zdC9lbWJlZGRlci1hcGlAMC4xLjAjZGlzcGF0Y2gtaG9zdC1jYWxsYmFja1wiO1xuICBjb25zdCBkaXNwYXRjaENhbGxiYWNrUG9zdE5hbWUgPVxuICAgIFwiY2FiaV9wb3N0X3dhc21vczpob3N0L2VtYmVkZGVyLWFwaUAwLjEuMCNkaXNwYXRjaC1ob3N0LWNhbGxiYWNrXCI7XG4gIGlmICh0eXBlb2YgZXhbZGlzcGF0Y2hDYWxsYmFja05hbWVdID09PSBcImZ1bmN0aW9uXCIpIHtcbiAgICBjb25zdCByYXdGbiA9IGV4W2Rpc3BhdGNoQ2FsbGJhY2tOYW1lXTtcbiAgICBjb25zdCBwb3N0Rm4gPSB0eXBlb2YgZXhbZGlzcGF0Y2hDYWxsYmFja1Bvc3ROYW1lXSA9PT0gXCJmdW5jdGlvblwiXG4gICAgICA/IGV4W2Rpc3BhdGNoQ2FsbGJhY2tQb3N0TmFtZV1cbiAgICAgIDogbnVsbDtcbiAgICB0LnJlZ2lzdGVyRGlzcGF0Y2hIb3N0Q2FsbGJhY2soKGNhbGxiYWNrSWQsIGFyZ3NGcmFtZSkgPT4ge1xuICAgICAgY29uc3QgYXJnc1B0ciA9IGFyZ3NGcmFtZS5sZW5ndGggPT09IDBcbiAgICAgICAgPyAwXG4gICAgICAgIDogbWVtLmNvcHlJbnRvR3Vlc3QoYXJnc0ZyYW1lLCA0KTtcbiAgICAgIGNvbnN0IHJldFB0ciA9IHJhd0ZuKFxuICAgICAgICBCaWdJbnQuYXNVaW50Tig2NCwgY2FsbGJhY2tJZCksXG4gICAgICAgIGFyZ3NQdHIsXG4gICAgICAgIGFyZ3NGcmFtZS5sZW5ndGgsXG4gICAgICApID4+PiAwO1xuICAgICAgdHJ5IHtcbiAgICAgICAgY29uc3QgZHYgPSBuZXcgRGF0YVZpZXcobWVtb3J5LmJ1ZmZlcik7XG4gICAgICAgIGNvbnN0IGRpc2MgPSBkdi5nZXRVaW50MzIocmV0UHRyLCB0cnVlKTtcbiAgICAgICAgaWYgKGRpc2MgPT09IDApIHtcbiAgICAgICAgICBjb25zdCBsaXN0UHRyID0gZHYuZ2V0VWludDMyKHJldFB0ciArIDQsIHRydWUpO1xuICAgICAgICAgIGNvbnN0IGxpc3RMZW4gPSBkdi5nZXRVaW50MzIocmV0UHRyICsgOCwgdHJ1ZSk7XG4gICAgICAgICAgcmV0dXJuIG5ldyBVaW50OEFycmF5KG1lbW9yeS5idWZmZXIsIGxpc3RQdHIsIGxpc3RMZW4pLnNsaWNlKCk7XG4gICAgICAgIH1cbiAgICAgICAgLy8gZXJyIGJyYW5jaCBcdTIwMTQgZXJyb3IgcmVjb3JkIHN0YXJ0cyBhdCByZXRQdHIrNCB3aXRoIChjb2RlLCBtc2cpLlxuICAgICAgICAvLyBgY29kZWAgaXMgYW4gZW51bSBsb3dlcmVkIGFzIHU4IHdpdGggMy1ieXRlIHBhZDsgc3RyaW5nIGF0ICs4LysxMi5cbiAgICAgICAgY29uc3QgY29kZUlkeCA9IGR2LmdldFVpbnQ4KHJldFB0ciArIDQpO1xuICAgICAgICBjb25zdCBtc2dQdHIgPSBkdi5nZXRVaW50MzIocmV0UHRyICsgOCwgdHJ1ZSk7XG4gICAgICAgIGNvbnN0IG1zZ0xlbiA9IGR2LmdldFVpbnQzMihyZXRQdHIgKyAxMiwgdHJ1ZSk7XG4gICAgICAgIGNvbnN0IG1lc3NhZ2UgPSBtc2dMZW4gPT09IDBcbiAgICAgICAgICA/IFwiXCJcbiAgICAgICAgICA6IG5ldyBUZXh0RGVjb2RlcihcInV0Zi04XCIpLmRlY29kZShcbiAgICAgICAgICAgICAgbmV3IFVpbnQ4QXJyYXkobWVtb3J5LmJ1ZmZlciwgbXNnUHRyLCBtc2dMZW4pLFxuICAgICAgICAgICAgKTtcbiAgICAgICAgY29uc3Qgd3JhcHBlZCA9IG5ldyBFcnJvcihtZXNzYWdlIHx8IGBkaXNwYXRjaC1ob3N0LWNhbGxiYWNrIGNvZGU9JHtjb2RlSWR4fWApO1xuICAgICAgICB3cmFwcGVkLnBheWxvYWQgPSB7IGNvZGU6IGBlbnVtIyR7Y29kZUlkeH1gLCBtZXNzYWdlIH07XG4gICAgICAgIHRocm93IHdyYXBwZWQ7XG4gICAgICB9IGZpbmFsbHkge1xuICAgICAgICBpZiAocG9zdEZuICYmIHJldFB0ciAhPT0gMCkgcG9zdEZuKHJldFB0cik7XG4gICAgICB9XG4gICAgfSk7XG4gIH1cblxuICByZXR1cm4ge1xuICAgIG1vZHVsZSxcbiAgICBpbnN0YW5jZSxcbiAgICBtZW1vcnksXG4gICAgZXgsXG4gICAgZHJpdmVyOiBuZXcgUnVudGltZUd1ZXN0RHJpdmVyKGV4LCBtZW0pLFxuICB9O1xufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gUmF3LUMtQUJJIGRyaXZlci5cbi8vXG4vLyBTYW1lIHNoYXBlIGFzIFdhc21jbVJ1bnRpbWVHdWVzdExvYWRlci5qYXZhJ3MgcHVibGljIG1ldGhvZHNcbi8vIChwYXJzZUNvbXBvbmVudCAvIHJlZ2lzdGVySG9zdFByb3ZpZGVyIC8gaW5zdGFudGlhdGVXaXRoSW1wb3J0cyAvXG4vLyBjYWxsRXhwb3J0KSBhbmQgYGhvc3RzL3J1c3Qvc3JjL2xpYi5yc2AncyBlcXVpdmFsZW50LlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuZXhwb3J0IGNsYXNzIFJ1bnRpbWVHdWVzdEVycm9yIGV4dGVuZHMgRXJyb3Ige1xuICBjb25zdHJ1Y3RvcihzaXRlLCB0YWcsIG1lc3NhZ2UsIHRyYXBTdWJ0YWcgPSAwKSB7XG4gICAgc3VwZXIoYCR7c2l0ZX06IGd1ZXN0IGVyciB0YWc9JHt0YWd9IHRyYXA9JHt0cmFwU3VidGFnfSR7bWVzc2FnZSA/IGAgbXNnPSR7bWVzc2FnZX1gIDogXCJcIn1gKTtcbiAgICB0aGlzLm5hbWUgPSBcIlJ1bnRpbWVHdWVzdEVycm9yXCI7XG4gICAgdGhpcy5zaXRlID0gc2l0ZTtcbiAgICB0aGlzLnRhZyA9IHRhZztcbiAgICB0aGlzLnJhd01lc3NhZ2UgPSBtZXNzYWdlO1xuICAgIHRoaXMudHJhcFN1YnRhZyA9IHRyYXBTdWJ0YWc7XG4gIH1cbn1cblxuY2xhc3MgUnVudGltZUd1ZXN0RHJpdmVyIHtcbiAgY29uc3RydWN0b3IoZXgsIG1lbSkge1xuICAgIGNvbnN0IG5lZWQgPSBbXG4gICAgICBcIndhc21jbV9hbGxvY1wiLFxuICAgICAgXCJ3YXNtY21fZnJlZVwiLFxuICAgICAgXCJ3YXNtY21fcGFyc2VfdjJcIixcbiAgICAgIFwid2FzbWNtX3JlZ2lzdGVyX2hvc3RfcHJvdmlkZXJcIixcbiAgICAgIFwid2FzbWNtX2luc3RhbnRpYXRlX3dpdGhfaW1wb3J0c192MlwiLFxuICAgICAgXCJ3YXNtY21fY2FsbF9leHBvcnRfdjJcIixcbiAgICAgIFwibWVtb3J5XCIsXG4gICAgXTtcbiAgICBmb3IgKGNvbnN0IG4gb2YgbmVlZCkge1xuICAgICAgaWYgKHR5cGVvZiBleFtuXSA9PT0gXCJ1bmRlZmluZWRcIikge1xuICAgICAgICB0aHJvdyBuZXcgRXJyb3IoYFJ1bnRpbWVHdWVzdERyaXZlcjogZ3Vlc3QgbWlzc2luZyByYXcgZXhwb3J0ICR7bn1gKTtcbiAgICAgIH1cbiAgICB9XG4gICAgdGhpcy5leCA9IGV4O1xuICAgIHRoaXMubWVtID0gbWVtO1xuICB9XG5cbiAgYWxsb2Moc2l6ZSwgYWxpZ24gPSA0KSB7XG4gICAgaWYgKHNpemUgPT09IDApIHJldHVybiAwO1xuICAgIHJldHVybiB0aGlzLmV4Lndhc21jbV9hbGxvYyhzaXplID4+PiAwLCBhbGlnbiA+Pj4gMCkgPj4+IDA7XG4gIH1cbiAgZnJlZShwdHIsIHNpemUpIHtcbiAgICBpZiAocHRyID09PSAwIHx8IHNpemUgPT09IDApIHJldHVybjtcbiAgICB0aGlzLmV4Lndhc21jbV9mcmVlKHB0ciA+Pj4gMCwgc2l6ZSA+Pj4gMCk7XG4gIH1cblxuICAjY2hlY2tFcnIoZXJyUHRyLCBzaXRlKSB7XG4gICAgY29uc3QgZHYgPSBuZXcgRGF0YVZpZXcodGhpcy5tZW0ubWVtb3J5LmJ1ZmZlcik7XG4gICAgY29uc3QgdGFnID0gZHYuZ2V0VWludDMyKGVyclB0ciwgdHJ1ZSk7XG4gICAgaWYgKHRhZyA9PT0gSE9TVF9PSykgcmV0dXJuO1xuICAgIGNvbnN0IG1zZ0xlbiA9IGR2LmdldFVpbnQzMihlcnJQdHIgKyA0LCB0cnVlKTtcbiAgICBjb25zdCBtc2dQdHIgPSBkdi5nZXRVaW50MzIoZXJyUHRyICsgOCwgdHJ1ZSk7XG4gICAgY29uc3QgdHJhcFN1YiA9IGR2LmdldFVpbnQzMihlcnJQdHIgKyAxMiwgdHJ1ZSk7XG4gICAgbGV0IG1lc3NhZ2UgPSBcIlwiO1xuICAgIGlmIChtc2dMZW4gPiAwICYmIG1zZ1B0ciAhPT0gMCkge1xuICAgICAgbWVzc2FnZSA9IG5ldyBUZXh0RGVjb2RlcihcInV0Zi04XCIpLmRlY29kZShcbiAgICAgICAgbmV3IFVpbnQ4QXJyYXkodGhpcy5tZW0ubWVtb3J5LmJ1ZmZlciwgbXNnUHRyLCBtc2dMZW4pLFxuICAgICAgKTtcbiAgICAgIC8vIEd1ZXN0IGFsbG9jYXRlZCB0aGUgbWVzc2FnZSB2aWEgZGlzcGF0Y2ggc2NyYXRjaCBcdTIwMTQgZnJlZSBpdCBiYWNrLlxuICAgICAgdGhpcy5mcmVlKG1zZ1B0ciwgbXNnTGVuKTtcbiAgICB9XG4gICAgdGhyb3cgbmV3IFJ1bnRpbWVHdWVzdEVycm9yKHNpdGUsIHRhZywgbWVzc2FnZSwgdHJhcFN1Yik7XG4gIH1cblxuICBwYXJzZUNvbXBvbmVudChieXRlcykge1xuICAgIGNvbnN0IHNyYyA9IGJ5dGVzIGluc3RhbmNlb2YgVWludDhBcnJheSA/IGJ5dGVzIDogbmV3IFVpbnQ4QXJyYXkoYnl0ZXMpO1xuICAgIGNvbnN0IGJ5dGVzUHRyID0gdGhpcy5hbGxvYyhNYXRoLm1heChzcmMubGVuZ3RoLCAxKSwgMSk7XG4gICAgY29uc3QgZXJyUHRyID0gdGhpcy5hbGxvYygxNiwgNCk7XG4gICAgdHJ5IHtcbiAgICAgIG5ldyBVaW50OEFycmF5KHRoaXMubWVtLm1lbW9yeS5idWZmZXIsIGJ5dGVzUHRyLCBzcmMubGVuZ3RoKS5zZXQoc3JjKTtcbiAgICAgIG5ldyBVaW50OEFycmF5KHRoaXMubWVtLm1lbW9yeS5idWZmZXIsIGVyclB0ciwgMTYpLmZpbGwoMCk7XG4gICAgICBjb25zdCBoYW5kbGUgPSB0aGlzLmV4Lndhc21jbV9wYXJzZV92MihieXRlc1B0ciwgc3JjLmxlbmd0aCwgZXJyUHRyKSA+Pj4gMDtcbiAgICAgIGlmIChoYW5kbGUgPT09IDApIHRoaXMuI2NoZWNrRXJyKGVyclB0ciwgXCJ3YXNtY21fcGFyc2VfdjJcIik7XG4gICAgICByZXR1cm4gaGFuZGxlO1xuICAgIH0gZmluYWxseSB7XG4gICAgICB0aGlzLmZyZWUoZXJyUHRyLCAxNik7XG4gICAgICB0aGlzLmZyZWUoYnl0ZXNQdHIsIHNyYy5sZW5ndGgpO1xuICAgIH1cbiAgfVxuXG4gIHJlZ2lzdGVySG9zdFByb3ZpZGVyKGludGVyZmFjZU5hbWUsIG51bUZ1bmNzKSB7XG4gICAgY29uc3QgbmFtZUJ5dGVzID0gbmV3IFRleHRFbmNvZGVyKCkuZW5jb2RlKGludGVyZmFjZU5hbWUpO1xuICAgIGNvbnN0IG5hbWVQdHIgPSB0aGlzLmFsbG9jKE1hdGgubWF4KG5hbWVCeXRlcy5sZW5ndGgsIDEpLCAxKTtcbiAgICBjb25zdCBlcnJQdHIgPSB0aGlzLmFsbG9jKDE2LCA0KTtcbiAgICB0cnkge1xuICAgICAgbmV3IFVpbnQ4QXJyYXkodGhpcy5tZW0ubWVtb3J5LmJ1ZmZlciwgbmFtZVB0ciwgbmFtZUJ5dGVzLmxlbmd0aCkuc2V0KG5hbWVCeXRlcyk7XG4gICAgICBuZXcgVWludDhBcnJheSh0aGlzLm1lbS5tZW1vcnkuYnVmZmVyLCBlcnJQdHIsIDE2KS5maWxsKDApO1xuICAgICAgY29uc3QgaGFuZGxlID0gdGhpcy5leC53YXNtY21fcmVnaXN0ZXJfaG9zdF9wcm92aWRlcihcbiAgICAgICAgbmFtZVB0cixcbiAgICAgICAgbmFtZUJ5dGVzLmxlbmd0aCxcbiAgICAgICAgbnVtRnVuY3MgPj4+IDAsXG4gICAgICAgIGVyclB0cixcbiAgICAgICkgPj4+IDA7XG4gICAgICBpZiAoaGFuZGxlID09PSAwKSB0aGlzLiNjaGVja0VycihlcnJQdHIsIFwid2FzbWNtX3JlZ2lzdGVyX2hvc3RfcHJvdmlkZXJcIik7XG4gICAgICByZXR1cm4gaGFuZGxlO1xuICAgIH0gZmluYWxseSB7XG4gICAgICB0aGlzLmZyZWUoZXJyUHRyLCAxNik7XG4gICAgICB0aGlzLmZyZWUobmFtZVB0ciwgbmFtZUJ5dGVzLmxlbmd0aCk7XG4gICAgfVxuICB9XG5cbiAgLyoqXG4gICAqIERyaXZlIHdhc21jbV9pbnN0YW50aWF0ZV93aXRoX2ltcG9ydHNfdjIuXG4gICAqXG4gICAqIEBwYXJhbSB7bnVtYmVyfSBjb21wb25lbnRIYW5kbGVcbiAgICogQHBhcmFtIHtBcnJheTx7aW50ZXJmYWNlTmFtZTogc3RyaW5nLCBwcm92aWRlckhhbmRsZTogbnVtYmVyfT59IGltcG9ydHNcbiAgICovXG4gIGluc3RhbnRpYXRlV2l0aEltcG9ydHMoY29tcG9uZW50SGFuZGxlLCBpbXBvcnRzKSB7XG4gICAgaWYgKGltcG9ydHMubGVuZ3RoID09PSAwKSB7XG4gICAgICAvLyBGYXN0IHBhdGggXHUyMDE0IG5vIGltcG9ydHMgZnJhbWUgYWxsb2NhdGlvbi5cbiAgICAgIGNvbnN0IGVyclB0ciA9IHRoaXMuYWxsb2MoMTYsIDQpO1xuICAgICAgdHJ5IHtcbiAgICAgICAgbmV3IFVpbnQ4QXJyYXkodGhpcy5tZW0ubWVtb3J5LmJ1ZmZlciwgZXJyUHRyLCAxNikuZmlsbCgwKTtcbiAgICAgICAgY29uc3QgaCA9IHRoaXMuZXgud2FzbWNtX2luc3RhbnRpYXRlX3dpdGhfaW1wb3J0c192MihcbiAgICAgICAgICBjb21wb25lbnRIYW5kbGUgPj4+IDAsIDAsIDAsIGVyclB0cixcbiAgICAgICAgKSA+Pj4gMDtcbiAgICAgICAgaWYgKGggPT09IDApIHRoaXMuI2NoZWNrRXJyKGVyclB0ciwgXCJ3YXNtY21faW5zdGFudGlhdGVfd2l0aF9pbXBvcnRzX3YyXCIpO1xuICAgICAgICByZXR1cm4gaDtcbiAgICAgIH0gZmluYWxseSB7XG4gICAgICAgIHRoaXMuZnJlZShlcnJQdHIsIDE2KTtcbiAgICAgIH1cbiAgICB9XG4gICAgY29uc3QgbmFtZXNBbGxvY2F0ZWQgPSBbXTtcbiAgICAvLyBGcmFtZTogdTMyIGNvdW50IHwgeyB1MzIgbmFtZV9wdHIsIHUzMiBuYW1lX2xlbiwgdTMyIHByb3ZpZGVyX2hhbmRsZSB9ICogY291bnRcbiAgICBjb25zdCBmcmFtZUxlbiA9IDQgKyAxMiAqIGltcG9ydHMubGVuZ3RoO1xuICAgIGNvbnN0IGZyYW1lUHRyID0gdGhpcy5hbGxvYyhmcmFtZUxlbiwgNCk7XG4gICAgY29uc3QgZXJyUHRyID0gdGhpcy5hbGxvYygxNiwgNCk7XG4gICAgdHJ5IHtcbiAgICAgIGNvbnN0IGR2ID0gbmV3IERhdGFWaWV3KHRoaXMubWVtLm1lbW9yeS5idWZmZXIpO1xuICAgICAgZHYuc2V0VWludDMyKGZyYW1lUHRyLCBpbXBvcnRzLmxlbmd0aCwgdHJ1ZSk7XG4gICAgICBmb3IgKGxldCBpID0gMDsgaSA8IGltcG9ydHMubGVuZ3RoOyBpKyspIHtcbiAgICAgICAgY29uc3QgeyBpbnRlcmZhY2VOYW1lLCBwcm92aWRlckhhbmRsZSB9ID0gaW1wb3J0c1tpXTtcbiAgICAgICAgY29uc3QgbmFtZUJ5dGVzID0gbmV3IFRleHRFbmNvZGVyKCkuZW5jb2RlKGludGVyZmFjZU5hbWUpO1xuICAgICAgICBjb25zdCBucCA9IHRoaXMuYWxsb2MoTWF0aC5tYXgobmFtZUJ5dGVzLmxlbmd0aCwgMSksIDEpO1xuICAgICAgICBuYW1lc0FsbG9jYXRlZC5wdXNoKFtucCwgbmFtZUJ5dGVzLmxlbmd0aF0pO1xuICAgICAgICBuZXcgVWludDhBcnJheSh0aGlzLm1lbS5tZW1vcnkuYnVmZmVyLCBucCwgbmFtZUJ5dGVzLmxlbmd0aCkuc2V0KG5hbWVCeXRlcyk7XG4gICAgICAgIGNvbnN0IHJvd0Jhc2UgPSBmcmFtZVB0ciArIDQgKyBpICogMTI7XG4gICAgICAgIC8vIEZyZXNoIERhdGFWaWV3IGJlY2F1c2UgYWxsb2MgbWF5IGhhdmUgZ3Jvd24gbWVtb3J5LlxuICAgICAgICBjb25zdCBkdjIgPSBuZXcgRGF0YVZpZXcodGhpcy5tZW0ubWVtb3J5LmJ1ZmZlcik7XG4gICAgICAgIGR2Mi5zZXRVaW50MzIocm93QmFzZSwgbnAsIHRydWUpO1xuICAgICAgICBkdjIuc2V0VWludDMyKHJvd0Jhc2UgKyA0LCBuYW1lQnl0ZXMubGVuZ3RoLCB0cnVlKTtcbiAgICAgICAgZHYyLnNldFVpbnQzMihyb3dCYXNlICsgOCwgcHJvdmlkZXJIYW5kbGUgPj4+IDAsIHRydWUpO1xuICAgICAgfVxuICAgICAgbmV3IFVpbnQ4QXJyYXkodGhpcy5tZW0ubWVtb3J5LmJ1ZmZlciwgZXJyUHRyLCAxNikuZmlsbCgwKTtcbiAgICAgIGNvbnN0IGggPSB0aGlzLmV4Lndhc21jbV9pbnN0YW50aWF0ZV93aXRoX2ltcG9ydHNfdjIoXG4gICAgICAgIGNvbXBvbmVudEhhbmRsZSA+Pj4gMCxcbiAgICAgICAgZnJhbWVQdHIsXG4gICAgICAgIGZyYW1lTGVuLFxuICAgICAgICBlcnJQdHIsXG4gICAgICApID4+PiAwO1xuICAgICAgaWYgKGggPT09IDApIHRoaXMuI2NoZWNrRXJyKGVyclB0ciwgXCJ3YXNtY21faW5zdGFudGlhdGVfd2l0aF9pbXBvcnRzX3YyXCIpO1xuICAgICAgcmV0dXJuIGg7XG4gICAgfSBmaW5hbGx5IHtcbiAgICAgIHRoaXMuZnJlZShlcnJQdHIsIDE2KTtcbiAgICAgIGZvciAobGV0IGogPSBuYW1lc0FsbG9jYXRlZC5sZW5ndGggLSAxOyBqID49IDA7IGotLSkge1xuICAgICAgICBjb25zdCBbbnAsIG5sXSA9IG5hbWVzQWxsb2NhdGVkW2pdO1xuICAgICAgICB0aGlzLmZyZWUobnAsIG5sKTtcbiAgICAgIH1cbiAgICAgIHRoaXMuZnJlZShmcmFtZVB0ciwgZnJhbWVMZW4pO1xuICAgIH1cbiAgfVxuXG4gIC8qKlxuICAgKiBEcml2ZSB3YXNtY21fY2FsbF9leHBvcnRfdjIuXG4gICAqXG4gICAqIEByZXR1cm5zIHtVaW50OEFycmF5fSB0aGUgcmF3IHJlc3VsdCBmcmFtZSBieXRlcyAob3IgZW1wdHkpXG4gICAqL1xuICBjYWxsRXhwb3J0KGluc3RhbmNlSGFuZGxlLCBuYW1lLCBhcmdGcmFtZSkge1xuICAgIGNvbnN0IGFyZ3MgPSBhcmdGcmFtZSBpbnN0YW5jZW9mIFVpbnQ4QXJyYXkgPyBhcmdGcmFtZSA6IG5ldyBVaW50OEFycmF5KGFyZ0ZyYW1lID8/IDApO1xuICAgIGNvbnN0IG5hbWVCeXRlcyA9IG5ldyBUZXh0RW5jb2RlcigpLmVuY29kZShuYW1lKTtcbiAgICBjb25zdCBuYW1lUHRyID0gdGhpcy5hbGxvYyhNYXRoLm1heChuYW1lQnl0ZXMubGVuZ3RoLCAxKSwgMSk7XG4gICAgY29uc3QgYXJnc1B0ciA9IGFyZ3MubGVuZ3RoID4gMCA/IHRoaXMuYWxsb2MoYXJncy5sZW5ndGgsIDQpIDogMDtcbiAgICBjb25zdCBlcnJQdHIgPSB0aGlzLmFsbG9jKDE2LCA0KTtcbiAgICB0cnkge1xuICAgICAgbmV3IFVpbnQ4QXJyYXkodGhpcy5tZW0ubWVtb3J5LmJ1ZmZlciwgbmFtZVB0ciwgbmFtZUJ5dGVzLmxlbmd0aCkuc2V0KG5hbWVCeXRlcyk7XG4gICAgICBpZiAoYXJnc1B0ciAhPT0gMCkge1xuICAgICAgICBuZXcgVWludDhBcnJheSh0aGlzLm1lbS5tZW1vcnkuYnVmZmVyLCBhcmdzUHRyLCBhcmdzLmxlbmd0aCkuc2V0KGFyZ3MpO1xuICAgICAgfVxuICAgICAgbmV3IFVpbnQ4QXJyYXkodGhpcy5tZW0ubWVtb3J5LmJ1ZmZlciwgZXJyUHRyLCAxNikuZmlsbCgwKTtcbiAgICAgIGNvbnN0IHJlc3VsdFB0ciA9IHRoaXMuZXgud2FzbWNtX2NhbGxfZXhwb3J0X3YyKFxuICAgICAgICBpbnN0YW5jZUhhbmRsZSA+Pj4gMCxcbiAgICAgICAgbmFtZVB0cixcbiAgICAgICAgbmFtZUJ5dGVzLmxlbmd0aCxcbiAgICAgICAgYXJnc1B0cixcbiAgICAgICAgYXJncy5sZW5ndGgsXG4gICAgICAgIGVyclB0cixcbiAgICAgICkgPj4+IDA7XG4gICAgICAvLyBFdmVuIG9uIHplcm8gcmVzdWx0UHRyLCBjaGVjayB0aGUgZXJyIHNsb3QgXHUyMDE0IHRoZSBndWVzdCdzXG4gICAgICAvLyBjb2RlYyByZXR1cm5zIDAgZm9yIGEgZ2VudWluZWx5LWVtcHR5IHJlc3VsdCBmcmFtZS5cbiAgICAgIHRoaXMuI2NoZWNrRXJyKGVyclB0ciwgXCJ3YXNtY21fY2FsbF9leHBvcnRfdjJcIik7XG4gICAgICBpZiAocmVzdWx0UHRyID09PSAwKSByZXR1cm4gbmV3IFVpbnQ4QXJyYXkoMCk7XG4gICAgICBjb25zdCBkdiA9IG5ldyBEYXRhVmlldyh0aGlzLm1lbS5tZW1vcnkuYnVmZmVyKTtcbiAgICAgIGNvbnN0IHRvdGFsQnl0ZXMgPSBkdi5nZXRVaW50MzIocmVzdWx0UHRyLCB0cnVlKTtcbiAgICAgIGNvbnN0IG91dCA9IG5ldyBVaW50OEFycmF5KHRoaXMubWVtLm1lbW9yeS5idWZmZXIsIHJlc3VsdFB0ciwgdG90YWxCeXRlcykuc2xpY2UoKTtcbiAgICAgIHRoaXMuZnJlZShyZXN1bHRQdHIsIHRvdGFsQnl0ZXMpO1xuICAgICAgcmV0dXJuIG91dDtcbiAgICB9IGZpbmFsbHkge1xuICAgICAgdGhpcy5mcmVlKGVyclB0ciwgMTYpO1xuICAgICAgaWYgKGFyZ3NQdHIgIT09IDApIHRoaXMuZnJlZShhcmdzUHRyLCBhcmdzLmxlbmd0aCk7XG4gICAgICB0aGlzLmZyZWUobmFtZVB0ciwgbmFtZUJ5dGVzLmxlbmd0aCk7XG4gICAgfVxuICB9XG59XG4iLCAiLy8gTm9kZS1sYW5lIGltcGxlbWVudGF0aW9uIG9mIGB3YXNtb3M6aG9zdC90cmFuc3BvcnRAMC4xLjBgIChBRFItMDEwXG4vLyBQaGFzZSAyQSkuIFJlYWwgYm9kaWVzIGZvciB0aGUgNDAgcHJpbWl0aXZlcywgYmFja2VkIGJ5IE5vZGUnc1xuLy8gYnVpbHQtaW4gYFdlYkFzc2VtYmx5LipgIEFQSS4gUGFyYWxsZWxzXG4vLyBgfi9naXQvd2FzbS1jbS9ob3N0cy9ydXN0L3NyYy9wcmltaXRpdmVzLnJzYCAod2FzbXRpbWUgbGFuZSwgVGFzayA1Milcbi8vIGFuZCBgV2FzbWNtUnVudGltZUd1ZXN0TG9hZGVyLmphdmFgIChFbmRpdmUvSlZNIGxhbmUsIFRhc2sgNTApLlxuLy9cbi8vICMgQ29uc3VtZXIgY29udHJhY3QgKHJhdyBjb3JlLVdhc20pXG4vL1xuLy8gVGhlIE5vZGUgbG9hZGVyIGluIGB3YXNtY20tcnVudGltZS1ndWVzdC1sb2FkZXIubWpzYCBsb2FkcyB0aGUgUkFXXG4vLyBgd2FzbWNtX3J1bnRpbWVfZ3Vlc3Qud2FzbWAgY29yZSBtb2R1bGUgKG5vdCB0aGUgY29tcG9uZW50aXplZFxuLy8gYmxvYikgdmlhIE5vZGUncyBidWlsdC1pbiBgV2ViQXNzZW1ibHkuaW5zdGFudGlhdGVgLiBFYWNoIGZ1bmN0aW9uXG4vLyBleHBvcnRlZCBmcm9tIHRoaXMgbW9kdWxlIG9wZXJhdGVzIG9uICpKUy1uYXRpdmUqIGxpZnRlZCB2YWx1ZXNcbi8vIChgVWludDhBcnJheWAgZm9yIGBsaXN0PHU4PmAsIGBiaWdpbnRgIGZvciBgdTY0YCwgSlMgYHN0cmluZ2AgZm9yXG4vLyBgc3RyaW5nYCkuIFRoZSBsb2FkZXIgaXMgd2hhdCB3YWxrcyB0aGUgQ2Fub25pY2FsIEFCSSBvbiB0aGVcbi8vIGNvcmUtV2FzbSBib3VuZGFyeTogaXQgZGVjb2RlcyBlYWNoIGNvcmUgYChwdHIsIGxlbilgIHBhaXIgaW50byBhXG4vLyBgVWludDhBcnJheWAgYmVmb3JlIGNhbGxpbmcgaW4sIGFuZCBsb3dlcnMgb3VyIHJldHVybnMgLyB0aHJvd25cbi8vIGVycm9yIHJlY29yZHMgYmFjayBpbnRvIGd1ZXN0IG1lbW9yeSAodXNpbmcgYGNhYmlfcmVhbGxvY2ApIGFmdGVyLlxuLy9cbi8vIFRoaXMgaXMgdGhlIHNhbWUgc2hhcGUgYXMgYGhvc3RzL3J1c3Qvc3JjL3ByaW1pdGl2ZXMucnNgIGJpbmRpbmdcbi8vIGB3YXNtb3M6aG9zdC90cmFuc3BvcnRAMC4xLjA6Omhvc3QtKmAgdmlhIGB3YXNtdGltZTo6TGlua2VyOjpmdW5jX3dyYXBgXG4vLyBhbmQgdGhlIEpWTSBsYW5lJ3MgYFdhc21jbVJ1bnRpbWVHdWVzdExvYWRlci5idWlsZFRyYW5zcG9ydEltcG9ydEhhbmRsZXJzYC5cbi8vIGpjbyBpcyBub3QgdXNlZCBcdTIwMTQgamNvIHNwZWNpYWxpc2VzIGEgY29tcG9uZW50IGludG8gYmVzcG9rZSBKUyBwZXJcbi8vIGNvbXBvbmVudCwgd2hpY2ggaXMgZXhhY3RseSB3aGF0IHdhc21jbS1ydW50aW1lLWd1ZXN0IHJlcGxhY2VzIG9uXG4vLyB0aGUgSlMgc2lkZS5cbi8vXG4vLyBFcnJvcnMgYXJlIHRocm93biBhcyBgeyB0YWcsIG1lc3NhZ2UsIHRyYXBTdWJ0YWcgfWAgcmVjb3JkczsgdGhlXG4vLyBsb2FkZXIgbG93ZXJzIHRoZW0gaW50byB0aGUgV0lUIGBlcnJvcmAgcmVjb3JkIHdpcmUgKGB1MzIgdGFnIHxcbi8vIHUzMiBtZXNzYWdlX3B0ciB8IHUzMiBtZXNzYWdlX2xlbiB8IHUzMiB0cmFwX3N1YnRhZ2ApLlxuLy9cbi8vICMgR3Vlc3QtbWVtb3J5IGFjY2Vzc1xuLy9cbi8vIFRoZSBsb2FkZXIgY2FsbHMgYHNldEd1ZXN0TWVtb3J5KG1lbW9yeSwgcmVhbGxvYywgZGlzcGF0Y2hIb3N0RnVuYylgXG4vLyBvbmNlIGF0IGF0dGFjaCB0aW1lIHNvIHRoaXMgbW9kdWxlIGNhbiBwZWVrL3Bva2UgZ3Vlc3QgbWVtb3J5IHdoZW5cbi8vIHRoZSBgaG9zdC1jcmVhdGUtaG9zdC1mdW5jYCB0cmFtcG9saW5lIG5lZWRzIHRvIHJvdXRlIGJhY2sgdGhyb3VnaFxuLy8gYHdhc21jbV9kaXNwYXRjaF9ob3N0X2Z1bmNgLiBBZnRlciBUYXNrLTYxQiB0aGUgQ00tbmF0aXZlXG4vLyBkaXNwYXRjaC1ob3N0LWNhbGxiYWNrIHBhdGggaXMgcHJlZmVycmVkIChyZWdpc3RlcmVkIHZpYVxuLy8gYHJlZ2lzdGVyRGlzcGF0Y2hIb3N0Q2FsbGJhY2tgKSBhbmQgdGhlIHJhdy1leHRlcm4gZmFsbGJhY2sgaXMgYVxuLy8gZGVmZW5jZS1pbi1kZXB0aCBwYXRoIG9ubHkuXG4vL1xuLy8gIyBIYW5kbGVzXG4vL1xuLy8gVGhlIHdpcmUgdHJlYXRzIGVhY2ggYCotaGFuZGxlYCBhcyBhbiBvcGFxdWUgYHU2NGAgKHN1cmZhY2VzIHRvIHVzXG4vLyBhcyBgYmlnaW50YCBcdTIwMTQgTm9kZSdzIFdlYkFzc2VtYmx5IG1hcHMgaTY0IHBhcmFtcy9yZXN1bHRzIHRvIGJpZ2ludFxuLy8gdW5kZXIgdGhlIHN0YW5kYXJkIGk2NC1pbnRlZ2VyLWNvbnZlcnNpb24gb3B0LWluKS4gV2UgYWxsb2NhdGVcbi8vIGhhbmRsZXMgYXMgYHNsb3QgKyAxYCAoc2tpcCB6ZXJvIFx1MjAxNCB6ZXJvIGlzIHRoZSBndWVzdC12aXNpYmxlXG4vLyBzZW50aW5lbCBmb3IgXCJubyBoYW5kbGVcIiBwZXIgYEhvc3RFcnJvcmApLiBFYWNoIGtpbmQgaGFzIGl0cyBvd25cbi8vIG1hcCAobW9kdWxlL2luc3RhbmNlL2Z1bmMvbWVtb3J5L3RhYmxlL2dsb2JhbCkuXG4vL1xuLy8gIyBFcnJvcnNcbi8vXG4vLyBFdmVyeSBmYWxsaWJsZSBwcmltaXRpdmUgdGhyb3dzIGB7IHRhZywgbWVzc2FnZSwgdHJhcFN1YnRhZyB9YC4gVGhlXG4vLyBudW1lcmljIHRhZ3MgbWlycm9yIGBIT1NUX0VSUl8qYCBmcm9tXG4vLyBgfi9naXQvd2FzbS1jbS9ob3N0cy9ydXN0L3NyYy9lcnJvcnMucnNgOiAxPW1hbGZvcm1lZCwgMj1pbnZhbGlkLFxuLy8gMz11bmxpbmthYmxlLCA0PXVuaW5zdGFudGlhYmxlLCA1PWNvbXBpbGUsIDY9dHJhcCwgNz11bnN1cHBvcnRlZCxcbi8vIDg9aW52YWxpZC1oYW5kbGUsIDk9aW8uIGB0cmFwU3VidGFnYCBpcyBvbmx5IG1lYW5pbmdmdWwgd2hlblxuLy8gYHRhZyA9PT0gNmAuXG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBFcnJvciBjb25zdGFudHMgKG1pcnJvciBlcnJvcnMucnMpLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuY29uc3QgSE9TVF9FUlJfTUFMRk9STUVEID0gMTtcbmNvbnN0IEhPU1RfRVJSX0lOVkFMSUQgPSAyO1xuY29uc3QgSE9TVF9FUlJfVU5MSU5LQUJMRSA9IDM7XG5jb25zdCBIT1NUX0VSUl9VTklOU1RBTlRJQUJMRSA9IDQ7XG5jb25zdCBIT1NUX0VSUl9DT01QSUxFID0gNTtcbmNvbnN0IEhPU1RfRVJSX1RSQVAgPSA2O1xuY29uc3QgSE9TVF9FUlJfVU5TVVBQT1JURUQgPSA3O1xuY29uc3QgSE9TVF9FUlJfSU5WQUxJRF9IQU5ETEUgPSA4O1xuY29uc3QgSE9TVF9FUlJfSU8gPSA5O1xuXG5jb25zdCBIT1NUX1RSQVBfT1RIRVIgPSAxMTtcblxuY29uc3QgSE9TVF9WVF9JMzIgPSAwO1xuY29uc3QgSE9TVF9WVF9JNjQgPSAxO1xuY29uc3QgSE9TVF9WVF9GMzIgPSAyO1xuY29uc3QgSE9TVF9WVF9GNjQgPSAzO1xuY29uc3QgSE9TVF9WVF9WMTI4ID0gNDtcbmNvbnN0IEhPU1RfVlRfRlVOQ1JFRiA9IDU7XG5jb25zdCBIT1NUX1ZUX0VYVEVSTlJFRiA9IDY7XG5cbi8vIEJpbmRpbmcta2luZCB0YWdzIGZyb20gYEhPU1RfRUJLXypgIGluXG4vLyBgY3JhdGVzL3dhc21jbS1ydW50aW1lLWd1ZXN0L3NyYy9ob3N0X2ltcG9ydHMucnNgLlxuY29uc3QgSE9TVF9FQktfQ09SRV9GVU5DID0gMTtcbmNvbnN0IEhPU1RfRUJLX01FTU9SWSA9IDI7XG5jb25zdCBIT1NUX0VCS19UQUJMRSA9IDM7XG5jb25zdCBIT1NUX0VCS19HTE9CQUwgPSA0O1xuXG4vLyBCaXRtYXNrIG1hdGNoaW5nIHdhc210aW1lICsgRW5kaXZlIGxhbmVzOiBtdWx0aS12YWx1ZSArIHJlZi10eXBlcyArXG4vLyBidWxrLW1lbW9yeSAoTm9kZSdzIFdlYkFzc2VtYmx5IGFsd2F5cyBzdXBwb3J0cyBhbGwgdGhyZWUpLlxuY29uc3QgRU5HSU5FX0NBUEFCSUxJVElFUyA9IDBiMTExbjtcblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIEhhbmRsZSB0YWJsZS5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG5cbi8qKlxuICogU2ltcGxlIHNsb3QgdGFibGUga2V5ZWQgYnkgYGJpZ2ludGAuIFNsb3QgMCBpcyByZXNlcnZlZCBhcyB0aGVcbiAqIFwibm8taGFuZGxlXCIgc2VudGluZWw7IHdlIHJldHVybiBgQmlnSW50KHNsb3QgKyAxKWAuIGByZWxlYXNlYCBkcm9wc1xuICogdGhlIGVudHJ5IGFuZCByZXVzZXMgdGhlIHNsb3Qgb24gdGhlIG5leHQgaW5zZXJ0LlxuICovXG5jbGFzcyBIYW5kbGVUYWJsZSB7XG4gICNzbG90cyA9IFtdO1xuICAjZnJlZSA9IFtdO1xuXG4gIGluc2VydCh2YWx1ZSkge1xuICAgIGlmICh0aGlzLiNmcmVlLmxlbmd0aCA+IDApIHtcbiAgICAgIGNvbnN0IGlkeCA9IHRoaXMuI2ZyZWUucG9wKCk7XG4gICAgICB0aGlzLiNzbG90c1tpZHhdID0gdmFsdWU7XG4gICAgICByZXR1cm4gQmlnSW50KGlkeCArIDEpO1xuICAgIH1cbiAgICBjb25zdCBpZHggPSB0aGlzLiNzbG90cy5sZW5ndGg7XG4gICAgdGhpcy4jc2xvdHMucHVzaCh2YWx1ZSk7XG4gICAgcmV0dXJuIEJpZ0ludChpZHggKyAxKTtcbiAgfVxuXG4gIGdldChoYW5kbGUpIHtcbiAgICBpZiAodHlwZW9mIGhhbmRsZSAhPT0gXCJiaWdpbnRcIiB8fCBoYW5kbGUgPD0gMG4pIHJldHVybiB1bmRlZmluZWQ7XG4gICAgY29uc3QgaWR4ID0gTnVtYmVyKGhhbmRsZSAtIDFuKTtcbiAgICBpZiAoaWR4IDwgMCB8fCBpZHggPj0gdGhpcy4jc2xvdHMubGVuZ3RoKSByZXR1cm4gdW5kZWZpbmVkO1xuICAgIGNvbnN0IHYgPSB0aGlzLiNzbG90c1tpZHhdO1xuICAgIHJldHVybiB2ID09PSB1bmRlZmluZWQgPyB1bmRlZmluZWQgOiB2O1xuICB9XG5cbiAgcmVsZWFzZShoYW5kbGUpIHtcbiAgICBpZiAodHlwZW9mIGhhbmRsZSAhPT0gXCJiaWdpbnRcIiB8fCBoYW5kbGUgPD0gMG4pIHJldHVybiBmYWxzZTtcbiAgICBjb25zdCBpZHggPSBOdW1iZXIoaGFuZGxlIC0gMW4pO1xuICAgIGlmIChpZHggPCAwIHx8IGlkeCA+PSB0aGlzLiNzbG90cy5sZW5ndGgpIHJldHVybiBmYWxzZTtcbiAgICBpZiAodGhpcy4jc2xvdHNbaWR4XSA9PT0gdW5kZWZpbmVkKSByZXR1cm4gZmFsc2U7XG4gICAgdGhpcy4jc2xvdHNbaWR4XSA9IHVuZGVmaW5lZDtcbiAgICB0aGlzLiNmcmVlLnB1c2goaWR4KTtcbiAgICByZXR1cm4gdHJ1ZTtcbiAgfVxufVxuXG5jb25zdCBtb2R1bGVzID0gbmV3IEhhbmRsZVRhYmxlKCk7XG5jb25zdCBpbnN0YW5jZXMgPSBuZXcgSGFuZGxlVGFibGUoKTtcbmNvbnN0IGZ1bmNzID0gbmV3IEhhbmRsZVRhYmxlKCk7XG5jb25zdCBtZW1vcmllcyA9IG5ldyBIYW5kbGVUYWJsZSgpO1xuY29uc3QgdGFibGVzID0gbmV3IEhhbmRsZVRhYmxlKCk7XG5jb25zdCBnbG9iYWxzID0gbmV3IEhhbmRsZVRhYmxlKCk7XG5cbi8qKlxuICogR3Vlc3Qtc2lkZSBoYW5kbGUgLT4gcmVnaXN0ZXJlZCBob3N0IGNhbGxiYWNrLiBQb3B1bGF0ZWQgYnlcbiAqIGBob3N0Q3JlYXRlSG9zdEZ1bmNgOyBjb25zdWx0ZWQgYnkgdGhlIEpTIHRyYW1wb2xpbmUgdGhhdCB0aGVcbiAqIHN5bnRoZXNpc2VkIGZ1bmMgbWludHMgZm9yIGBob3N0SW5zdGFudGlhdGVXaXRoSW1wb3J0c2AuIFRoZVxuICogZGlzcGF0Y2ggcmVhY2hlcyBiYWNrIGludG8gdGhlIHJ1bnRpbWUtZ3Vlc3QgdmlhXG4gKiBgd2FzbWNtX2Rpc3BhdGNoX2hvc3RfZnVuY2AgXHUyMDE0IHNlZSBgI2Rpc3BhdGNoVG9HdWVzdGAgYmVsb3cuXG4gKi9cbmNvbnN0IGZ1bmNSZWNzID0gbmV3IE1hcCgpOyAvLyBmdW5jSGFuZGxlIC0+IHsgY2FsbGJhY2tJZCwgcGFyYW1UYWdzLCByZXN1bHRUYWdzLCBuYW1lPywgaW5zdGFuY2VIYW5kbGU/LCBraW5kIH1cblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIEd1ZXN0LW1lbW9yeSB3aXJpbmcuXG4vL1xuLy8gVGhlIE5vZGUgbG9hZGVyIGluIGB3YXNtY20tcnVudGltZS1ndWVzdC1sb2FkZXIubWpzYCBvd25zIHRoZVxuLy8gcmF3IGBXZWJBc3NlbWJseS5pbnN0YW50aWF0ZWAgY2FsbCBhbmQgaGFuZHMgdXMgdGhlIHJlc3VsdGluZ1xuLy8gYG1lbW9yeWAgKyBgY2FiaV9yZWFsbG9jYCArIGB3YXNtY21fZGlzcGF0Y2hfaG9zdF9mdW5jYCBleHBvcnRzXG4vLyB2aWEgYHNldEd1ZXN0TWVtb3J5YC4gU2FtZSBzaGFwZSBhcyB0aGUgUnVzdCBgSG9zdFN0YXRlYCBzbG90XG4vLyBjYXB0dXJlZCBpbiBgaG9zdHMvcnVzdC9zcmMvcHJpbWl0aXZlcy5yczo6aW5zdGFudGlhdGVfcnVudGltZV9ndWVzdGBcbi8vIGFuZCB0aGUgSlZNIGxhbmUncyBgV2FzbWNtUnVudGltZUd1ZXN0TG9hZGVyLm1lbW9yeWAgZmllbGQuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG5sZXQgZ3Vlc3RNZW1vcnkgPSBudWxsO1xubGV0IGd1ZXN0UmVhbGxvYyA9IG51bGw7XG5sZXQgZ3Vlc3REaXNwYXRjaEhvc3RGdW5jID0gbnVsbDtcblxuLyoqXG4gKiBXaXJlIHRoZSBydW50aW1lLWd1ZXN0IGNvcmUtaW5zdGFuY2UgZXhwb3J0cyB0aGUgdHJhbnNwb3J0IGxhbmVcbiAqIG5lZWRzLiBDYWxsZWQgb25jZSBhdCBhdHRhY2ggdGltZSBmcm9tIHRoZSBsb2FkZXIuXG4gKlxuICogQHBhcmFtIHtXZWJBc3NlbWJseS5NZW1vcnl9IG1lbW9yeVxuICogQHBhcmFtIHsob2xkUHRyOm51bWJlciwgb2xkTGVuOm51bWJlciwgYWxpZ246bnVtYmVyLCBuZXdMZW46bnVtYmVyKT0+bnVtYmVyfSByZWFsbG9jXG4gKiBAcGFyYW0geygoY2JJZDogYmlnaW50LCBhcmdzUHRyOm51bWJlciwgYXJnc0xlbjpudW1iZXIsIG91dFB0cjpudW1iZXIsIG91dExlbjpudW1iZXIsIG91dEVycjpudW1iZXIpPT5udW1iZXIpfG51bGx9IGRpc3BhdGNoSG9zdEZ1bmNcbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIHNldEd1ZXN0TWVtb3J5KG1lbW9yeSwgcmVhbGxvYywgZGlzcGF0Y2hIb3N0RnVuYyA9IG51bGwpIHtcbiAgZ3Vlc3RNZW1vcnkgPSBtZW1vcnk7XG4gIGd1ZXN0UmVhbGxvYyA9IHJlYWxsb2M7XG4gIGd1ZXN0RGlzcGF0Y2hIb3N0RnVuYyA9IGRpc3BhdGNoSG9zdEZ1bmM7XG59XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBTbWFsbCBoZWxwZXJzLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuZnVuY3Rpb24gZXJyKHRhZywgbWVzc2FnZSwgdHJhcFN1YnRhZyA9IDApIHtcbiAgLy8gVGhyb3cgYW4gb2JqZWN0IG1hdGNoaW5nIHRoZSBXSVQgYGVycm9yYCByZWNvcmQuIFRoZSBsb2FkZXInc1xuICAvLyBjYW5vbmljYWwtQUJJIHdyYXBwZXIgbG93ZXJzIHRoZSBmaWVsZHMgaW50byB0aGUgV0lUIHdpcmVcbiAgLy8gKGB1MzIgdGFnIHwgdTMyIG1zZ19wdHIgfCB1MzIgbXNnX2xlbiB8IHUzMiB0cmFwX3N1YnRhZ2ApLlxuICByZXR1cm4geyB0YWcsIG1lc3NhZ2UsIHRyYXBTdWJ0YWcgfTtcbn1cblxuZnVuY3Rpb24gZ3Vlc3RCdWYoKSB7XG4gIGlmICghZ3Vlc3RNZW1vcnkpIHtcbiAgICB0aHJvdyBlcnIoXG4gICAgICBIT1NUX0VSUl9JTyxcbiAgICAgIFwiZ3Vlc3QgbWVtb3J5IG5vdCBjYXB0dXJlZCBcdTIwMTQgV2ViQXNzZW1ibHkuaW5zdGFudGlhdGUgd3JhcHBlciBtYXkgaGF2ZSBiZWVuIGJ5cGFzc2VkXCIsXG4gICAgKTtcbiAgfVxuICByZXR1cm4gbmV3IFVpbnQ4QXJyYXkoZ3Vlc3RNZW1vcnkuYnVmZmVyKTtcbn1cblxuZnVuY3Rpb24gZ3Vlc3RWaWV3KCkge1xuICBpZiAoIWd1ZXN0TWVtb3J5KSB7XG4gICAgdGhyb3cgZXJyKFxuICAgICAgSE9TVF9FUlJfSU8sXG4gICAgICBcImd1ZXN0IG1lbW9yeSBub3QgY2FwdHVyZWQgXHUyMDE0IFdlYkFzc2VtYmx5Lmluc3RhbnRpYXRlIHdyYXBwZXIgbWF5IGhhdmUgYmVlbiBieXBhc3NlZFwiLFxuICAgICk7XG4gIH1cbiAgcmV0dXJuIG5ldyBEYXRhVmlldyhndWVzdE1lbW9yeS5idWZmZXIpO1xufVxuXG5mdW5jdGlvbiBndWVzdFJlYWQocHRyLCBsZW4pIHtcbiAgY29uc3QgYnVmID0gZ3Vlc3RCdWYoKTtcbiAgaWYgKHB0ciArIGxlbiA+IGJ1Zi5sZW5ndGgpIHtcbiAgICB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRCwgYGd1ZXN0IHJlYWQgb3V0IG9mIGJvdW5kcyBwdHI9JHtwdHJ9IGxlbj0ke2xlbn1gKTtcbiAgfVxuICAvLyBDb3B5IHNvIGNhbGxlciBoYXMgYSBzdGFibGUgc25hcHNob3QgZXZlbiBpZiBndWVzdCBtZW1vcnkgZ3Jvd3MuXG4gIHJldHVybiBidWYuc2xpY2UocHRyLCBwdHIgKyBsZW4pO1xufVxuXG5mdW5jdGlvbiBndWVzdFJlYWRTdHJpbmcocHRyLCBsZW4pIHtcbiAgaWYgKGxlbiA9PT0gMCkgcmV0dXJuIFwiXCI7XG4gIGNvbnN0IGJ5dGVzID0gZ3Vlc3RSZWFkKHB0ciwgbGVuKTtcbiAgcmV0dXJuIG5ldyBUZXh0RGVjb2RlcihcInV0Zi04XCIpLmRlY29kZShieXRlcyk7XG59XG5cbi8vIENvbnZlcnQgYSBOb2RlIGBXZWJBc3NlbWJseS5Nb2R1bGUuaW1wb3J0cy9leHBvcnRzYCB0eXBlIGRlc2NyaXB0b3Jcbi8vIGludG8gdGhlIHJ1bnRpbWUncyB0YWcgbnVtYmVyaW5nLlxuZnVuY3Rpb24gdGFnRm9yV2FzbVZhbFR5cGUoa2luZCkge1xuICBzd2l0Y2ggKGtpbmQpIHtcbiAgICBjYXNlIFwiaTMyXCI6XG4gICAgICByZXR1cm4gSE9TVF9WVF9JMzI7XG4gICAgY2FzZSBcImk2NFwiOlxuICAgICAgcmV0dXJuIEhPU1RfVlRfSTY0O1xuICAgIGNhc2UgXCJmMzJcIjpcbiAgICAgIHJldHVybiBIT1NUX1ZUX0YzMjtcbiAgICBjYXNlIFwiZjY0XCI6XG4gICAgICByZXR1cm4gSE9TVF9WVF9GNjQ7XG4gICAgY2FzZSBcInYxMjhcIjpcbiAgICAgIHJldHVybiBIT1NUX1ZUX1YxMjg7XG4gICAgY2FzZSBcImZ1bmNyZWZcIjpcbiAgICBjYXNlIFwiYW55ZnVuY1wiOlxuICAgICAgcmV0dXJuIEhPU1RfVlRfRlVOQ1JFRjtcbiAgICBjYXNlIFwiZXh0ZXJucmVmXCI6XG4gICAgICByZXR1cm4gSE9TVF9WVF9FWFRFUk5SRUY7XG4gICAgZGVmYXVsdDpcbiAgICAgIHJldHVybiBIT1NUX1ZUX0kzMjtcbiAgfVxufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gVmFsdWUtZnJhbWUgY29kZWMuXG4vL1xuLy8gV2lyZTogYHUzMiBjb3VudCB8IHsgdTMyIHRhZywgdTMyIHBhZCwgdTY0IGxvLCB1NjQgaGkgfSBcdTAwRDcgY291bnRgLlxuLy8gTWF0Y2hlcyBgaG9zdF9jYWxsYCBpbiB0aGUgd2FzbXRpbWUgKyBFbmRpdmUgbGFuZXMgdmVyYmF0aW0uXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG5mdW5jdGlvbiBkZWNvZGVWYWx1ZUZyYW1lKGJ5dGVzKSB7XG4gIGlmIChieXRlcy5sZW5ndGggPT09IDApIHJldHVybiBbXTtcbiAgaWYgKGJ5dGVzLmxlbmd0aCA8IDQpIHtcbiAgICB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRCwgXCJ2YWx1ZSBmcmFtZSB0b28gc2hvcnQgZm9yIGNvdW50IGhlYWRlclwiKTtcbiAgfVxuICBjb25zdCBkdiA9IG5ldyBEYXRhVmlldyhieXRlcy5idWZmZXIsIGJ5dGVzLmJ5dGVPZmZzZXQsIGJ5dGVzLmJ5dGVMZW5ndGgpO1xuICBjb25zdCBjb3VudCA9IGR2LmdldFVpbnQzMigwLCB0cnVlKTtcbiAgY29uc3QgbmVlZCA9IDQgKyBjb3VudCAqIDI0O1xuICBpZiAoYnl0ZXMubGVuZ3RoIDwgbmVlZCkge1xuICAgIHRocm93IGVycihIT1NUX0VSUl9JTlZBTElELCBgdmFsdWUgZnJhbWUgdHJ1bmNhdGVkOiBuZWVkICR7bmVlZH0gZ290ICR7Ynl0ZXMubGVuZ3RofWApO1xuICB9XG4gIGNvbnN0IG91dCA9IG5ldyBBcnJheShjb3VudCk7XG4gIGZvciAobGV0IGkgPSAwOyBpIDwgY291bnQ7IGkrKykge1xuICAgIGNvbnN0IGJhc2UgPSA0ICsgaSAqIDI0O1xuICAgIGNvbnN0IHRhZyA9IGR2LmdldFVpbnQzMihiYXNlLCB0cnVlKTtcbiAgICBjb25zdCBsbyA9IGR2LmdldEJpZ1VpbnQ2NChiYXNlICsgOCwgdHJ1ZSk7XG4gICAgb3V0W2ldID0geyB0YWcsIGxvIH07XG4gIH1cbiAgcmV0dXJuIG91dDtcbn1cblxuZnVuY3Rpb24gZW5jb2RlVmFsdWVGcmFtZSh2YWx1ZXMpIHtcbiAgY29uc3QgYnVmID0gbmV3IFVpbnQ4QXJyYXkoNCArIHZhbHVlcy5sZW5ndGggKiAyNCk7XG4gIGNvbnN0IGR2ID0gbmV3IERhdGFWaWV3KGJ1Zi5idWZmZXIpO1xuICBkdi5zZXRVaW50MzIoMCwgdmFsdWVzLmxlbmd0aCwgdHJ1ZSk7XG4gIGZvciAobGV0IGkgPSAwOyBpIDwgdmFsdWVzLmxlbmd0aDsgaSsrKSB7XG4gICAgY29uc3QgYmFzZSA9IDQgKyBpICogMjQ7XG4gICAgZHYuc2V0VWludDMyKGJhc2UsIHZhbHVlc1tpXS50YWcsIHRydWUpO1xuICAgIGR2LnNldFVpbnQzMihiYXNlICsgNCwgMCwgdHJ1ZSk7XG4gICAgZHYuc2V0QmlnVWludDY0KGJhc2UgKyA4LCB2YWx1ZXNbaV0ubG8sIHRydWUpO1xuICAgIGR2LnNldEJpZ1VpbnQ2NChiYXNlICsgMTYsIDBuLCB0cnVlKTtcbiAgfVxuICByZXR1cm4gYnVmO1xufVxuXG4vLyBDb252ZXJ0IGEgd2FzbSByZXR1cm4gdmFsdWUgKE51bWJlciBmb3IgaTMyL2YzMi9mNjQsIEJpZ0ludCBmb3IgaTY0KVxuLy8gaW50byB0aGUgZnJhbWUtc2hhcGUgYHsgdGFnLCBsbyB9YC5cbmZ1bmN0aW9uIGpzVmFsdWVUb0ZyYW1lU2xvdCh2YWwsIHRhZykge1xuICBzd2l0Y2ggKHRhZykge1xuICAgIGNhc2UgSE9TVF9WVF9JMzI6IHtcbiAgICAgIC8vIGkzMiBzaWduZWQgcmFuZ2UgY29lcmNlZCB0aHJvdWdoIFVpbnQzMiBmb3IgYml0LWV4YWN0IGNhcnJ5LlxuICAgICAgY29uc3QgdSA9ICh2YWwgfCAwKSA+Pj4gMDtcbiAgICAgIHJldHVybiB7IHRhZywgbG86IEJpZ0ludCh1KSB9O1xuICAgIH1cbiAgICBjYXNlIEhPU1RfVlRfSTY0OiB7XG4gICAgICBjb25zdCBiID0gdHlwZW9mIHZhbCA9PT0gXCJiaWdpbnRcIiA/IHZhbCA6IEJpZ0ludCh2YWwpO1xuICAgICAgcmV0dXJuIHsgdGFnLCBsbzogQmlnSW50LmFzVWludE4oNjQsIGIpIH07XG4gICAgfVxuICAgIGNhc2UgSE9TVF9WVF9GMzI6IHtcbiAgICAgIGNvbnN0IGFiID0gbmV3IEFycmF5QnVmZmVyKDQpO1xuICAgICAgbmV3IERhdGFWaWV3KGFiKS5zZXRGbG9hdDMyKDAsIHZhbCwgdHJ1ZSk7XG4gICAgICByZXR1cm4geyB0YWcsIGxvOiBCaWdJbnQobmV3IERhdGFWaWV3KGFiKS5nZXRVaW50MzIoMCwgdHJ1ZSkpIH07XG4gICAgfVxuICAgIGNhc2UgSE9TVF9WVF9GNjQ6IHtcbiAgICAgIGNvbnN0IGFiID0gbmV3IEFycmF5QnVmZmVyKDgpO1xuICAgICAgbmV3IERhdGFWaWV3KGFiKS5zZXRGbG9hdDY0KDAsIHZhbCwgdHJ1ZSk7XG4gICAgICByZXR1cm4geyB0YWcsIGxvOiBuZXcgRGF0YVZpZXcoYWIpLmdldEJpZ1VpbnQ2NCgwLCB0cnVlKSB9O1xuICAgIH1cbiAgICBkZWZhdWx0OlxuICAgICAgcmV0dXJuIHsgdGFnLCBsbzogMG4gfTtcbiAgfVxufVxuXG4vLyBDb252ZXJ0IGEgZnJhbWUtc2hhcGUgYHt0YWcsIGxvfWAgaW50byBhIHdhc20tY2FsbGFibGUgSlMgdmFsdWUuXG5mdW5jdGlvbiBmcmFtZVNsb3RUb0pzVmFsdWUoeyB0YWcsIGxvIH0pIHtcbiAgc3dpdGNoICh0YWcpIHtcbiAgICBjYXNlIEhPU1RfVlRfSTMyOlxuICAgICAgcmV0dXJuIE51bWJlcihCaWdJbnQuYXNJbnROKDMyLCBCaWdJbnQuYXNJbnROKDY0LCBsbykpKTtcbiAgICBjYXNlIEhPU1RfVlRfSTY0OlxuICAgICAgcmV0dXJuIEJpZ0ludC5hc0ludE4oNjQsIGxvKTtcbiAgICBjYXNlIEhPU1RfVlRfRjMyOiB7XG4gICAgICBjb25zdCBhYiA9IG5ldyBBcnJheUJ1ZmZlcig0KTtcbiAgICAgIG5ldyBEYXRhVmlldyhhYikuc2V0VWludDMyKDAsIE51bWJlcihsbyAmIDB4ZmZmZl9mZmZmbiksIHRydWUpO1xuICAgICAgcmV0dXJuIG5ldyBEYXRhVmlldyhhYikuZ2V0RmxvYXQzMigwLCB0cnVlKTtcbiAgICB9XG4gICAgY2FzZSBIT1NUX1ZUX0Y2NDoge1xuICAgICAgY29uc3QgYWIgPSBuZXcgQXJyYXlCdWZmZXIoOCk7XG4gICAgICBuZXcgRGF0YVZpZXcoYWIpLnNldEJpZ1VpbnQ2NCgwLCBCaWdJbnQuYXNVaW50Tig2NCwgbG8pLCB0cnVlKTtcbiAgICAgIHJldHVybiBuZXcgRGF0YVZpZXcoYWIpLmdldEZsb2F0NjQoMCwgdHJ1ZSk7XG4gICAgfVxuICAgIGRlZmF1bHQ6XG4gICAgICByZXR1cm4gMDtcbiAgfVxufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gTW9kdWxlcy5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG5cbmV4cG9ydCBmdW5jdGlvbiBob3N0RW5naW5lQ2FwYWJpbGl0aWVzKCkge1xuICByZXR1cm4gRU5HSU5FX0NBUEFCSUxJVElFUztcbn1cblxuZXhwb3J0IGZ1bmN0aW9uIGhvc3RDb21waWxlKGJ5dGVzKSB7XG4gIGxldCBtb2Q7XG4gIHRyeSB7XG4gICAgbW9kID0gbmV3IFdlYkFzc2VtYmx5Lk1vZHVsZShieXRlcyk7XG4gIH0gY2F0Y2ggKGUpIHtcbiAgICAvLyBCb3RoIExpbmtFcnJvci1hZGphY2VudCBhbmQgQ29tcGlsZUVycm9yIGZ1bm5lbCBoZXJlIG9uIE5vZGUuXG4gICAgY29uc3QgbXNnID0gZSAmJiBlLm1lc3NhZ2UgPyBTdHJpbmcoZS5tZXNzYWdlKSA6IFN0cmluZyhlKTtcbiAgICB0aHJvdyBlcnIoSE9TVF9FUlJfQ09NUElMRSwgYGhvc3QtY29tcGlsZTogJHttc2d9YCk7XG4gIH1cbiAgY29uc3QgaW1wb3J0cyA9IFdlYkFzc2VtYmx5Lk1vZHVsZS5pbXBvcnRzKG1vZCk7XG4gIGNvbnN0IGV4cG9ydHMgPSBXZWJBc3NlbWJseS5Nb2R1bGUuZXhwb3J0cyhtb2QpO1xuICByZXR1cm4gbW9kdWxlcy5pbnNlcnQoeyBtb2R1bGU6IG1vZCwgaW1wb3J0cywgZXhwb3J0cyB9KTtcbn1cblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIEluc3RhbmNlcy5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG5cbmV4cG9ydCBmdW5jdGlvbiBob3N0SW5zdGFudGlhdGUobW9kdWxlSGFuZGxlKSB7XG4gIGNvbnN0IHJlYyA9IG1vZHVsZXMuZ2V0KG1vZHVsZUhhbmRsZSk7XG4gIGlmICghcmVjKSB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRF9IQU5ETEUsIFwiaG9zdC1pbnN0YW50aWF0ZTogaW52YWxpZCBtb2R1bGUgaGFuZGxlXCIpO1xuICBpZiAocmVjLmltcG9ydHMubGVuZ3RoID4gMCkge1xuICAgIC8vIE5vZGUncyBgV2ViQXNzZW1ibHkuSW5zdGFuY2UobW9kdWxlLCB7fSlgIGZhdGFsbHkgZmFpbHMgb24gYVxuICAgIC8vIGNvcmUgbW9kdWxlIHRoYXQgZGVjbGFyZXMgaW1wb3J0cy4gVGhlIHJ1bnRpbWUgc2hvdWxkIGhhdmVcbiAgICAvLyByb3V0ZWQgdGhpcyB2aWEgYGhvc3QtaW5zdGFudGlhdGUtd2l0aC1pbXBvcnRzYCBcdTIwMTQgdGhhdCBpdCBkaWRcbiAgICAvLyBub3QgaXMgdGhlIGBOT0RFX0xBTkVfQ01fUlVOVElNRV9IT1NUX0lNUE9SVF9MT1dFUklOR19HQVBgXG4gICAgLy8gcmVjZWlwdCAoYW5hbG9nIG9mIHRoZSBSdXN0IENNIGxhbmUnc1xuICAgIC8vIGBQSEFTRTJDX0hPU1RfRlVOQ19ESVNQQVRDSF9XQVNNVElNRV9BUElfR0FQYCBcdTIwMTQgZGlmZmVyZW50XG4gICAgLy8gc3RyYXR1bSBvZiB0aGUgc3RhY2sgYnV0IHRoZSBzYW1lIFwidGhlIENNLXRvLWNvcmUgY2Fub24tbG93ZXJcbiAgICAvLyBcdTIxRDIgY29yZS1pbXBvcnQgYmluZGluZyBjaGFpbiBpcyBub3Qgd2lyZWRcIiB3YWxsKS5cbiAgICBjb25zdCBpbXBvcnRMaXN0ID0gcmVjLmltcG9ydHMubWFwKChpKSA9PiBgKCR7aS5tb2R1bGV9LCAke2kubmFtZX0pYCkuam9pbihcIiwgXCIpO1xuICAgIHRocm93IGVycihcbiAgICAgIEhPU1RfRVJSX1VOTElOS0FCTEUsXG4gICAgICBgTk9ERV9MQU5FX0NNX1JVTlRJTUVfSE9TVF9JTVBPUlRfTE9XRVJJTkdfR0FQIGhvc3QtaW5zdGFudGlhdGU6IGAgK1xuICAgICAgICBgbW9kdWxlIGRlY2xhcmVzICR7cmVjLmltcG9ydHMubGVuZ3RofSBjb3JlLWxldmVsIGltcG9ydChzKSAke2ltcG9ydExpc3R9IGAgK1xuICAgICAgICBgYnV0IHRoZSB3YXNtY20tcnVudGltZSBjYWxsZWQgdGhlIG5vLWltcG9ydHMgZmFzdCBwYXRoOyBleHBlY3RlZCBgICtcbiAgICAgICAgYGhvc3QtaW5zdGFudGlhdGUtd2l0aC1pbXBvcnRzIHdpdGggYSBmcmFtZSBiaW5kaW5nIGVhY2ggaW1wb3J0IHRvIGEgYCArXG4gICAgICAgIGBoYW5kbGUgZnJvbSBob3N0LWNyZWF0ZS1ob3N0LWZ1bmMgLyBob3N0LWluc3RhbmNlLWV4cG9ydC0qLiBTZWUgYCArXG4gICAgICAgIGBzcmMvdHJhbnNwb3J0LWltcGwubWpzIFx1MDBBNyBcIkNNIHJ1bnRpbWUgY2VpbGluZ1wiIGZvciB0aGUgcmVjZWlwdC5gLFxuICAgICk7XG4gIH1cbiAgbGV0IGluc3Q7XG4gIHRyeSB7XG4gICAgaW5zdCA9IG5ldyBXZWJBc3NlbWJseS5JbnN0YW5jZShyZWMubW9kdWxlLCB7fSk7XG4gIH0gY2F0Y2ggKGUpIHtcbiAgICBjb25zdCBtc2cgPSBlICYmIGUubWVzc2FnZSA/IFN0cmluZyhlLm1lc3NhZ2UpIDogU3RyaW5nKGUpO1xuICAgIGNvbnN0IHRhZyA9IGUgaW5zdGFuY2VvZiBXZWJBc3NlbWJseS5MaW5rRXJyb3JcbiAgICAgID8gSE9TVF9FUlJfVU5MSU5LQUJMRVxuICAgICAgOiBIT1NUX0VSUl9VTklOU1RBTlRJQUJMRTtcbiAgICB0aHJvdyBlcnIodGFnLCBgaG9zdC1pbnN0YW50aWF0ZTogJHttc2d9YCk7XG4gIH1cbiAgcmV0dXJuIGluc3RhbmNlcy5pbnNlcnQoeyBpbnN0YW5jZTogaW5zdCwgbW9kdWxlOiByZWMubW9kdWxlIH0pO1xufVxuXG5leHBvcnQgZnVuY3Rpb24gaG9zdEluc3RhbnRpYXRlV2l0aEltcG9ydHMobW9kdWxlSGFuZGxlLCBpbXBvcnRzRnJhbWUpIHtcbiAgY29uc3QgcmVjID0gbW9kdWxlcy5nZXQobW9kdWxlSGFuZGxlKTtcbiAgaWYgKCFyZWMpIHtcbiAgICB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRF9IQU5ETEUsIFwiaG9zdC1pbnN0YW50aWF0ZS13aXRoLWltcG9ydHM6IGludmFsaWQgbW9kdWxlIGhhbmRsZVwiKTtcbiAgfVxuICBjb25zdCBmcmFtZSA9IGltcG9ydHNGcmFtZSBpbnN0YW5jZW9mIFVpbnQ4QXJyYXlcbiAgICA/IGltcG9ydHNGcmFtZVxuICAgIDogbmV3IFVpbnQ4QXJyYXkoaW1wb3J0c0ZyYW1lKTtcblxuICBpZiAoZnJhbWUubGVuZ3RoID09PSAwKSB7XG4gICAgcmV0dXJuIGhvc3RJbnN0YW50aWF0ZShtb2R1bGVIYW5kbGUpO1xuICB9XG4gIGlmIChmcmFtZS5sZW5ndGggPCA0KSB7XG4gICAgdGhyb3cgZXJyKEhPU1RfRVJSX0lOVkFMSUQsIFwiaW1wb3J0cyBmcmFtZSB0b28gc2hvcnQgZm9yIGNvdW50IGhlYWRlclwiKTtcbiAgfVxuICBjb25zdCBkdiA9IG5ldyBEYXRhVmlldyhmcmFtZS5idWZmZXIsIGZyYW1lLmJ5dGVPZmZzZXQsIGZyYW1lLmJ5dGVMZW5ndGgpO1xuICBjb25zdCBjb3VudCA9IGR2LmdldFVpbnQzMigwLCB0cnVlKTtcbiAgY29uc3Qgcm93TGVuID0gMzI7XG4gIGNvbnN0IHJvd3NFbmQgPSA0ICsgY291bnQgKiByb3dMZW47XG4gIGlmIChmcmFtZS5sZW5ndGggPCByb3dzRW5kKSB7XG4gICAgdGhyb3cgZXJyKEhPU1RfRVJSX0lOVkFMSUQsIGBpbXBvcnRzIGZyYW1lIHRydW5jYXRlZDogbmVlZCAke3Jvd3NFbmR9IGdvdCAke2ZyYW1lLmxlbmd0aH1gKTtcbiAgfVxuXG4gIC8vIFRhc2stNjFBIHdpcmU6IHRoZSBndWVzdCBpbmxpbmVzIGVhY2ggcm93J3MgbW9kdWxlICsgbmFtZSBVVEYtOFxuICAvLyBieXRlcyBhdCB0aGUgdGFpbCBvZiB0aGUgZnJhbWUsIGltbWVkaWF0ZWx5IGFmdGVyIHRoZSBsYXN0IHJvdy5cbiAgLy8gVGhlIGBtb2RfcHRyIC8gbmFtZV9wdHJgIGZpZWxkcyBpbiBlYWNoIHJvdyBhcmUgYWJzb2x1dGUgZ3Vlc3QtXG4gIC8vIG1lbW9yeSBhZGRyZXNzZXMgKGBmcmFtZV9wdHIgKyB0YWlsX29mZnNldGApIFx1MjAxNCBtZWFuaW5nZnVsIG9ubHkgdG9cbiAgLy8gdGhlIHJhdy1leHRlcm4gbGFuZSB0aGF0IHNoYXJlcyBsaW5lYXIgbWVtb3J5IHdpdGggdGhlIGd1ZXN0LiBPblxuICAvLyB0aGUgV0lULW5hdGl2ZSBsYW5lIHRoZSB3aG9sZSBmcmFtZSAoaW5jbHVkaW5nIHRoZSBpbmxpbmVkIHRhaWwpXG4gIC8vIGlzIGNvcGllZCBhY3Jvc3MgdGhlIENhbm9uaWNhbCBBQkksIHNvIHdlIHdhbGsgdGhlIHRhaWwgdmlhIGFcbiAgLy8gcnVubmluZyBvZmZzZXQgKHN0YXJ0aW5nIGF0IGByb3dzRW5kYCkgYW5kIGlnbm9yZSB0aGUgcHRyIGZpZWxkcy5cbiAgLy8gU2VlIHRoZSByYXctZXh0ZXJuIGRlY29kZXIgaW4gV2FzbWNtUnVudGltZUd1ZXN0TG9hZGVyLmphdmEgYW5kXG4gIC8vIHRoZSBXSVQtbmF0aXZlIEpWTSBkZWNvZGVyIGluIEp2bVRyYW5zcG9ydFByaW1pdGl2ZXMuamF2YSBmb3IgdGhlXG4gIC8vIHNpYmxpbmcgY29uc3VtZXJzLlxuICBjb25zdCBkZWNvZGVyID0gbmV3IFRleHREZWNvZGVyKFwidXRmLThcIik7XG4gIGxldCB0YWlsT2ZmID0gcm93c0VuZDtcbiAgY29uc3QgaW1wb3J0T2JqZWN0ID0ge307XG4gIGZvciAobGV0IGkgPSAwOyBpIDwgY291bnQ7IGkrKykge1xuICAgIGNvbnN0IHJvd0Jhc2UgPSA0ICsgaSAqIHJvd0xlbjtcbiAgICBjb25zdCBtb2RMZW4gPSBkdi5nZXRVaW50MzIocm93QmFzZSArIDQsIHRydWUpO1xuICAgIGNvbnN0IG5hbWVMZW4gPSBkdi5nZXRVaW50MzIocm93QmFzZSArIDEyLCB0cnVlKTtcbiAgICBjb25zdCBraW5kID0gZHYuZ2V0VWludDMyKHJvd0Jhc2UgKyAxNiwgdHJ1ZSk7XG4gICAgLy8gNCBieXRlcyBwYWQgYXQgcm93QmFzZSArIDIwXG4gICAgY29uc3QgaGFuZGxlTG8gPSBkdi5nZXRCaWdVaW50NjQocm93QmFzZSArIDI0LCB0cnVlKTtcbiAgICBpZiAodGFpbE9mZiArIG1vZExlbiArIG5hbWVMZW4gPiBmcmFtZS5sZW5ndGgpIHtcbiAgICAgIHRocm93IGVycihcbiAgICAgICAgSE9TVF9FUlJfSU5WQUxJRCxcbiAgICAgICAgYGltcG9ydHMgZnJhbWUgaW5saW5lLXN0cmluZ3MgdGFpbCB0cnVuY2F0ZWQgYXQgcm93ICR7aX06IG5lZWQgJHt0YWlsT2ZmICsgbW9kTGVuICsgbmFtZUxlbn0sIGhhdmUgJHtmcmFtZS5sZW5ndGh9YCxcbiAgICAgICk7XG4gICAgfVxuICAgIGNvbnN0IG1vZHVsZSA9IG1vZExlbiA9PT0gMFxuICAgICAgPyBcIlwiXG4gICAgICA6IGRlY29kZXIuZGVjb2RlKGZyYW1lLnN1YmFycmF5KHRhaWxPZmYsIHRhaWxPZmYgKyBtb2RMZW4pKTtcbiAgICB0YWlsT2ZmICs9IG1vZExlbjtcbiAgICBjb25zdCBuYW1lID0gbmFtZUxlbiA9PT0gMFxuICAgICAgPyBcIlwiXG4gICAgICA6IGRlY29kZXIuZGVjb2RlKGZyYW1lLnN1YmFycmF5KHRhaWxPZmYsIHRhaWxPZmYgKyBuYW1lTGVuKSk7XG4gICAgdGFpbE9mZiArPSBuYW1lTGVuO1xuICAgIGxldCBiaW5kaW5nO1xuICAgIHN3aXRjaCAoa2luZCkge1xuICAgICAgY2FzZSBIT1NUX0VCS19DT1JFX0ZVTkM6IHtcbiAgICAgICAgY29uc3QgZnJlYyA9IGZ1bmNzLmdldChoYW5kbGVMbyk7XG4gICAgICAgIGlmICghZnJlYykge1xuICAgICAgICAgIHRocm93IGVycihcbiAgICAgICAgICAgIEhPU1RfRVJSX0lOVkFMSURfSEFORExFLFxuICAgICAgICAgICAgYGltcG9ydHMgZnJhbWUgcmVmZXJlbmNlcyB1bmtub3duIGZ1bmMgaGFuZGxlICR7aGFuZGxlTG99IGZvciAoJHttb2R1bGV9LCAke25hbWV9KWAsXG4gICAgICAgICAgKTtcbiAgICAgICAgfVxuICAgICAgICBiaW5kaW5nID0gZnJlYy5jYWxsYWJsZTtcbiAgICAgICAgYnJlYWs7XG4gICAgICB9XG4gICAgICBjYXNlIEhPU1RfRUJLX01FTU9SWToge1xuICAgICAgICBjb25zdCBtcmVjID0gbWVtb3JpZXMuZ2V0KGhhbmRsZUxvKTtcbiAgICAgICAgaWYgKCFtcmVjKSB7XG4gICAgICAgICAgdGhyb3cgZXJyKFxuICAgICAgICAgICAgSE9TVF9FUlJfSU5WQUxJRF9IQU5ETEUsXG4gICAgICAgICAgICBgaW1wb3J0cyBmcmFtZSByZWZlcmVuY2VzIHVua25vd24gbWVtb3J5IGhhbmRsZSAke2hhbmRsZUxvfSBmb3IgKCR7bW9kdWxlfSwgJHtuYW1lfSlgLFxuICAgICAgICAgICk7XG4gICAgICAgIH1cbiAgICAgICAgYmluZGluZyA9IG1yZWMubWVtb3J5O1xuICAgICAgICBicmVhaztcbiAgICAgIH1cbiAgICAgIGNhc2UgSE9TVF9FQktfVEFCTEU6IHtcbiAgICAgICAgY29uc3QgdHJlYyA9IHRhYmxlcy5nZXQoaGFuZGxlTG8pO1xuICAgICAgICBpZiAoIXRyZWMpIHtcbiAgICAgICAgICB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRF9IQU5ETEUsIGB1bmtub3duIHRhYmxlIGhhbmRsZSAke2hhbmRsZUxvfWApO1xuICAgICAgICB9XG4gICAgICAgIGJpbmRpbmcgPSB0cmVjLnRhYmxlO1xuICAgICAgICBicmVhaztcbiAgICAgIH1cbiAgICAgIGNhc2UgSE9TVF9FQktfR0xPQkFMOiB7XG4gICAgICAgIGNvbnN0IGdyZWMgPSBnbG9iYWxzLmdldChoYW5kbGVMbyk7XG4gICAgICAgIGlmICghZ3JlYykge1xuICAgICAgICAgIHRocm93IGVycihIT1NUX0VSUl9JTlZBTElEX0hBTkRMRSwgYHVua25vd24gZ2xvYmFsIGhhbmRsZSAke2hhbmRsZUxvfWApO1xuICAgICAgICB9XG4gICAgICAgIGJpbmRpbmcgPSBncmVjLmdsb2JhbDtcbiAgICAgICAgYnJlYWs7XG4gICAgICB9XG4gICAgICBkZWZhdWx0OlxuICAgICAgICB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRCwgYHVua25vd24gYmluZGluZyBraW5kICR7a2luZH1gKTtcbiAgICB9XG4gICAgaWYgKCFpbXBvcnRPYmplY3RbbW9kdWxlXSkgaW1wb3J0T2JqZWN0W21vZHVsZV0gPSB7fTtcbiAgICBpbXBvcnRPYmplY3RbbW9kdWxlXVtuYW1lXSA9IGJpbmRpbmc7XG4gIH1cblxuICBsZXQgaW5zdDtcbiAgdHJ5IHtcbiAgICBpbnN0ID0gbmV3IFdlYkFzc2VtYmx5Lkluc3RhbmNlKHJlYy5tb2R1bGUsIGltcG9ydE9iamVjdCk7XG4gIH0gY2F0Y2ggKGUpIHtcbiAgICBjb25zdCBtc2cgPSBlICYmIGUubWVzc2FnZSA/IFN0cmluZyhlLm1lc3NhZ2UpIDogU3RyaW5nKGUpO1xuICAgIC8vIERpYWdub3N0aWM6IGlmIHRoZSBmcmFtZSBzdXBwbGllZCBmZXdlciBiaW5kaW5ncyB0aGFuIHRoZSBtb2R1bGVcbiAgICAvLyBkZWNsYXJlZCBpbXBvcnRzLCBzdXJmYWNlIHRoZSBydW50aW1lLXNpZGUgZ2FwIGV4cGxpY2l0bHkuIFRoaXNcbiAgICAvLyBpcyBOb2RlJ3MgYW5hbG9nIG9mIHRoZSBSdXN0LUNNIGBUQVNLNTNfVVBTVFJFQU1fQkxPQ0tFRGAgL1xuICAgIC8vIEpWTS1sYW5lIGVtcHR5LWltcG9ydHMgcmVjZWlwdDogdGhlIHdhc21jbS1ydW50aW1lIGNyYXRlIHJlYWNoZWRcbiAgICAvLyB1cyB2aWEgdGhlIGBob3N0LWluc3RhbnRpYXRlLXdpdGgtaW1wb3J0c2AgcGF0aCAocG9zdC1UYXNrLTYxQVxuICAgIC8vIGRpc3BhdGNoIGRlY2lzaW9uKSBidXQgcG9wdWxhdGVkIHRoZSBmcmFtZSB3aXRoIHplcm8gcm93cyBldmVuXG4gICAgLy8gdGhvdWdoIHRoZSBtb2R1bGUgZGVjbGFyZXMgaW1wb3J0cyB0aGUgYXJncyBjaGFpbiBzaG91bGQgaGF2ZVxuICAgIC8vIHNhdGlzZmllZC4gU2VlIGBjcmF0ZXMvd2FzbWNtLXJ1bnRpbWUvc3JjL2xpYi5yc2AgXHUyMDE0IHRoZVxuICAgIC8vIGBhcmdzLmlzX2VtcHR5KClgIGZhc3QgcGF0aCAobGluZSB+ODIyKSBzaG9ydC1jaXJjdWl0cyBiZWZvcmVcbiAgICAvLyB0aGUgZXh0X2ltcG9ydHMgYnVpbGRlciBydW5zLlxuICAgIGlmIChjb3VudCA8IHJlYy5pbXBvcnRzLmxlbmd0aCkge1xuICAgICAgY29uc3QgdGFnID0gZSBpbnN0YW5jZW9mIFdlYkFzc2VtYmx5LkxpbmtFcnJvclxuICAgICAgICA/IEhPU1RfRVJSX1VOTElOS0FCTEVcbiAgICAgICAgOiBIT1NUX0VSUl9VTklOU1RBTlRJQUJMRTtcbiAgICAgIGNvbnN0IGRlY2xhcmVkTGlzdCA9IHJlYy5pbXBvcnRzXG4gICAgICAgIC5tYXAoKGkpID0+IGAoJHtpLm1vZHVsZX0sICR7aS5uYW1lfSlgKVxuICAgICAgICAuam9pbihcIiwgXCIpO1xuICAgICAgdGhyb3cgZXJyKFxuICAgICAgICB0YWcsXG4gICAgICAgIGBOT0RFX0xBTkVfV0FTTUNNX1JVTlRJTUVfRU1QVFlfSU1QT1JUU19GUkFNRV9HQVAgYCArXG4gICAgICAgICAgYGhvc3QtaW5zdGFudGlhdGUtd2l0aC1pbXBvcnRzOiBgICtcbiAgICAgICAgICBgZnJhbWUgc3VwcGxpZWQgJHtjb3VudH0gYmluZGluZyhzKSBidXQgbW9kdWxlIGRlY2xhcmVzIGAgK1xuICAgICAgICAgIGAke3JlYy5pbXBvcnRzLmxlbmd0aH0gY29yZS1sZXZlbCBpbXBvcnQocykgJHtkZWNsYXJlZExpc3R9LiBgICtcbiAgICAgICAgICBgd2FzbWNtLXJ1bnRpbWUgY3JhdGUgcG9wdWxhdGVkIGFuIHVuZGVyLXNpemVkIEV4dGVybkltcG9ydCBgICtcbiAgICAgICAgICBgbGlzdCBiZWZvcmUgY2FsbGluZyBlbmdpbmUuaW5zdGFudGlhdGUgXHUyMDE0IHRoZSBjYW5vbi1sb3dlciBcdTIxRDIgYCArXG4gICAgICAgICAgYGNvcmUtaW1wb3J0IEV4dGVybkJpbmRpbmcgY2hhaW4gaW4gd2FzbWNtX3J1bnRpbWU6OmxpYi5ycyBgICtcbiAgICAgICAgICBgKGFyb3VuZCB0aGUgYXJncy5pc19lbXB0eSgpIGJyYW5jaCBhdCB+TDgyMikgZGlkIG5vdCBmaXJlIGAgK1xuICAgICAgICAgIGBmb3IgdGhpcyBzaGFwZS4gV2FsbCBpcyB1cHN0cmVhbSBvZiB0aGUgdHJhbnNwb3J0IHN1cmZhY2UuIGAgK1xuICAgICAgICAgIGB1bmRlcmx5aW5nOiAke21zZ31gLFxuICAgICAgKTtcbiAgICB9XG4gICAgY29uc3QgdGFnID0gZSBpbnN0YW5jZW9mIFdlYkFzc2VtYmx5LkxpbmtFcnJvclxuICAgICAgPyBIT1NUX0VSUl9VTkxJTktBQkxFXG4gICAgICA6IEhPU1RfRVJSX1VOSU5TVEFOVElBQkxFO1xuICAgIHRocm93IGVycih0YWcsIGBob3N0LWluc3RhbnRpYXRlLXdpdGgtaW1wb3J0czogJHttc2d9YCk7XG4gIH1cbiAgcmV0dXJuIGluc3RhbmNlcy5pbnNlcnQoeyBpbnN0YW5jZTogaW5zdCwgbW9kdWxlOiByZWMubW9kdWxlIH0pO1xufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gSW5zdGFuY2UgZXhwb3J0IGxvb2t1cHMuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG5leHBvcnQgZnVuY3Rpb24gaG9zdEluc3RhbmNlRXhwb3J0RnVuYyhpbnN0YW5jZUhhbmRsZSwgbmFtZSkge1xuICBjb25zdCByZWMgPSBpbnN0YW5jZXMuZ2V0KGluc3RhbmNlSGFuZGxlKTtcbiAgaWYgKCFyZWMpIHRocm93IGVycihIT1NUX0VSUl9JTlZBTElEX0hBTkRMRSwgXCJob3N0LWluc3RhbmNlLWV4cG9ydC1mdW5jOiBpbnZhbGlkIGhhbmRsZVwiKTtcbiAgY29uc3QgZm4gPSByZWMuaW5zdGFuY2UuZXhwb3J0c1tuYW1lXTtcbiAgaWYgKHR5cGVvZiBmbiAhPT0gXCJmdW5jdGlvblwiKSB7XG4gICAgcmV0dXJuIDBuOyAvLyBtYXRjaGVzIHRoZSByYXctZXh0ZXJuIHNlbWFudGljczogbWlzc2luZyBcdTIxOTIgaGFuZGxlIDBcbiAgfVxuICAvLyBUeXBlIGludHJvc3BlY3Rpb246IFdlYkFzc2VtYmx5Lk1vZHVsZS5leHBvcnRzKCkgZ2l2ZXMgdXMgdGhlIGtpbmRcbiAgLy8gYnV0IG5vdCBwYXJhbS9yZXN1bHQgdHlwZXMuIFdlIGNhbid0IGV4dHJhY3QgZnVsbCB0eXBlcyBvbiBOb2RlXG4gIC8vIHdpdGhvdXQgZXh0cmEgdG9vbGluZywgYnV0IHdlIENBTiBncmFiIHR5cGUtaW5mbyBpZiB0aGUgZXhwb3J0IHdhc1xuICAvLyBvcmlnaW5hbGx5IG1pbnRlZCB2aWEgaG9zdC1jcmVhdGUtaG9zdC1mdW5jICh3ZSBzdGFzaGVkIHRhZ3Mgb25cbiAgLy8gY3JlYXRpb24pIE9SIGJ5IGluc3BlY3RpbmcgYFdlYkFzc2VtYmx5LkZ1bmN0aW9uLnR5cGUoKWAgb24gbmlnaHRseS5cbiAgLy8gRmFsbGJhY2s6IG5vIHRhZ3MgXHUyMDE0IGhvc3QtY2FsbCBkZWNvZGVycyB3aWxsIGVtaXQgd2hhdGV2ZXIgdGFncyB0aGVcbiAgLy8gYXJncyBmcmFtZSBjYXJyaWVzIGFuZCBjb2VyY2UgdGhlbS5cbiAgbGV0IHBhcmFtVGFncyA9IFtdO1xuICBsZXQgcmVzdWx0VGFncyA9IFtdO1xuICBpZiAodHlwZW9mIFdlYkFzc2VtYmx5LkZ1bmN0aW9uID09PSBcImZ1bmN0aW9uXCIgJiYgdHlwZW9mIGZuLnR5cGUgPT09IFwiZnVuY3Rpb25cIikge1xuICAgIHRyeSB7XG4gICAgICBjb25zdCB0ID0gZm4udHlwZSgpO1xuICAgICAgcGFyYW1UYWdzID0gKHQucGFyYW1ldGVycyB8fCBbXSkubWFwKHRhZ0Zvcldhc21WYWxUeXBlKTtcbiAgICAgIHJlc3VsdFRhZ3MgPSAodC5yZXN1bHRzIHx8IFtdKS5tYXAodGFnRm9yV2FzbVZhbFR5cGUpO1xuICAgIH0gY2F0Y2ggKF8pIHsgLyogYmVzdC1lZmZvcnQgKi8gfVxuICB9XG4gIGNvbnN0IGZ1bmNSZWMgPSB7XG4gICAga2luZDogXCJjb3JlXCIsXG4gICAgY2FsbGFibGU6IGZuLFxuICAgIGluc3RhbmNlSGFuZGxlLFxuICAgIG5hbWUsXG4gICAgcGFyYW1UYWdzLFxuICAgIHJlc3VsdFRhZ3MsXG4gIH07XG4gIGNvbnN0IGhhbmRsZSA9IGZ1bmNzLmluc2VydChmdW5jUmVjKTtcbiAgZnVuY1JlY3Muc2V0KGhhbmRsZSwgZnVuY1JlYyk7XG4gIHJldHVybiBoYW5kbGU7XG59XG5cbmV4cG9ydCBmdW5jdGlvbiBob3N0SW5zdGFuY2VFeHBvcnRNZW1vcnkoaW5zdGFuY2VIYW5kbGUsIG5hbWUpIHtcbiAgY29uc3QgcmVjID0gaW5zdGFuY2VzLmdldChpbnN0YW5jZUhhbmRsZSk7XG4gIGlmICghcmVjKSB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRF9IQU5ETEUsIFwiaG9zdC1pbnN0YW5jZS1leHBvcnQtbWVtb3J5OiBpbnZhbGlkIGhhbmRsZVwiKTtcbiAgY29uc3QgbWVtID0gcmVjLmluc3RhbmNlLmV4cG9ydHNbbmFtZV07XG4gIGlmICghKG1lbSBpbnN0YW5jZW9mIFdlYkFzc2VtYmx5Lk1lbW9yeSkpIHJldHVybiAwbjtcbiAgcmV0dXJuIG1lbW9yaWVzLmluc2VydCh7IG1lbW9yeTogbWVtIH0pO1xufVxuXG5leHBvcnQgZnVuY3Rpb24gaG9zdEluc3RhbmNlRXhwb3J0VGFibGUoaW5zdGFuY2VIYW5kbGUsIG5hbWUpIHtcbiAgY29uc3QgcmVjID0gaW5zdGFuY2VzLmdldChpbnN0YW5jZUhhbmRsZSk7XG4gIGlmICghcmVjKSB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRF9IQU5ETEUsIFwiaG9zdC1pbnN0YW5jZS1leHBvcnQtdGFibGU6IGludmFsaWQgaGFuZGxlXCIpO1xuICBjb25zdCB0YmwgPSByZWMuaW5zdGFuY2UuZXhwb3J0c1tuYW1lXTtcbiAgaWYgKCEodGJsIGluc3RhbmNlb2YgV2ViQXNzZW1ibHkuVGFibGUpKSByZXR1cm4gMG47XG4gIHJldHVybiB0YWJsZXMuaW5zZXJ0KHsgdGFibGU6IHRibCB9KTtcbn1cblxuZXhwb3J0IGZ1bmN0aW9uIGhvc3RJbnN0YW5jZUV4cG9ydEdsb2JhbChpbnN0YW5jZUhhbmRsZSwgbmFtZSkge1xuICBjb25zdCByZWMgPSBpbnN0YW5jZXMuZ2V0KGluc3RhbmNlSGFuZGxlKTtcbiAgaWYgKCFyZWMpIHRocm93IGVycihIT1NUX0VSUl9JTlZBTElEX0hBTkRMRSwgXCJob3N0LWluc3RhbmNlLWV4cG9ydC1nbG9iYWw6IGludmFsaWQgaGFuZGxlXCIpO1xuICBjb25zdCBnID0gcmVjLmluc3RhbmNlLmV4cG9ydHNbbmFtZV07XG4gIGlmICghKGcgaW5zdGFuY2VvZiBXZWJBc3NlbWJseS5HbG9iYWwpKSByZXR1cm4gMG47XG4gIHJldHVybiBnbG9iYWxzLmluc2VydCh7IGdsb2JhbDogZyB9KTtcbn1cblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIEZ1bmN0aW9uIHR5cGUgcmVmbGVjdGlvbi5cbi8vXG4vLyBXaXJlOiBgdTMyIHBhcmFtc19sZW4gfCB1MzIgcmVzdWx0c19sZW4gfCB1OFtwYXJhbXNfbGVuXSB8IHU4W3Jlc3VsdHNfbGVuXWAuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG5leHBvcnQgZnVuY3Rpb24gaG9zdEZ1bmNUeXBlT2YoZnVuY0hhbmRsZSkge1xuICBjb25zdCByZWMgPSBmdW5jcy5nZXQoZnVuY0hhbmRsZSk7XG4gIGlmICghcmVjKSByZXR1cm4gbmV3IFVpbnQ4QXJyYXkoKTtcbiAgY29uc3QgbmVlZCA9IDggKyByZWMucGFyYW1UYWdzLmxlbmd0aCArIHJlYy5yZXN1bHRUYWdzLmxlbmd0aDtcbiAgY29uc3QgYnVmID0gbmV3IFVpbnQ4QXJyYXkobmVlZCk7XG4gIGNvbnN0IGR2ID0gbmV3IERhdGFWaWV3KGJ1Zi5idWZmZXIpO1xuICBkdi5zZXRVaW50MzIoMCwgcmVjLnBhcmFtVGFncy5sZW5ndGgsIHRydWUpO1xuICBkdi5zZXRVaW50MzIoNCwgcmVjLnJlc3VsdFRhZ3MubGVuZ3RoLCB0cnVlKTtcbiAgbGV0IG9mZiA9IDg7XG4gIGZvciAoY29uc3QgdCBvZiByZWMucGFyYW1UYWdzKSBidWZbb2ZmKytdID0gdCAmIDB4ZmY7XG4gIGZvciAoY29uc3QgdCBvZiByZWMucmVzdWx0VGFncykgYnVmW29mZisrXSA9IHQgJiAweGZmO1xuICByZXR1cm4gYnVmO1xufVxuXG5leHBvcnQgZnVuY3Rpb24gaG9zdEZ1bmNUeXBlU2l6ZShmdW5jSGFuZGxlKSB7XG4gIGNvbnN0IHJlYyA9IGZ1bmNzLmdldChmdW5jSGFuZGxlKTtcbiAgaWYgKCFyZWMpIHJldHVybiAwO1xuICByZXR1cm4gOCArIHJlYy5wYXJhbVRhZ3MubGVuZ3RoICsgcmVjLnJlc3VsdFRhZ3MubGVuZ3RoO1xufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gaG9zdC1jYWxsLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuZXhwb3J0IGZ1bmN0aW9uIGhvc3RDYWxsKGZ1bmNIYW5kbGUsIGFyZ3NGcmFtZSkge1xuICBjb25zdCByZWMgPSBmdW5jcy5nZXQoZnVuY0hhbmRsZSk7XG4gIGlmICghcmVjKSB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRF9IQU5ETEUsIFwiaG9zdC1jYWxsOiBpbnZhbGlkIGZ1bmMgaGFuZGxlXCIpO1xuICBjb25zdCBhcmdzID0gZGVjb2RlVmFsdWVGcmFtZShcbiAgICBhcmdzRnJhbWUgaW5zdGFuY2VvZiBVaW50OEFycmF5ID8gYXJnc0ZyYW1lIDogbmV3IFVpbnQ4QXJyYXkoYXJnc0ZyYW1lKSxcbiAgKTtcbiAgLy8gSWYgd2UgY2FjaGVkIHBhcmFtVGFncywgY29lcmNlOyBvdGhlcndpc2UgdXNlIHRoZSBhcmdzJyBvd24gdGFncy5cbiAgY29uc3QganNBcmdzID0gYXJncy5tYXAoKGEsIGkpID0+IHtcbiAgICBjb25zdCB0YWcgPSByZWMucGFyYW1UYWdzW2ldID8/IGEudGFnO1xuICAgIHJldHVybiBmcmFtZVNsb3RUb0pzVmFsdWUoeyB0YWcsIGxvOiBhLmxvIH0pO1xuICB9KTtcbiAgbGV0IHJlc3VsdDtcbiAgdHJ5IHtcbiAgICByZXN1bHQgPSByZWMuY2FsbGFibGUoLi4uanNBcmdzKTtcbiAgfSBjYXRjaCAoZSkge1xuICAgIGlmIChlICYmIHR5cGVvZiBlID09PSBcIm9iamVjdFwiICYmIFwidGFnXCIgaW4gZSAmJiBcIm1lc3NhZ2VcIiBpbiBlKSB0aHJvdyBlO1xuICAgIGNvbnN0IG1zZyA9IGUgJiYgZS5tZXNzYWdlID8gU3RyaW5nKGUubWVzc2FnZSkgOiBTdHJpbmcoZSk7XG4gICAgdGhyb3cgZXJyKEhPU1RfRVJSX1RSQVAsIGBob3N0LWNhbGw6ICR7bXNnfWAsIEhPU1RfVFJBUF9PVEhFUik7XG4gIH1cbiAgLy8gTm9ybWFsaXNlOiBXZWJBc3NlbWJseSBmdW5jcyByZXR1cm4gYHVuZGVmaW5lZGAgKDAgcmVzdWx0cyksXG4gIC8vIHNjYWxhciAoMSByZXN1bHQpLCBvciBhcnJheSAobXVsdGktdmFsdWUgd2l0aCBtdWx0aS12YWx1ZSBmZWF0dXJlKS5cbiAgbGV0IHJlc3VsdEFycjtcbiAgaWYgKHJlc3VsdCA9PT0gdW5kZWZpbmVkKSByZXN1bHRBcnIgPSBbXTtcbiAgZWxzZSBpZiAoQXJyYXkuaXNBcnJheShyZXN1bHQpKSByZXN1bHRBcnIgPSByZXN1bHQ7XG4gIGVsc2UgcmVzdWx0QXJyID0gW3Jlc3VsdF07XG4gIC8vIEZhbGxiYWNrIHRhZyBpbmZlcmVuY2U6IHdoZW4gYHJlYy5yZXN1bHRUYWdzYCBpcyBlbXB0eSAoTm9kZSBsYWNrc1xuICAvLyB0aGUgd2FzbS10eXBlLXJlZmxlY3Rpb24gQVBJIHRvIGludHJvc3BlY3QgYSBjb3JlLVdhc20gZXhwb3J0J3NcbiAgLy8gc2lnbmF0dXJlIGF0IHJlc3QpLCBpbmZlciBmcm9tIHRoZSBKUyB2YWx1ZSB0eXBlLiBTYW1lIGZhbGxiYWNrXG4gIC8vIHVzZWQgb24gdGhlIEpWTSBsYW5lJ3MgdHlwZWxlc3MtaW5zdGFuY2UtZXhwb3J0IHBhdGguXG4gIGNvbnN0IHNsb3RzID0gcmVzdWx0QXJyLm1hcCgodiwgaSkgPT4ge1xuICAgIGNvbnN0IHRhZyA9IHJlYy5yZXN1bHRUYWdzW2ldID8/IGluZmVyVmFsVGFnRnJvbUpzKHYpO1xuICAgIHJldHVybiBqc1ZhbHVlVG9GcmFtZVNsb3QodiwgdGFnKTtcbiAgfSk7XG4gIHJldHVybiBlbmNvZGVWYWx1ZUZyYW1lKHNsb3RzKTtcbn1cblxuZnVuY3Rpb24gaW5mZXJWYWxUYWdGcm9tSnModikge1xuICBpZiAodHlwZW9mIHYgPT09IFwiYmlnaW50XCIpIHJldHVybiBIT1NUX1ZUX0k2NDtcbiAgaWYgKHR5cGVvZiB2ID09PSBcIm51bWJlclwiKSB7XG4gICAgaWYgKE51bWJlci5pc0ludGVnZXIodikpIHJldHVybiBIT1NUX1ZUX0kzMjtcbiAgICByZXR1cm4gSE9TVF9WVF9GNjQ7XG4gIH1cbiAgcmV0dXJuIEhPU1RfVlRfSTMyO1xufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gaG9zdC1jcmVhdGUtaG9zdC1mdW5jLlxuLy9cbi8vIFRoZSBzeW50aGVzaXNlZCBmdW5jJ3MgdHJhbXBvbGluZSByb3V0ZXMgY2FsbHMgYmFjayBpbnRvIHRoZSBndWVzdFxuLy8gdmlhIG9uZSBvZiB0d28gY2hhbm5lbHM6XG4vL1xuLy8gICAqIENNLW5hdGl2ZSAocHJlZmVycmVkKTogYHdhc21vczpob3N0L2VtYmVkZGVyLWFwaUAwLjEuMGAncyBuZXdcbi8vICAgICBgZGlzcGF0Y2gtaG9zdC1jYWxsYmFjayhjYWxsYmFjay1pZDogdTY0LCBhcmdzLWZyYW1lOiBsaXN0PHU4Pilcbi8vICAgICAtPiByZXN1bHQ8bGlzdDx1OD4sIGVycm9yPmAgV0lUIGV4cG9ydCAoVGFzayA2MUIsIHdhc20tY20gY29tbWl0XG4vLyAgICAgYGZmYzhiOWNgKS4gVGhlIE5vZGUgbG9hZGVyIHdyYXBzIHRoZSByYXcgY29yZS1XYXNtIGV4cG9ydCB3aXRoXG4vLyAgICAgYSBDYW5vbmljYWwtQUJJIGFkYXB0ZXIgdGhhdCBsaWZ0cy9sb3dlcnMgdGhlIHR3byBgbGlzdDx1OD5gIC9cbi8vICAgICBgZXJyb3JgIGJvdW5kYXJpZXMgYW5kIHJlZ2lzdGVycyB0aGUgd3JhcHBlZCBjbG9zdXJlIHZpYVxuLy8gICAgIGByZWdpc3RlckRpc3BhdGNoSG9zdENhbGxiYWNrYCBiZWxvdy4gVGhpcyBpcyB0aGUgY2hhbm5lbFxuLy8gICAgIFdJVC1uYXRpdmUgZW1iZWRkZXJzIChKVk0ncyBgSnZtVHJhbnNwb3J0UHJpbWl0aXZlc2AsIHRoZSBSdXN0XG4vLyAgICAgQ00gaG9zdCkgYWxzbyByb3V0ZSB0aHJvdWdoLlxuLy9cbi8vICAgKiBSYXctZXh0ZXJuIChmYWxsYmFjayk6IHRoZSBpbm5lciBjb3JlLW1vZHVsZSBleHBvcnRcbi8vICAgICBgd2FzbWNtX2Rpc3BhdGNoX2hvc3RfZnVuY2AsIGNhcHR1cmVkIGF0IGBXZWJBc3NlbWJseS5pbnN0YW50aWF0ZWBcbi8vICAgICB0aW1lLiBOb2RlIHVuaXF1ZWx5IGNhbiByZWFjaCB0aGlzIGJlY2F1c2UgaXRzXG4vLyAgICAgYFdlYkFzc2VtYmx5Lkluc3RhbmNlYCBleHBvc2VzIGV2ZXJ5IGNvcmUgZXhwb3J0IGRpcmVjdGx5LCBidXRcbi8vICAgICB0aGUgZmFsbGJhY2sgZXhpc3RzIG9ubHkgZm9yIGRlZmVuY2UtaW4tZGVwdGggXHUyMDE0IHRoZSBDTS1uYXRpdmVcbi8vICAgICBwYXRoIGlzIHRoZSBhcmNoaXRlY3R1cmFsbHkgc2FuY3Rpb25lZCByb3V0ZS5cbi8vXG4vLyBCb3RoIHdpcmVzIHNoYXJlIHRoZSBleGFjdCBzYW1lIHZhbHVlLWZyYW1lIGNvZGVjIChUYXNrIDYxQiBndWVzdC1cbi8vIHNpZGUgaW1wbCBtaXJyb3JzIGB3YXNtY21fZGlzcGF0Y2hfaG9zdF9mdW5jYCB2ZXJiYXRpbSkgYW5kIHRoZVxuLy8gc2FtZSBgaG9zdF9mdW5jX3JlZ2lzdHJ5YCBzaW5nbGV0b24gb24gdGhlIGd1ZXN0IHNpZGUuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG4vLyB3YXNtY21fZGlzcGF0Y2hfaG9zdF9mdW5jIHNpZ25hdHVyZSBwZXIgdGhlIHJ1bnRpbWUtZ3Vlc3Q6XG4vLyAgIChpNjQgY2FsbGJhY2tfaWQsIGkzMiBhcmdzX2ZyYW1lX3B0ciwgaTMyIGFyZ3NfZnJhbWVfbGVuLFxuLy8gICAgaTMyIG91dF9yZXN1bHRfcHRyX3Nsb3QsIGkzMiBvdXRfcmVzdWx0X2xlbl9zbG90LFxuLy8gICAgaTMyIG91dF9lcnJfcHRyKSAtPiBpMzJcbi8vXG4vLyBSZXR1cm5lZCBpMzIgaXMgdW51c2VkIHdoZW4gdGhlIGVyciBzbG90IGlzIG5vbi16ZXJvOyB0aGUgZ3Vlc3Rcbi8vIHNpZ25hbHMgc3VjY2VzcyBieSBsZWF2aW5nIHRoZSBlcnIgc2xvdCdzIHRhZyBhdCBIT1NUX09LICgwKS4gVGhlXG4vLyByZXN1bHQgZnJhbWUgbGl2ZXMgYXQgKCpvdXRfcmVzdWx0X3B0cl9zbG90LCAqb3V0X3Jlc3VsdF9sZW5fc2xvdCkuXG5cbmZ1bmN0aW9uIGRlY29kZUZ1bmNUeXBlKHR5KSB7XG4gIGNvbnN0IGJ5dGVzID0gdHkgaW5zdGFuY2VvZiBVaW50OEFycmF5ID8gdHkgOiBuZXcgVWludDhBcnJheSh0eSk7XG4gIGlmIChieXRlcy5sZW5ndGggPCA4KSB7XG4gICAgdGhyb3cgZXJyKEhPU1RfRVJSX0lOVkFMSUQsIFwiaG9zdC1jcmVhdGUtaG9zdC1mdW5jOiB0eXBlIGJ1ZmZlciB0b28gc2hvcnRcIik7XG4gIH1cbiAgY29uc3QgZHYgPSBuZXcgRGF0YVZpZXcoYnl0ZXMuYnVmZmVyLCBieXRlcy5ieXRlT2Zmc2V0LCBieXRlcy5ieXRlTGVuZ3RoKTtcbiAgY29uc3QgblBhcmFtcyA9IGR2LmdldFVpbnQzMigwLCB0cnVlKTtcbiAgY29uc3QgblJlc3VsdHMgPSBkdi5nZXRVaW50MzIoNCwgdHJ1ZSk7XG4gIGlmIChieXRlcy5sZW5ndGggPCA4ICsgblBhcmFtcyArIG5SZXN1bHRzKSB7XG4gICAgdGhyb3cgZXJyKEhPU1RfRVJSX0lOVkFMSUQsIFwiaG9zdC1jcmVhdGUtaG9zdC1mdW5jOiB0eXBlIGJ1ZmZlciB0cnVuY2F0ZWRcIik7XG4gIH1cbiAgY29uc3QgcGFyYW1UYWdzID0gQXJyYXkuZnJvbShieXRlcy5zdWJhcnJheSg4LCA4ICsgblBhcmFtcykpO1xuICBjb25zdCByZXN1bHRUYWdzID0gQXJyYXkuZnJvbShieXRlcy5zdWJhcnJheSg4ICsgblBhcmFtcywgOCArIG5QYXJhbXMgKyBuUmVzdWx0cykpO1xuICByZXR1cm4geyBwYXJhbVRhZ3MsIHJlc3VsdFRhZ3MgfTtcbn1cblxuLyoqXG4gKiBDTS1uYXRpdmUgcmUtZW50cnkgaG9vay4gUG9wdWxhdGVkIGJ5IHRoZSBsb2FkZXIgb25jZSB0aGUgcmF3XG4gKiBydW50aW1lLWd1ZXN0IG1vZHVsZSBoYXMgYmVlbiBpbnN0YW50aWF0ZWQuIFRoZSBsb2FkZXIgd3JhcHMgdGhlXG4gKiByYXcgY29yZS1XYXNtIGV4cG9ydFxuICogICB3YXNtb3M6aG9zdC9lbWJlZGRlci1hcGlAMC4xLjAjZGlzcGF0Y2gtaG9zdC1jYWxsYmFja1xuICogd2l0aCBhIENhbm9uaWNhbC1BQkkgYWRhcHRlciB0aGF0IGxpZnRzIHRoZSBgbGlzdDx1OD5gIHJldHVybiBhbmRcbiAqIGxvd2VycyBgbGlzdDx1OD5gIHBhcmFtcywgc28gdGhlIGNsb3N1cmUgcGFzc2VkIHRvIHRoaXMgZnVuY3Rpb25cbiAqIHNwZWFrcyB0aGUgc2FtZSBzaGFwZSBhcyB0aGUgV0lUIGZyZWUgZnVuY3Rpb246XG4gKlxuICogICAoY2FsbGJhY2tJZDogYmlnaW50LCBhcmdzRnJhbWU6IFVpbnQ4QXJyYXkpIC0+IFVpbnQ4QXJyYXlcbiAqIHRocm93cyBhbiBFcnJvciB3aG9zZSBgLm1lc3NhZ2VgIGNhcnJpZXMgdGhlIFdJVCBgZXJyb3IubWVzc2FnZWBcbiAqIG9uIHRoZSBgRXJyYCBicmFuY2guXG4gKi9cbmxldCBkaXNwYXRjaEhvc3RDYWxsYmFja0NtID0gbnVsbDtcbmV4cG9ydCBmdW5jdGlvbiByZWdpc3RlckRpc3BhdGNoSG9zdENhbGxiYWNrKGZuKSB7XG4gIGlmICh0eXBlb2YgZm4gIT09IFwiZnVuY3Rpb25cIikge1xuICAgIHRocm93IG5ldyBFcnJvcihcbiAgICAgIFwicmVnaXN0ZXJEaXNwYXRjaEhvc3RDYWxsYmFjazogZXhwZWN0ZWQgdGhlIHdyYXBwZWQgXCIgK1xuICAgICAgICBcIndhc21vczpob3N0L2VtYmVkZGVyLWFwaUAwLjEuMCNkaXNwYXRjaC1ob3N0LWNhbGxiYWNrIGNsb3N1cmVcIixcbiAgICApO1xuICB9XG4gIGRpc3BhdGNoSG9zdENhbGxiYWNrQ20gPSBmbjtcbn1cblxuZnVuY3Rpb24gaW52b2tlVmlhQ21EaXNwYXRjaChjYWxsYmFja0lkLCBhcmdzRnJhbWUsIHBhcmFtVGFncywgcmVzdWx0VGFncykge1xuICBsZXQgcmVzdWx0Qnl0ZXM7XG4gIHRyeSB7XG4gICAgcmVzdWx0Qnl0ZXMgPSBkaXNwYXRjaEhvc3RDYWxsYmFja0NtKFxuICAgICAgQmlnSW50LmFzVWludE4oNjQsIGNhbGxiYWNrSWQpLFxuICAgICAgYXJnc0ZyYW1lLFxuICAgICk7XG4gIH0gY2F0Y2ggKGUpIHtcbiAgICAvLyBUaGUgbG9hZGVyJ3MgQ2Fub25pY2FsLUFCSSB3cmFwcGVyIHN1cmZhY2VzIHRoZSBXSVQgYGVycm9yYFxuICAgIC8vIHJlY29yZCBvbiBgLnBheWxvYWRgIChiZXN0LWVmZm9ydCkuIE5vcm1hbGlzZSB0byBhIGxlZ2libGVcbiAgICAvLyBFcnJvciBjYXJyeWluZyBgY29kZWAgKyBgbWVzc2FnZWAuXG4gICAgY29uc3QgcGF5bG9hZCA9IGUgJiYgZS5wYXlsb2FkID8gZS5wYXlsb2FkIDogZTtcbiAgICBjb25zdCBjb2RlID0gcGF5bG9hZCAmJiBwYXlsb2FkLmNvZGUgPyBwYXlsb2FkLmNvZGUgOiBcIm90aGVyXCI7XG4gICAgY29uc3QgbXNnID0gcGF5bG9hZCAmJiBwYXlsb2FkLm1lc3NhZ2UgPyBwYXlsb2FkLm1lc3NhZ2UgOiBTdHJpbmcocGF5bG9hZCk7XG4gICAgdGhyb3cgbmV3IEVycm9yKFxuICAgICAgYGhvc3QtY3JlYXRlLWhvc3QtZnVuYyB0cmFtcG9saW5lIChDTSBkaXNwYXRjaCk6ICR7Y29kZX06ICR7bXNnfWAsXG4gICAgKTtcbiAgfVxuICBjb25zdCBieXRlcyA9XG4gICAgcmVzdWx0Qnl0ZXMgaW5zdGFuY2VvZiBVaW50OEFycmF5ID8gcmVzdWx0Qnl0ZXMgOiBuZXcgVWludDhBcnJheShyZXN1bHRCeXRlcyk7XG4gIGlmIChieXRlcy5sZW5ndGggPT09IDApIHJldHVybiB1bmRlZmluZWQ7XG4gIGNvbnN0IHJlc3VsdHMgPSBkZWNvZGVWYWx1ZUZyYW1lKGJ5dGVzKTtcbiAgY29uc3QganNSZXN1bHRzID0gcmVzdWx0cy5tYXAoKHMsIGkpID0+XG4gICAgZnJhbWVTbG90VG9Kc1ZhbHVlKHsgdGFnOiByZXN1bHRUYWdzW2ldID8/IHMudGFnLCBsbzogcy5sbyB9KSxcbiAgKTtcbiAgaWYgKGpzUmVzdWx0cy5sZW5ndGggPT09IDApIHJldHVybiB1bmRlZmluZWQ7XG4gIGlmIChqc1Jlc3VsdHMubGVuZ3RoID09PSAxKSByZXR1cm4ganNSZXN1bHRzWzBdO1xuICByZXR1cm4ganNSZXN1bHRzO1xufVxuXG5mdW5jdGlvbiBpbnZva2VWaWFSYXdEaXNwYXRjaChjYWxsYmFja0lkLCBhcmdzRnJhbWUsIHJlc3VsdFRhZ3MpIHtcbiAgaWYgKCFndWVzdERpc3BhdGNoSG9zdEZ1bmMgfHwgIWd1ZXN0UmVhbGxvYyB8fCAhZ3Vlc3RNZW1vcnkpIHtcbiAgICB0aHJvdyBuZXcgRXJyb3IoXG4gICAgICBcImhvc3QtY3JlYXRlLWhvc3QtZnVuYyB0cmFtcG9saW5lOiBubyBkaXNwYXRjaCBjaGFubmVsIGF2YWlsYWJsZSBcdTIwMTQgXCIgK1xuICAgICAgICBcIm5laXRoZXIgdGhlIENNLW5hdGl2ZSBkaXNwYXRjaC1ob3N0LWNhbGxiYWNrIChsb2FkZXIgc2hvdWxkIGNhbGwgXCIgK1xuICAgICAgICBcInJlZ2lzdGVyRGlzcGF0Y2hIb3N0Q2FsbGJhY2sgYXQgYXR0YWNoIHRpbWUpIG5vciB0aGUgcmF3LWV4dGVybiBcIiArXG4gICAgICAgIFwid2FzbWNtX2Rpc3BhdGNoX2hvc3RfZnVuYyBleHBvcnQgKGxvYWRlciB3aXJlcyB2aWEgc2V0R3Vlc3RNZW1vcnkpIFwiICtcbiAgICAgICAgXCJpcyBib3VuZFwiLFxuICAgICk7XG4gIH1cbiAgY29uc3QgYXJnc0xlbiA9IGFyZ3NGcmFtZS5sZW5ndGg7XG4gIGNvbnN0IGFyZ3NQdHIgPSBhcmdzTGVuID09PSAwID8gMCA6IGd1ZXN0UmVhbGxvYygwLCAwLCA4LCBhcmdzTGVuKTtcbiAgaWYgKGFyZ3NMZW4gIT09IDAgJiYgYXJnc1B0ciA9PT0gMCkge1xuICAgIHRocm93IG5ldyBFcnJvcihcImhvc3QtY3JlYXRlLWhvc3QtZnVuYyB0cmFtcG9saW5lOiBndWVzdCBjYWJpX3JlYWxsb2MgZmFpbGVkXCIpO1xuICB9XG4gIGlmIChhcmdzTGVuICE9PSAwKSB7XG4gICAgbmV3IFVpbnQ4QXJyYXkoZ3Vlc3RNZW1vcnkuYnVmZmVyKS5zZXQoYXJnc0ZyYW1lLCBhcmdzUHRyKTtcbiAgfVxuICAvLyBDb250aWd1b3VzIHNjcmF0Y2g6IFs0IHJlc3VsdF9wdHIgfCA0IHJlc3VsdF9sZW4gfCAxNiBlcnJdLlxuICBjb25zdCBzY3JhdGNoTGVuID0gNCArIDQgKyAxNjtcbiAgY29uc3Qgc2NyYXRjaFB0ciA9IGd1ZXN0UmVhbGxvYygwLCAwLCA0LCBzY3JhdGNoTGVuKTtcbiAgaWYgKHNjcmF0Y2hQdHIgPT09IDApIHtcbiAgICB0aHJvdyBuZXcgRXJyb3IoXG4gICAgICBcImhvc3QtY3JlYXRlLWhvc3QtZnVuYyB0cmFtcG9saW5lOiBndWVzdCBjYWJpX3JlYWxsb2MgZmFpbGVkIGZvciBzY3JhdGNoIHNsb3RzXCIsXG4gICAgKTtcbiAgfVxuICBuZXcgVWludDhBcnJheShndWVzdE1lbW9yeS5idWZmZXIsIHNjcmF0Y2hQdHIsIHNjcmF0Y2hMZW4pLmZpbGwoMCk7XG4gIGNvbnN0IG91dFJlc3VsdFB0clNsb3QgPSBzY3JhdGNoUHRyO1xuICBjb25zdCBvdXRSZXN1bHRMZW5TbG90ID0gc2NyYXRjaFB0ciArIDQ7XG4gIGNvbnN0IG91dEVyclB0ciA9IHNjcmF0Y2hQdHIgKyA4O1xuICB0cnkge1xuICAgIGd1ZXN0RGlzcGF0Y2hIb3N0RnVuYyhcbiAgICAgIEJpZ0ludC5hc1VpbnROKDY0LCBjYWxsYmFja0lkKSxcbiAgICAgIGFyZ3NQdHIsXG4gICAgICBhcmdzTGVuLFxuICAgICAgb3V0UmVzdWx0UHRyU2xvdCxcbiAgICAgIG91dFJlc3VsdExlblNsb3QsXG4gICAgICBvdXRFcnJQdHIsXG4gICAgKTtcbiAgfSBjYXRjaCAoZSkge1xuICAgIHRocm93IG5ldyBFcnJvcihcbiAgICAgIGBob3N0LWNyZWF0ZS1ob3N0LWZ1bmMgdHJhbXBvbGluZTogd2FzbWNtX2Rpc3BhdGNoX2hvc3RfZnVuYyB0cmFwOiAke2UgJiYgZS5tZXNzYWdlID8gZS5tZXNzYWdlIDogZX1gLFxuICAgICk7XG4gIH1cbiAgY29uc3QgZ3Vlc3REdiA9IG5ldyBEYXRhVmlldyhndWVzdE1lbW9yeS5idWZmZXIpO1xuICBjb25zdCBlcnJUYWcgPSBndWVzdER2LmdldFVpbnQzMihvdXRFcnJQdHIsIHRydWUpO1xuICBpZiAoZXJyVGFnICE9PSAwKSB7XG4gICAgY29uc3QgbXNnUHRyID0gZ3Vlc3REdi5nZXRVaW50MzIob3V0RXJyUHRyICsgNCwgdHJ1ZSk7XG4gICAgY29uc3QgbXNnTGVuID0gZ3Vlc3REdi5nZXRVaW50MzIob3V0RXJyUHRyICsgOCwgdHJ1ZSk7XG4gICAgY29uc3QgdHJhcFN1YiA9IGd1ZXN0RHYuZ2V0VWludDMyKG91dEVyclB0ciArIDEyLCB0cnVlKTtcbiAgICBjb25zdCBtc2cgPSBtc2dMZW4gPT09IDAgPyBcIlwiIDogZ3Vlc3RSZWFkU3RyaW5nKG1zZ1B0ciwgbXNnTGVuKTtcbiAgICB0aHJvdyBuZXcgRXJyb3IoXG4gICAgICBgaG9zdC1jcmVhdGUtaG9zdC1mdW5jIHRyYW1wb2xpbmU6IGd1ZXN0IHJldHVybmVkIGVyciB0YWc9JHtlcnJUYWd9IHRyYXA9JHt0cmFwU3VifSBtc2c9JHttc2d9YCxcbiAgICApO1xuICB9XG4gIGNvbnN0IHJlc1B0ciA9IGd1ZXN0RHYuZ2V0VWludDMyKG91dFJlc3VsdFB0clNsb3QsIHRydWUpO1xuICBjb25zdCByZXNMZW4gPSBndWVzdER2LmdldFVpbnQzMihvdXRSZXN1bHRMZW5TbG90LCB0cnVlKTtcbiAgaWYgKHJlc0xlbiA9PT0gMCkgcmV0dXJuIHVuZGVmaW5lZDtcbiAgY29uc3QgYnl0ZXMgPSBuZXcgVWludDhBcnJheShndWVzdE1lbW9yeS5idWZmZXIsIHJlc1B0ciwgcmVzTGVuKS5zbGljZSgpO1xuICBjb25zdCByZXN1bHRzID0gZGVjb2RlVmFsdWVGcmFtZShieXRlcyk7XG4gIGNvbnN0IGpzUmVzdWx0cyA9IHJlc3VsdHMubWFwKChzLCBpKSA9PlxuICAgIGZyYW1lU2xvdFRvSnNWYWx1ZSh7IHRhZzogcmVzdWx0VGFnc1tpXSA/PyBzLnRhZywgbG86IHMubG8gfSksXG4gICk7XG4gIGlmIChqc1Jlc3VsdHMubGVuZ3RoID09PSAwKSByZXR1cm4gdW5kZWZpbmVkO1xuICBpZiAoanNSZXN1bHRzLmxlbmd0aCA9PT0gMSkgcmV0dXJuIGpzUmVzdWx0c1swXTtcbiAgcmV0dXJuIGpzUmVzdWx0cztcbn1cblxuZXhwb3J0IGZ1bmN0aW9uIGhvc3RDcmVhdGVIb3N0RnVuYyhjYWxsYmFja0lkLCB0eSkge1xuICBjb25zdCB7IHBhcmFtVGFncywgcmVzdWx0VGFncyB9ID0gZGVjb2RlRnVuY1R5cGUodHkpO1xuICBjb25zdCBjYWxsYWJsZSA9ICguLi5hcmdzKSA9PiB7XG4gICAgLy8gRW5jb2RlIGFyZ3MgZnJhbWUgXHUyMDE0IHNoYXBlIG1hdGNoZXMgdGhlIGd1ZXN0LXNpZGUgZGVjb2RlciBpblxuICAgIC8vIGBjcmF0ZXMvd2FzbWNtLXJ1bnRpbWUtZ3Vlc3Qvc3JjL2V4cG9ydHMucnM6OmRlY29kZV92YWx1ZV9mcmFtZWBcbiAgICAvLyAocmF3IHdpcmUpIGFuZCBgd2l0X2JpbmRpbmdzLnJzOjpHdWVzdDo6ZGlzcGF0Y2hfaG9zdF9jYWxsYmFja2BcbiAgICAvLyAoQ00gd2lyZSBcdTIwMTQgc2FtZSAyNC1ieXRlLXN0cmlkZSBsYXlvdXQpLlxuICAgIGNvbnN0IHNsb3RzID0gYXJncy5tYXAoKHYsIGkpID0+XG4gICAgICBqc1ZhbHVlVG9GcmFtZVNsb3QodiwgcGFyYW1UYWdzW2ldID8/IEhPU1RfVlRfSTMyKSxcbiAgICApO1xuICAgIGNvbnN0IGFyZ3NGcmFtZSA9IGVuY29kZVZhbHVlRnJhbWUoc2xvdHMpO1xuICAgIGlmIChkaXNwYXRjaEhvc3RDYWxsYmFja0NtICE9PSBudWxsKSB7XG4gICAgICByZXR1cm4gaW52b2tlVmlhQ21EaXNwYXRjaChjYWxsYmFja0lkLCBhcmdzRnJhbWUsIHBhcmFtVGFncywgcmVzdWx0VGFncyk7XG4gICAgfVxuICAgIHJldHVybiBpbnZva2VWaWFSYXdEaXNwYXRjaChjYWxsYmFja0lkLCBhcmdzRnJhbWUsIHJlc3VsdFRhZ3MpO1xuICB9O1xuICBjb25zdCBmdW5jUmVjID0ge1xuICAgIGtpbmQ6IFwiY2FsbGJhY2tcIixcbiAgICBjYWxsYWJsZSxcbiAgICBwYXJhbVRhZ3MsXG4gICAgcmVzdWx0VGFncyxcbiAgICBjYWxsYmFja0lkLFxuICB9O1xuICBjb25zdCBoYW5kbGUgPSBmdW5jcy5pbnNlcnQoZnVuY1JlYyk7XG4gIGZ1bmNSZWNzLnNldChoYW5kbGUsIGZ1bmNSZWMpO1xuICByZXR1cm4gaGFuZGxlO1xufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gTWVtb3J5IG9wcy5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG5cbi8qKlxuICogRW5jb2RlIGEgV2ViQXNzZW1ibHkuTWVtb3J5IGRlc2NyaXB0b3IgcGVyIHRoZSB3aXJlOlxuICogICB1NjQgbWluIHwgdTY0IG1heCB8IHU4IGhhc19tYXggfCB1OCBzaGFyZWQgfCB1OCBpczY0IHwgNSBwYWRcbiAqICgyNCBieXRlcykuXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBob3N0TWVtb3J5VHlwZU9mKG1lbW9yeUhhbmRsZSkge1xuICBjb25zdCByZWMgPSBtZW1vcmllcy5nZXQobWVtb3J5SGFuZGxlKTtcbiAgaWYgKCFyZWMpIHJldHVybiBuZXcgVWludDhBcnJheSgpO1xuICBjb25zdCBidWYgPSBuZXcgVWludDhBcnJheSgyNCk7XG4gIGNvbnN0IGR2ID0gbmV3IERhdGFWaWV3KGJ1Zi5idWZmZXIpO1xuICAvLyBOb2RlJ3MgV2ViQXNzZW1ibHkuTWVtb3J5IGRvZXNuJ3QgZXhwb3NlIGRlY2xhcmVkIG1pbi9tYXggdmlhIGFueVxuICAvLyBBUEk7IHRoZSBydW50aW1lIC5idWZmZXIuYnl0ZUxlbmd0aCBnaXZlcyBjdXJyZW50IHNpemUuIEZvclxuICAvLyBndWVzdC1zdXBwbGllZCBtZW1vcmllcyB3ZSBjYW4gb25seSByZXBvcnQgdGhlIGN1cnJlbnQgcGFnZSBjb3VudFxuICAvLyBhcyBgbWluYC4gYHNoYXJlZGAgaXMgaW5mZXJyZWQgZnJvbSBgU2hhcmVkQXJyYXlCdWZmZXJgLlxuICBjb25zdCBwYWdlcyA9IEJpZ0ludChyZWMubWVtb3J5LmJ1ZmZlci5ieXRlTGVuZ3RoIC8gNjU1MzYpO1xuICBkdi5zZXRCaWdVaW50NjQoMCwgcGFnZXMsIHRydWUpO1xuICBkdi5zZXRCaWdVaW50NjQoOCwgMG4sIHRydWUpOyAvLyBtYXggdW5rbm93blxuICBidWZbMTZdID0gMDsgLy8gaGFzX21heFxuICBidWZbMTddID0gdHlwZW9mIFNoYXJlZEFycmF5QnVmZmVyICE9PSBcInVuZGVmaW5lZFwiICYmXG4gICAgcmVjLm1lbW9yeS5idWZmZXIgaW5zdGFuY2VvZiBTaGFyZWRBcnJheUJ1ZmZlclxuICAgID8gMVxuICAgIDogMDtcbiAgYnVmWzE4XSA9IDA7IC8vIGlzNjQgXHUyMDE0IE5vZGUgZG9lc24ndCB5ZXQgZGlzdGluZ3Vpc2ggbWVtb3J5NjQgb24gdGhlIGJhc2UgQVBJXG4gIHJldHVybiBidWY7XG59XG5cbmV4cG9ydCBmdW5jdGlvbiBob3N0TWVtb3J5U2l6ZVBhZ2VzKG1lbW9yeUhhbmRsZSkge1xuICBjb25zdCByZWMgPSBtZW1vcmllcy5nZXQobWVtb3J5SGFuZGxlKTtcbiAgaWYgKCFyZWMpIHJldHVybiAwbjtcbiAgcmV0dXJuIEJpZ0ludChyZWMubWVtb3J5LmJ1ZmZlci5ieXRlTGVuZ3RoIC8gNjU1MzYpO1xufVxuXG5leHBvcnQgZnVuY3Rpb24gaG9zdE1lbW9yeUdyb3cobWVtb3J5SGFuZGxlLCBkZWx0YVBhZ2VzKSB7XG4gIGNvbnN0IHJlYyA9IG1lbW9yaWVzLmdldChtZW1vcnlIYW5kbGUpO1xuICBpZiAoIXJlYykgdGhyb3cgZXJyKEhPU1RfRVJSX0lOVkFMSURfSEFORExFLCBcImhvc3QtbWVtb3J5LWdyb3c6IGludmFsaWQgaGFuZGxlXCIpO1xuICB0cnkge1xuICAgIGNvbnN0IHByZXYgPSByZWMubWVtb3J5Lmdyb3coTnVtYmVyKGRlbHRhUGFnZXMpKTtcbiAgICByZXR1cm4gQmlnSW50KHByZXYpO1xuICB9IGNhdGNoIChlKSB7XG4gICAgY29uc3QgbXNnID0gZSAmJiBlLm1lc3NhZ2UgPyBTdHJpbmcoZS5tZXNzYWdlKSA6IFN0cmluZyhlKTtcbiAgICB0aHJvdyBlcnIoSE9TVF9FUlJfSU8sIGBob3N0LW1lbW9yeS1ncm93OiAke21zZ31gKTtcbiAgfVxufVxuXG5leHBvcnQgZnVuY3Rpb24gaG9zdE1lbW9yeVJlYWQobWVtb3J5SGFuZGxlLCBvZmZzZXQsIGxlbmd0aCkge1xuICBjb25zdCByZWMgPSBtZW1vcmllcy5nZXQobWVtb3J5SGFuZGxlKTtcbiAgaWYgKCFyZWMpIHRocm93IGVycihIT1NUX0VSUl9JTlZBTElEX0hBTkRMRSwgXCJob3N0LW1lbW9yeS1yZWFkOiBpbnZhbGlkIGhhbmRsZVwiKTtcbiAgY29uc3Qgb2ZmID0gTnVtYmVyKG9mZnNldCk7XG4gIGNvbnN0IGxlbiA9IE51bWJlcihsZW5ndGgpO1xuICBjb25zdCBidWYgPSBuZXcgVWludDhBcnJheShyZWMubWVtb3J5LmJ1ZmZlcik7XG4gIGlmIChvZmYgPCAwIHx8IG9mZiArIGxlbiA+IGJ1Zi5sZW5ndGgpIHtcbiAgICB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRCwgYGhvc3QtbWVtb3J5LXJlYWQ6IG91dCBvZiBib3VuZHMgb2ZmPSR7b2ZmfSBsZW49JHtsZW59YCk7XG4gIH1cbiAgcmV0dXJuIGJ1Zi5zbGljZShvZmYsIG9mZiArIGxlbik7XG59XG5cbmV4cG9ydCBmdW5jdGlvbiBob3N0TWVtb3J5V3JpdGUobWVtb3J5SGFuZGxlLCBvZmZzZXQsIHNyYykge1xuICBjb25zdCByZWMgPSBtZW1vcmllcy5nZXQobWVtb3J5SGFuZGxlKTtcbiAgaWYgKCFyZWMpIHRocm93IGVycihIT1NUX0VSUl9JTlZBTElEX0hBTkRMRSwgXCJob3N0LW1lbW9yeS13cml0ZTogaW52YWxpZCBoYW5kbGVcIik7XG4gIGNvbnN0IG9mZiA9IE51bWJlcihvZmZzZXQpO1xuICBjb25zdCBieXRlcyA9IHNyYyBpbnN0YW5jZW9mIFVpbnQ4QXJyYXkgPyBzcmMgOiBuZXcgVWludDhBcnJheShzcmMpO1xuICBjb25zdCBidWYgPSBuZXcgVWludDhBcnJheShyZWMubWVtb3J5LmJ1ZmZlcik7XG4gIGlmIChvZmYgPCAwIHx8IG9mZiArIGJ5dGVzLmxlbmd0aCA+IGJ1Zi5sZW5ndGgpIHtcbiAgICB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRCwgYGhvc3QtbWVtb3J5LXdyaXRlOiBvdXQgb2YgYm91bmRzIG9mZj0ke29mZn0gbGVuPSR7Ynl0ZXMubGVuZ3RofWApO1xuICB9XG4gIGJ1Zi5zZXQoYnl0ZXMsIG9mZik7XG59XG5cbmZ1bmN0aW9uIG1lbVJlYWQobWVtb3J5SGFuZGxlLCBvZmZzZXQsIHNpemUpIHtcbiAgY29uc3QgcmVjID0gbWVtb3JpZXMuZ2V0KG1lbW9yeUhhbmRsZSk7XG4gIGlmICghcmVjKSB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRF9IQU5ETEUsIFwiaG9zdC1tZW1vcnktcmVhZC0qOiBpbnZhbGlkIGhhbmRsZVwiKTtcbiAgY29uc3Qgb2ZmID0gTnVtYmVyKG9mZnNldCk7XG4gIGNvbnN0IGJ1ZiA9IHJlYy5tZW1vcnkuYnVmZmVyO1xuICBpZiAob2ZmIDwgMCB8fCBvZmYgKyBzaXplID4gYnVmLmJ5dGVMZW5ndGgpIHtcbiAgICB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRCwgYGhvc3QtbWVtb3J5LXJlYWQtKjogb3V0IG9mIGJvdW5kcyBvZmY9JHtvZmZ9YCk7XG4gIH1cbiAgcmV0dXJuIG5ldyBEYXRhVmlldyhidWYsIG9mZiwgc2l6ZSk7XG59XG5mdW5jdGlvbiBtZW1Xcml0ZShtZW1vcnlIYW5kbGUsIG9mZnNldCwgc2l6ZSkge1xuICBjb25zdCByZWMgPSBtZW1vcmllcy5nZXQobWVtb3J5SGFuZGxlKTtcbiAgaWYgKCFyZWMpIHRocm93IGVycihIT1NUX0VSUl9JTlZBTElEX0hBTkRMRSwgXCJob3N0LW1lbW9yeS13cml0ZS0qOiBpbnZhbGlkIGhhbmRsZVwiKTtcbiAgY29uc3Qgb2ZmID0gTnVtYmVyKG9mZnNldCk7XG4gIGNvbnN0IGJ1ZiA9IHJlYy5tZW1vcnkuYnVmZmVyO1xuICBpZiAob2ZmIDwgMCB8fCBvZmYgKyBzaXplID4gYnVmLmJ5dGVMZW5ndGgpIHtcbiAgICB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRCwgYGhvc3QtbWVtb3J5LXdyaXRlLSo6IG91dCBvZiBib3VuZHMgb2ZmPSR7b2ZmfWApO1xuICB9XG4gIHJldHVybiBuZXcgRGF0YVZpZXcoYnVmLCBvZmYsIHNpemUpO1xufVxuXG5leHBvcnQgZnVuY3Rpb24gaG9zdE1lbW9yeVJlYWRVOChtZW1vcnlIYW5kbGUsIG9mZnNldCkge1xuICByZXR1cm4gbWVtUmVhZChtZW1vcnlIYW5kbGUsIG9mZnNldCwgMSkuZ2V0VWludDgoMCk7XG59XG5leHBvcnQgZnVuY3Rpb24gaG9zdE1lbW9yeVJlYWRVMTYobWVtb3J5SGFuZGxlLCBvZmZzZXQpIHtcbiAgcmV0dXJuIG1lbVJlYWQobWVtb3J5SGFuZGxlLCBvZmZzZXQsIDIpLmdldFVpbnQxNigwLCB0cnVlKTtcbn1cbmV4cG9ydCBmdW5jdGlvbiBob3N0TWVtb3J5UmVhZFUzMihtZW1vcnlIYW5kbGUsIG9mZnNldCkge1xuICByZXR1cm4gbWVtUmVhZChtZW1vcnlIYW5kbGUsIG9mZnNldCwgNCkuZ2V0VWludDMyKDAsIHRydWUpO1xufVxuZXhwb3J0IGZ1bmN0aW9uIGhvc3RNZW1vcnlSZWFkVTY0KG1lbW9yeUhhbmRsZSwgb2Zmc2V0KSB7XG4gIHJldHVybiBtZW1SZWFkKG1lbW9yeUhhbmRsZSwgb2Zmc2V0LCA4KS5nZXRCaWdVaW50NjQoMCwgdHJ1ZSk7XG59XG5leHBvcnQgZnVuY3Rpb24gaG9zdE1lbW9yeVJlYWRGMzIobWVtb3J5SGFuZGxlLCBvZmZzZXQpIHtcbiAgcmV0dXJuIG1lbVJlYWQobWVtb3J5SGFuZGxlLCBvZmZzZXQsIDQpLmdldEZsb2F0MzIoMCwgdHJ1ZSk7XG59XG5leHBvcnQgZnVuY3Rpb24gaG9zdE1lbW9yeVJlYWRGNjQobWVtb3J5SGFuZGxlLCBvZmZzZXQpIHtcbiAgcmV0dXJuIG1lbVJlYWQobWVtb3J5SGFuZGxlLCBvZmZzZXQsIDgpLmdldEZsb2F0NjQoMCwgdHJ1ZSk7XG59XG5leHBvcnQgZnVuY3Rpb24gaG9zdE1lbW9yeVdyaXRlVTgobWVtb3J5SGFuZGxlLCBvZmZzZXQsIHYpIHtcbiAgbWVtV3JpdGUobWVtb3J5SGFuZGxlLCBvZmZzZXQsIDEpLnNldFVpbnQ4KDAsIHYgJiAweGZmKTtcbn1cbmV4cG9ydCBmdW5jdGlvbiBob3N0TWVtb3J5V3JpdGVVMTYobWVtb3J5SGFuZGxlLCBvZmZzZXQsIHYpIHtcbiAgbWVtV3JpdGUobWVtb3J5SGFuZGxlLCBvZmZzZXQsIDIpLnNldFVpbnQxNigwLCB2ICYgMHhmZmZmLCB0cnVlKTtcbn1cbmV4cG9ydCBmdW5jdGlvbiBob3N0TWVtb3J5V3JpdGVVMzIobWVtb3J5SGFuZGxlLCBvZmZzZXQsIHYpIHtcbiAgbWVtV3JpdGUobWVtb3J5SGFuZGxlLCBvZmZzZXQsIDQpLnNldFVpbnQzMigwLCB2ID4+PiAwLCB0cnVlKTtcbn1cbmV4cG9ydCBmdW5jdGlvbiBob3N0TWVtb3J5V3JpdGVVNjQobWVtb3J5SGFuZGxlLCBvZmZzZXQsIHYpIHtcbiAgbWVtV3JpdGUobWVtb3J5SGFuZGxlLCBvZmZzZXQsIDgpLnNldEJpZ1VpbnQ2NCgwLCBCaWdJbnQuYXNVaW50Tig2NCwgdiksIHRydWUpO1xufVxuZXhwb3J0IGZ1bmN0aW9uIGhvc3RNZW1vcnlXcml0ZUYzMihtZW1vcnlIYW5kbGUsIG9mZnNldCwgdikge1xuICBtZW1Xcml0ZShtZW1vcnlIYW5kbGUsIG9mZnNldCwgNCkuc2V0RmxvYXQzMigwLCB2LCB0cnVlKTtcbn1cbmV4cG9ydCBmdW5jdGlvbiBob3N0TWVtb3J5V3JpdGVGNjQobWVtb3J5SGFuZGxlLCBvZmZzZXQsIHYpIHtcbiAgbWVtV3JpdGUobWVtb3J5SGFuZGxlLCBvZmZzZXQsIDgpLnNldEZsb2F0NjQoMCwgdiwgdHJ1ZSk7XG59XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBUYWJsZXMuXG4vL1xuLy8gV2lyZSBmb3IgdHlwZS1vZjpcbi8vICAgdTggZWxlbWVudCB8IHU4IGhhc19tYXggfCAyIHBhZCB8IHUzMiBtaW4gfCB1MzIgbWF4XG4vLyAoMTIgYnl0ZXMpLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuZXhwb3J0IGZ1bmN0aW9uIGhvc3RUYWJsZVR5cGVPZih0YWJsZUhhbmRsZSkge1xuICBjb25zdCByZWMgPSB0YWJsZXMuZ2V0KHRhYmxlSGFuZGxlKTtcbiAgaWYgKCFyZWMpIHJldHVybiBuZXcgVWludDhBcnJheSgpO1xuICBjb25zdCBidWYgPSBuZXcgVWludDhBcnJheSgxMik7XG4gIGNvbnN0IGR2ID0gbmV3IERhdGFWaWV3KGJ1Zi5idWZmZXIpO1xuICAvLyBOb2RlIGV4cG9zZXMgb25seSAubGVuZ3RoIGFuZCAuZ3JvdyBcdTIwMTQgbm8gZWxlbWVudC10eXBlIG9yIG1heC5cbiAgYnVmWzBdID0gSE9TVF9WVF9GVU5DUkVGOyAvLyBiZXN0LWVmZm9ydCBkZWZhdWx0XG4gIGJ1ZlsxXSA9IDA7IC8vIGhhc19tYXhcbiAgZHYuc2V0VWludDMyKDQsIHJlYy50YWJsZS5sZW5ndGggPj4+IDAsIHRydWUpO1xuICBkdi5zZXRVaW50MzIoOCwgMCwgdHJ1ZSk7XG4gIHJldHVybiBidWY7XG59XG5cbmV4cG9ydCBmdW5jdGlvbiBob3N0VGFibGVTaXplKHRhYmxlSGFuZGxlKSB7XG4gIGNvbnN0IHJlYyA9IHRhYmxlcy5nZXQodGFibGVIYW5kbGUpO1xuICBpZiAoIXJlYykgcmV0dXJuIDA7XG4gIHJldHVybiByZWMudGFibGUubGVuZ3RoID4+PiAwO1xufVxuXG5leHBvcnQgZnVuY3Rpb24gaG9zdFRhYmxlR3Jvdyh0YWJsZUhhbmRsZSwgZGVsdGEsIGluaXRUYWcsIF9sbywgX2hpKSB7XG4gIGNvbnN0IHJlYyA9IHRhYmxlcy5nZXQodGFibGVIYW5kbGUpO1xuICBpZiAoIXJlYykgdGhyb3cgZXJyKEhPU1RfRVJSX0lOVkFMSURfSEFORExFLCBcImhvc3QtdGFibGUtZ3JvdzogaW52YWxpZCBoYW5kbGVcIik7XG4gIHRyeSB7XG4gICAgY29uc3QgcHJldiA9IHJlYy50YWJsZS5ncm93KGRlbHRhID4+PiAwLCBudWxsKTtcbiAgICByZXR1cm4gcHJldiA+Pj4gMDtcbiAgfSBjYXRjaCAoZSkge1xuICAgIGNvbnN0IG1zZyA9IGUgJiYgZS5tZXNzYWdlID8gU3RyaW5nKGUubWVzc2FnZSkgOiBTdHJpbmcoZSk7XG4gICAgdGhyb3cgZXJyKEhPU1RfRVJSX0lPLCBgaG9zdC10YWJsZS1ncm93OiAke21zZ31gKTtcbiAgfVxufVxuXG5leHBvcnQgZnVuY3Rpb24gaG9zdFRhYmxlR2V0KHRhYmxlSGFuZGxlLCBpbmRleCkge1xuICBjb25zdCByZWMgPSB0YWJsZXMuZ2V0KHRhYmxlSGFuZGxlKTtcbiAgaWYgKCFyZWMpIHRocm93IGVycihIT1NUX0VSUl9JTlZBTElEX0hBTkRMRSwgXCJob3N0LXRhYmxlLWdldDogaW52YWxpZCBoYW5kbGVcIik7XG4gIHRyeSB7XG4gICAgY29uc3QgZWwgPSByZWMudGFibGUuZ2V0KGluZGV4ID4+PiAwKTtcbiAgICAvLyBFbmNvZGUgYXMgYSBzaW5nbGUgdmFsdWUtZnJhbWUgZW50cnk6IChmdW5jcmVmLCBob3N0IGhhbmRsZSAwIGlmIHVua25vd24pLlxuICAgIGNvbnN0IHNsb3QgPSB7IHRhZzogSE9TVF9WVF9GVU5DUkVGLCBsbzogZWwgPyAwbiA6IDBuIH07XG4gICAgcmV0dXJuIGVuY29kZVZhbHVlRnJhbWUoW3Nsb3RdKTtcbiAgfSBjYXRjaCAoZSkge1xuICAgIGNvbnN0IG1zZyA9IGUgJiYgZS5tZXNzYWdlID8gU3RyaW5nKGUubWVzc2FnZSkgOiBTdHJpbmcoZSk7XG4gICAgdGhyb3cgZXJyKEhPU1RfRVJSX0lOVkFMSUQsIGBob3N0LXRhYmxlLWdldDogJHttc2d9YCk7XG4gIH1cbn1cblxuZXhwb3J0IGZ1bmN0aW9uIGhvc3RUYWJsZVNldCh0YWJsZUhhbmRsZSwgaW5kZXgsIHZhbFRhZywgdmFsTG8sIF92YWxIaSkge1xuICBjb25zdCByZWMgPSB0YWJsZXMuZ2V0KHRhYmxlSGFuZGxlKTtcbiAgaWYgKCFyZWMpIHRocm93IGVycihIT1NUX0VSUl9JTlZBTElEX0hBTkRMRSwgXCJob3N0LXRhYmxlLXNldDogaW52YWxpZCBoYW5kbGVcIik7XG4gIGlmICh2YWxUYWcgIT09IEhPU1RfVlRfRlVOQ1JFRiAmJiB2YWxUYWcgIT09IEhPU1RfVlRfRVhURVJOUkVGKSB7XG4gICAgLy8gT25seSByZWYgdmFsdWVzIGFyZSBtZWFuaW5nZnVsIGZvciBhIHRhYmxlLnNldCBvbiBOb2RlJ3MgQVBJLlxuICAgIHRocm93IGVycihIT1NUX0VSUl9VTlNVUFBPUlRFRCwgXCJob3N0LXRhYmxlLXNldDogdmFsdWUgdGFnIG5vdCBzdXBwb3J0ZWRcIik7XG4gIH1cbiAgY29uc3QgcmVjMiA9IGZ1bmNzLmdldCh2YWxMbyk7XG4gIGNvbnN0IGNlbGwgPSByZWMyID8gcmVjMi5jYWxsYWJsZSA6IG51bGw7XG4gIHRyeSB7XG4gICAgcmVjLnRhYmxlLnNldChpbmRleCA+Pj4gMCwgY2VsbCk7XG4gIH0gY2F0Y2ggKGUpIHtcbiAgICBjb25zdCBtc2cgPSBlICYmIGUubWVzc2FnZSA/IFN0cmluZyhlLm1lc3NhZ2UpIDogU3RyaW5nKGUpO1xuICAgIHRocm93IGVycihIT1NUX0VSUl9JTlZBTElELCBgaG9zdC10YWJsZS1zZXQ6ICR7bXNnfWApO1xuICB9XG59XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBHbG9iYWxzLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuZXhwb3J0IGZ1bmN0aW9uIGhvc3RHbG9iYWxUeXBlT2YoZ2xvYmFsSGFuZGxlKSB7XG4gIGNvbnN0IHJlYyA9IGdsb2JhbHMuZ2V0KGdsb2JhbEhhbmRsZSk7XG4gIGlmICghcmVjKSByZXR1cm4gMG47XG4gIC8vIEVuY29kZSBgKG11dGFibGUgPDwgOCkgfCB2YWx0eXBlX3RhZ2AgaW4gdGhlIGxvdyBieXRlcy5cbiAgLy8gTm9kZSdzIFdlYkFzc2VtYmx5Lkdsb2JhbCBkb2VzIG5vdCBleHBvc2UgZGVjbGFyZWQgdHlwZTsgaW50cm9zcGVjdFxuICAvLyB2aWEgdGhlIGAudmFsdWVgIHR5cGVvZi5cbiAgY29uc3QgdiA9IHJlYy5nbG9iYWwudmFsdWU7XG4gIGxldCB0YWcgPSBIT1NUX1ZUX0kzMjtcbiAgaWYgKHR5cGVvZiB2ID09PSBcImJpZ2ludFwiKSB0YWcgPSBIT1NUX1ZUX0k2NDtcbiAgZWxzZSBpZiAodHlwZW9mIHYgPT09IFwibnVtYmVyXCIgJiYgIU51bWJlci5pc0ludGVnZXIodikpIHRhZyA9IEhPU1RfVlRfRjY0O1xuICAvLyBNdXRhYmlsaXR5IHVuYXZhaWxhYmxlIFx1MjE5MiAwLlxuICByZXR1cm4gQmlnSW50KHRhZyk7XG59XG5cbmV4cG9ydCBmdW5jdGlvbiBob3N0R2xvYmFsR2V0KGdsb2JhbEhhbmRsZSkge1xuICBjb25zdCByZWMgPSBnbG9iYWxzLmdldChnbG9iYWxIYW5kbGUpO1xuICBpZiAoIXJlYykgcmV0dXJuIG5ldyBVaW50OEFycmF5KCk7XG4gIGNvbnN0IHYgPSByZWMuZ2xvYmFsLnZhbHVlO1xuICBsZXQgdGFnID0gSE9TVF9WVF9JMzI7XG4gIGlmICh0eXBlb2YgdiA9PT0gXCJiaWdpbnRcIikgdGFnID0gSE9TVF9WVF9JNjQ7XG4gIGVsc2UgaWYgKHR5cGVvZiB2ID09PSBcIm51bWJlclwiICYmICFOdW1iZXIuaXNJbnRlZ2VyKHYpKSB0YWcgPSBIT1NUX1ZUX0Y2NDtcbiAgcmV0dXJuIGVuY29kZVZhbHVlRnJhbWUoW2pzVmFsdWVUb0ZyYW1lU2xvdCh2LCB0YWcpXSk7XG59XG5cbmV4cG9ydCBmdW5jdGlvbiBob3N0R2xvYmFsU2V0KGdsb2JhbEhhbmRsZSwgdmFsVGFnLCB2YWxMbywgX2hpKSB7XG4gIGNvbnN0IHJlYyA9IGdsb2JhbHMuZ2V0KGdsb2JhbEhhbmRsZSk7XG4gIGlmICghcmVjKSB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRF9IQU5ETEUsIFwiaG9zdC1nbG9iYWwtc2V0OiBpbnZhbGlkIGhhbmRsZVwiKTtcbiAgdHJ5IHtcbiAgICByZWMuZ2xvYmFsLnZhbHVlID0gZnJhbWVTbG90VG9Kc1ZhbHVlKHsgdGFnOiB2YWxUYWcsIGxvOiB2YWxMbyB9KTtcbiAgfSBjYXRjaCAoZSkge1xuICAgIGNvbnN0IG1zZyA9IGUgJiYgZS5tZXNzYWdlID8gU3RyaW5nKGUubWVzc2FnZSkgOiBTdHJpbmcoZSk7XG4gICAgdGhyb3cgZXJyKEhPU1RfRVJSX0lOVkFMSUQsIGBob3N0LWdsb2JhbC1zZXQ6ICR7bXNnfWApO1xuICB9XG59XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBSZXNvdXJjZSByZWxlYXNlLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuZXhwb3J0IGZ1bmN0aW9uIGhvc3RSZWxlYXNlTW9kdWxlKGgpIHtcbiAgaWYgKCFtb2R1bGVzLnJlbGVhc2UoaCkpIHtcbiAgICB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRF9IQU5ETEUsIFwiaG9zdC1yZWxlYXNlLW1vZHVsZTogaW52YWxpZCBoYW5kbGVcIik7XG4gIH1cbn1cbmV4cG9ydCBmdW5jdGlvbiBob3N0UmVsZWFzZUluc3RhbmNlKGgpIHtcbiAgaWYgKCFpbnN0YW5jZXMucmVsZWFzZShoKSkge1xuICAgIHRocm93IGVycihIT1NUX0VSUl9JTlZBTElEX0hBTkRMRSwgXCJob3N0LXJlbGVhc2UtaW5zdGFuY2U6IGludmFsaWQgaGFuZGxlXCIpO1xuICB9XG59XG5leHBvcnQgZnVuY3Rpb24gaG9zdFJlbGVhc2VGdW5jKGgpIHtcbiAgZnVuY1JlY3MuZGVsZXRlKGgpO1xuICBpZiAoIWZ1bmNzLnJlbGVhc2UoaCkpIHtcbiAgICB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRF9IQU5ETEUsIFwiaG9zdC1yZWxlYXNlLWZ1bmM6IGludmFsaWQgaGFuZGxlXCIpO1xuICB9XG59XG5leHBvcnQgZnVuY3Rpb24gaG9zdFJlbGVhc2VNZW1vcnkoaCkge1xuICBpZiAoIW1lbW9yaWVzLnJlbGVhc2UoaCkpIHtcbiAgICB0aHJvdyBlcnIoSE9TVF9FUlJfSU5WQUxJRF9IQU5ETEUsIFwiaG9zdC1yZWxlYXNlLW1lbW9yeTogaW52YWxpZCBoYW5kbGVcIik7XG4gIH1cbn1cbmV4cG9ydCBmdW5jdGlvbiBob3N0UmVsZWFzZVRhYmxlKGgpIHtcbiAgaWYgKCF0YWJsZXMucmVsZWFzZShoKSkge1xuICAgIHRocm93IGVycihIT1NUX0VSUl9JTlZBTElEX0hBTkRMRSwgXCJob3N0LXJlbGVhc2UtdGFibGU6IGludmFsaWQgaGFuZGxlXCIpO1xuICB9XG59XG5leHBvcnQgZnVuY3Rpb24gaG9zdFJlbGVhc2VHbG9iYWwoaCkge1xuICBpZiAoIWdsb2JhbHMucmVsZWFzZShoKSkge1xuICAgIHRocm93IGVycihIT1NUX0VSUl9JTlZBTElEX0hBTkRMRSwgXCJob3N0LXJlbGVhc2UtZ2xvYmFsOiBpbnZhbGlkIGhhbmRsZVwiKTtcbiAgfVxufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gTW9kdWxlIGludHJvc3BlY3Rpb24uXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG5leHBvcnQgZnVuY3Rpb24gaG9zdE1vZHVsZUltcG9ydHNDb3VudChtb2R1bGVIYW5kbGUpIHtcbiAgY29uc3QgcmVjID0gbW9kdWxlcy5nZXQobW9kdWxlSGFuZGxlKTtcbiAgaWYgKCFyZWMpIHJldHVybiAwO1xuICByZXR1cm4gcmVjLmltcG9ydHMubGVuZ3RoID4+PiAwO1xufVxuXG5leHBvcnQgZnVuY3Rpb24gaG9zdE1vZHVsZUV4cG9ydHNDb3VudChtb2R1bGVIYW5kbGUpIHtcbiAgY29uc3QgcmVjID0gbW9kdWxlcy5nZXQobW9kdWxlSGFuZGxlKTtcbiAgaWYgKCFyZWMpIHJldHVybiAwO1xuICByZXR1cm4gcmVjLmV4cG9ydHMubGVuZ3RoID4+PiAwO1xufVxuXG5mdW5jdGlvbiBlbmNvZGVEZXNjcmlwdG9yKG1vZCwgbmFtZSwga2luZFRhZykge1xuICBjb25zdCBtb2RCeXRlcyA9IG5ldyBUZXh0RW5jb2RlcigpLmVuY29kZShtb2QpO1xuICBjb25zdCBuYW1lQnl0ZXMgPSBuZXcgVGV4dEVuY29kZXIoKS5lbmNvZGUobmFtZSk7XG4gIGNvbnN0IHRvdGFsID0gMTYgKyBtb2RCeXRlcy5sZW5ndGggKyBuYW1lQnl0ZXMubGVuZ3RoO1xuICBjb25zdCBidWYgPSBuZXcgVWludDhBcnJheSh0b3RhbCk7XG4gIGNvbnN0IGR2ID0gbmV3IERhdGFWaWV3KGJ1Zi5idWZmZXIpO1xuICBkdi5zZXRVaW50MzIoMCwgbW9kQnl0ZXMubGVuZ3RoLCB0cnVlKTtcbiAgZHYuc2V0VWludDMyKDQsIG5hbWVCeXRlcy5sZW5ndGgsIHRydWUpO1xuICBkdi5zZXRVaW50MzIoOCwga2luZFRhZywgdHJ1ZSk7XG4gIGR2LnNldFVpbnQzMigxMiwgMCwgdHJ1ZSk7XG4gIGJ1Zi5zZXQobW9kQnl0ZXMsIDE2KTtcbiAgYnVmLnNldChuYW1lQnl0ZXMsIDE2ICsgbW9kQnl0ZXMubGVuZ3RoKTtcbiAgcmV0dXJuIGJ1Zjtcbn1cblxuY29uc3QgS0lORF9UQUcgPSB7IGZ1bmN0aW9uOiAwLCBtZW1vcnk6IDEsIHRhYmxlOiAyLCBnbG9iYWw6IDMsIHRhZzogNCB9O1xuXG5leHBvcnQgZnVuY3Rpb24gaG9zdE1vZHVsZUltcG9ydEF0KG1vZHVsZUhhbmRsZSwgaW5kZXgpIHtcbiAgY29uc3QgcmVjID0gbW9kdWxlcy5nZXQobW9kdWxlSGFuZGxlKTtcbiAgaWYgKCFyZWMpIHJldHVybiBuZXcgVWludDhBcnJheSgpO1xuICBjb25zdCBpbXAgPSByZWMuaW1wb3J0c1tpbmRleF07XG4gIGlmICghaW1wKSByZXR1cm4gbmV3IFVpbnQ4QXJyYXkoKTtcbiAgcmV0dXJuIGVuY29kZURlc2NyaXB0b3IoaW1wLm1vZHVsZSwgaW1wLm5hbWUsIEtJTkRfVEFHW2ltcC5raW5kXSA/PyAwKTtcbn1cblxuZXhwb3J0IGZ1bmN0aW9uIGhvc3RNb2R1bGVFeHBvcnRBdChtb2R1bGVIYW5kbGUsIGluZGV4KSB7XG4gIGNvbnN0IHJlYyA9IG1vZHVsZXMuZ2V0KG1vZHVsZUhhbmRsZSk7XG4gIGlmICghcmVjKSByZXR1cm4gbmV3IFVpbnQ4QXJyYXkoKTtcbiAgY29uc3QgZXhwID0gcmVjLmV4cG9ydHNbaW5kZXhdO1xuICBpZiAoIWV4cCkgcmV0dXJuIG5ldyBVaW50OEFycmF5KCk7XG4gIC8vIEV4cG9ydHMgaGF2ZSBubyBgbW9kdWxlYCBmaWVsZDsgbGVhdmUgZW1wdHkuXG4gIHJldHVybiBlbmNvZGVEZXNjcmlwdG9yKFwiXCIsIGV4cC5uYW1lLCBLSU5EX1RBR1tleHAua2luZF0gPz8gMCk7XG59XG5cbi8vIEtlcHQgZm9yIGxlZ2FjeSBpbXBvcnQgc2hhcGUgY29tcGF0aWJpbGl0eSAoc29tZSBjYWxsZXJzIG1heSBjaGVjaykuXG5leHBvcnQgY29uc3QgTk9ERV9UUkFOU1BPUlRfTk9UX0lNUExFTUVOVEVEX1RBRyA9IFwiTk9ERV9UUkFOU1BPUlRfTk9UX0lNUExFTUVOVEVEXCI7XG4iLCAiLy8gTm9kZS1sYW5lIGltcGxlbWVudGF0aW9uIG9mIGB3YXNtb3M6aG9zdC9lbWJlZGRlci1jYWxsYmFja3NAMC4xLjBgLlxuLy9cbi8vIFRoZSBOb2RlIGxvYWRlciBpbiBgd2FzbWNtLXJ1bnRpbWUtZ3Vlc3QtbG9hZGVyLm1qc2AgYmluZHMgdGhlIHJhd1xuLy8gY29yZS1XYXNtIGltcG9ydCBgd2FzbW9zOmhvc3QvZW1iZWRkZXItY2FsbGJhY2tzQDAuMS4wOjpob3N0LWNhbGxgXG4vLyB0byBgaG9zdENhbGxgIGluIHRoaXMgZmlsZSBcdTIwMTQgdGhlIGd1ZXN0LWRyaXZlbiBjYWxsYmFjayBkaXNwYXRjaFxuLy8gdXNlZCB3aGVuIGEgd2FzbW9zIHdvcmxkJ3MgaG9zdCBpbXBvcnRzIGZpcmUuIFBhcmFsbGVsc1xuLy8gYH4vZ2l0L3dhc20tY20vaG9zdHMvcnVzdC1jbS90ZXN0cy9zYW5kd2ljaC5yc2AgKFNhbmR3aWNoQ2FsbGJhY2tzKVxuLy8gYW5kIGBXYXNtY21GdWxsU2FuZHdpY2hUZXN0LlJvdXRpbmdDYWxsYmFja3NgIG9uIHRoZSBKVk0gbGFuZS5cbi8vXG4vLyAjIFdpcmVcbi8vXG4vLyBgaG9zdC1jYWxsKHByb3ZpZGVyOiB1MzIsIGZ1bmM6IHUzMiwgYXJnczogbGlzdDx1OD4pIC0+IHJlc3VsdDxsaXN0PHU4Piwgc3RyaW5nPmBcbi8vXG4vLyBUaGUgbG9hZGVyIGxpZnRzIChwdHIsIGxlbikgdG8gYFVpbnQ4QXJyYXlgIGJlZm9yZSBjYWxsaW5nIGluLCBhbmRcbi8vIGxvd2VycyBvdXIgcmV0dXJuIGBVaW50OEFycmF5YCBiYWNrIGludG8gZ3Vlc3QgbWVtb3J5IG9uIHRoZSBva1xuLy8gYnJhbmNoLCBvciBjb252ZXJ0cyBhIHRocm93biBub24tYEVycm9yYCAob3IgYEVycm9yYCB3aXRoIGAubWVzc2FnZWApXG4vLyBpbnRvIHRoZSBgc3RyaW5nYCBlcnJvciBicmFuY2ggXHUyMDE0IHNhbWUgc2hhcGUgamNvIHdvdWxkIHByb2R1Y2Ugb24gYVxuLy8gdHJhbnNwaWxlZCBjb21wb25lbnQncyBgLS1tYXBgIGJpbmRpbmcsIGJ1dCBoYW5kLXdyaXR0ZW4gYW5kIGFsd2F5c1xuLy8gYWdhaW5zdCB0aGUgc2FtZSByYXcgY29yZSBtb2R1bGUuXG4vL1xuLy8gIyBSZWdpc3RyeVxuLy9cbi8vIFJvdXRlciBjYWxsYmFja3MgYXJlIGtleWVkIG9uIGBwcm92aWRlckhhbmRsZWAuIFRoZSBoYXJuZXNzIGJpbmRzXG4vLyB0aGVtIGJlZm9yZSBpdCBkcml2ZXMgYFJ1bnRpbWVJbnN0YW5jZS5pbnN0YW50aWF0ZWAuIElmIGEgY2FsbFxuLy8gYXJyaXZlcyBiZWZvcmUgaXRzIHByb3ZpZGVyIGlzIGJvdW5kIHdlIHN1cmZhY2UgYSBzdHJpbmcgZXJyb3IuXG5cbmltcG9ydCB7IHJhbmRvbUZpbGxTeW5jIH0gZnJvbSBcIm5vZGU6Y3J5cHRvXCI7XG5cbmNvbnN0IEhPU1RfVlRfVTY0ID0gODsgLy8gYGNvZGVjYCBmcmFtZSB0YWcgZm9yIHU2NCBcdTIwMTQgbWF0Y2hlc1xuLy8gd2FzbWNtLXJ1bnRpbWUtZ3Vlc3QncyBgY29kZWM6OlRBR19VNjRgLiBEaXN0aW5jdCBmcm9tIHRoZSB2YWx1ZS1mcmFtZVxuLy8gdGFncyBpbiB0cmFuc3BvcnQtaW1wbC5tanMgKHdoaWNoIHVzZSBIT1NUX1ZUX0k2ND0xKTsgdGhlIGNvZGVjIHNwZWFrc1xuLy8gaXRzIG93biB0YWdnZWQgd2lyZSB0aGF0IG1pcnJvcnMgQ29tcG9uZW50VmFsdWU6OlU2NC5cblxuY29uc3Qgcm91dGVycyA9IG5ldyBNYXAoKTtcblxuLyoqXG4gKiBSZWdpc3RlciBhIHJvdXRlciBmb3IgYSBwcm92aWRlciBoYW5kbGUuIENhbGxiYWNrIHNpZ25hdHVyZTpcbiAqICAgKGZ1bmNJZHg6IG51bWJlciwgYXJnczogVWludDhBcnJheSkgPT4gVWludDhBcnJheSB8IHRocm93cyBzdHJpbmdcbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIHJlZ2lzdGVyUm91dGVyKHByb3ZpZGVySGFuZGxlLCByb3V0ZXIpIHtcbiAgcm91dGVycy5zZXQocHJvdmlkZXJIYW5kbGUgPj4+IDAsIHJvdXRlcik7XG59XG5cbmV4cG9ydCBmdW5jdGlvbiBjbGVhclJvdXRlcnMoKSB7XG4gIHJvdXRlcnMuY2xlYXIoKTtcbn1cblxuZXhwb3J0IGZ1bmN0aW9uIGhvc3RDYWxsKHByb3ZpZGVySGFuZGxlLCBmdW5jSWR4LCBhcmdzKSB7XG4gIGNvbnN0IHJvdXRlciA9IHJvdXRlcnMuZ2V0KHByb3ZpZGVySGFuZGxlID4+PiAwKTtcbiAgaWYgKCFyb3V0ZXIpIHtcbiAgICAvLyBNYXRjaCB0aGUgUnVzdCBDTSBsYW5lJ3MgYG5vIFByb3ZpZGVyUm91dGVyIHJlZ2lzdGVyZWRgIG1lc3NhZ2UuXG4gICAgdGhyb3cgYG5vIFByb3ZpZGVyUm91dGVyIHJlZ2lzdGVyZWQgZm9yIHByb3ZpZGVySGFuZGxlPSR7cHJvdmlkZXJIYW5kbGV9YDtcbiAgfVxuICByZXR1cm4gcm91dGVyKGZ1bmNJZHggPj4+IDAsIGFyZ3MgaW5zdGFuY2VvZiBVaW50OEFycmF5ID8gYXJncyA6IG5ldyBVaW50OEFycmF5KGFyZ3MpKTtcbn1cblxuLyoqXG4gKiBFbmNvZGUgYFt1MzIgdG90YWxfYnl0ZXMgfCB1MzIgY291bnQgfCB1MzIgdGFnIHwgdTY0IHBheWxvYWRdYCA9IDIwIGJ5dGVzLlxuICogTWF0Y2hlcyBgd2FzbWNtX3J1bnRpbWVfZ3Vlc3Q6OmNvZGVjOjplbmNvZGVfZnJhbWVgIGZvciBhIHNpbmdsZSB1NjQuXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBlbmNvZGVTaW5nbGVVNjRGcmFtZSh2YWx1ZSkge1xuICBjb25zdCBidWYgPSBuZXcgVWludDhBcnJheSgyMCk7XG4gIGNvbnN0IGR2ID0gbmV3IERhdGFWaWV3KGJ1Zi5idWZmZXIpO1xuICBkdi5zZXRVaW50MzIoMCwgMjAsIHRydWUpO1xuICBkdi5zZXRVaW50MzIoNCwgMSwgdHJ1ZSk7XG4gIGR2LnNldFVpbnQzMig4LCBIT1NUX1ZUX1U2NCwgdHJ1ZSk7XG4gIGR2LnNldEJpZ1VpbnQ2NCgxMiwgQmlnSW50LmFzVWludE4oNjQsIEJpZ0ludCh2YWx1ZSkpLCB0cnVlKTtcbiAgcmV0dXJuIGJ1Zjtcbn1cblxuZXhwb3J0IGZ1bmN0aW9uIG5vd01vbm90b25pY05zKCkge1xuICByZXR1cm4gcHJvY2Vzcy5ocnRpbWUuYmlnaW50KCk7XG59XG5cbmV4cG9ydCBmdW5jdGlvbiByZWFkUmFuZG9tKGxlbikge1xuICBjb25zdCBidWYgPSBuZXcgVWludDhBcnJheShsZW4gPj4+IDApO1xuICBpZiAoYnVmLmxlbmd0aCA+IDApIHJhbmRvbUZpbGxTeW5jKGJ1Zik7XG4gIHJldHVybiBidWY7XG59XG5cbmV4cG9ydCBjb25zdCBOT0RFX0VNQkVEREVSX0NBTExCQUNLU19OT1RfSU1QTEVNRU5URURfVEFHID1cbiAgXCJOT0RFX0VNQkVEREVSX0NBTExCQUNLU19OT1RfSU1QTEVNRU5URURcIjtcbiIsICIvLyBCcm93c2VyIGJ1bmRsZSBzaGltIGZvciBgbm9kZTpjcnlwdG9gLlxuLy9cbi8vIFRoZSBzaWJsaW5nIHJlZmVyZW5jZSBgZW1iZWRkZXItY2FsbGJhY2tzLWltcGwubWpzYCBpbXBvcnRzXG4vLyBgcmFuZG9tRmlsbFN5bmNgIGZvciBhIGhlbHBlciAoYHJlYWRSYW5kb21gKSB0aGF0IGlzIG5ldmVyIGludm9rZWQgaW5cbi8vIHRoZSBjb3VudGVyIHdvcmtsb2FkJ3MgZmxvdyBcdTIwMTQgdGhlIHJ1bnRpbWUtZ3Vlc3Qgcm91dGVzIGFsbCBndWVzdC1zaWRlXG4vLyBjYWxsYmFja3MgdGhyb3VnaCBgaG9zdENhbGxgLCBhbmQgdGhlIGNvdW50ZXIgZ3Vlc3QgZG9lc24ndCBhc2sgZm9yXG4vLyByYW5kb20gYnl0ZXMuIEJ1dCB0aGUgc3RhdGljIGltcG9ydCBpcyBlbm91Z2ggdG8gYnJlYWsgYnVuZGxpbmcgdW5kZXJcbi8vIGBwbGF0Zm9ybTogJ2Jyb3dzZXInYCwgc28gYHNyYy9idWlsZC5tanNgIGFsaWFzZXMgYG5vZGU6Y3J5cHRvYCB0b1xuLy8gdGhpcyBmaWxlLlxuLy9cbi8vIFdlIGJhY2sgYHJhbmRvbUZpbGxTeW5jYCB3aXRoIHRoZSBXZWIgQ3J5cHRvIGBnZXRSYW5kb21WYWx1ZXNgXG4vLyAoYXZhaWxhYmxlIGluIENocm9taXVtJ3Mgc2VjdXJlIGNvbnRleHRzIGFuZCBub24tc2VjdXJlIGxvY2FsaG9zdFxuLy8gYWxpa2UpIHNvLCBpZiB0aGUgd29ya2xvYWQgZXZlciBncm93cyBhIHJhbmRvbS1jb25zdW1pbmcgcGF0aCwgdGhlXG4vLyBicm93c2VyIGRlbW8ga2VlcHMgd29ya2luZyB3aXRob3V0IGEgY29kZSBjaGFuZ2UgaGVyZS5cblxuZXhwb3J0IGZ1bmN0aW9uIHJhbmRvbUZpbGxTeW5jKGJ1Ziwgb2Zmc2V0ID0gMCwgc2l6ZSkge1xuICBpZiAoIShidWYgaW5zdGFuY2VvZiBVaW50OEFycmF5KSkge1xuICAgIHRocm93IG5ldyBUeXBlRXJyb3IoXG4gICAgICBcImJyb3dzZXItc2hpbS9jcnlwdG86IHJhbmRvbUZpbGxTeW5jIGV4cGVjdHMgYSBVaW50OEFycmF5IGJ1ZmZlclwiLFxuICAgICk7XG4gIH1cbiAgY29uc3QgdmlldyA9XG4gICAgc2l6ZSA9PT0gdW5kZWZpbmVkXG4gICAgICA/IG5ldyBVaW50OEFycmF5KGJ1Zi5idWZmZXIsIGJ1Zi5ieXRlT2Zmc2V0ICsgb2Zmc2V0LCBidWYubGVuZ3RoIC0gb2Zmc2V0KVxuICAgICAgOiBuZXcgVWludDhBcnJheShidWYuYnVmZmVyLCBidWYuYnl0ZU9mZnNldCArIG9mZnNldCwgc2l6ZSk7XG4gIC8vIGdldFJhbmRvbVZhbHVlcyBoYXMgYSBwZXItY2FsbCA2NV81MzYtYnl0ZSBjYXA7IGNodW5rIGlmIHRoZSBjYWxsZXJcbiAgLy8gaGFuZHMgdXMgbW9yZSAodGhlIGNvdW50ZXIgd29ya2xvYWQgbmV2ZXIgZG9lcywgYnV0IGtlZXAgdGhlIHNoaW1cbiAgLy8gaG9uZXN0IHNvIGl0IGNhbiBiZSByZXVzZWQpLlxuICBjb25zdCBDSFVOSyA9IDY1XzUzNjtcbiAgZm9yIChsZXQgaSA9IDA7IGkgPCB2aWV3Lmxlbmd0aDsgaSArPSBDSFVOSykge1xuICAgIGNyeXB0by5nZXRSYW5kb21WYWx1ZXMoXG4gICAgICBuZXcgVWludDhBcnJheSh2aWV3LmJ1ZmZlciwgdmlldy5ieXRlT2Zmc2V0ICsgaSwgTWF0aC5taW4oQ0hVTkssIHZpZXcubGVuZ3RoIC0gaSkpLFxuICAgICk7XG4gIH1cbiAgcmV0dXJuIGJ1Zjtcbn1cbiIsICIvKipcbiAqIFdpcmUgZm9ybWF0IGZvciB0aGUgU2hhcmVkQXJyYXlCdWZmZXItYmFzZWQgc3luYyBIVFRQIGJyaWRnZS5cbiAqXG4gKiBUaGUgd2FzbeKGkkpTIGJvdW5kYXJ5IGlzIHN5bmNocm9ub3VzIChqY28gZW1pdHMgc3luYyBiaW5kaW5ncyksIGJ1dFxuICogZXZlcnkgcmVhbCBIVFRQIHN0YWNrIG9uIEpTIGlzIGFzeW5jLiBXZSBicmlkZ2UgdGhlIHR3byBieSBydW5uaW5nXG4gKiB3YXNtIGluIGEgd29ya2VyICh0aHJlYWQgQSkgYW5kIGRvaW5nIHRoZSBhc3luYyBgZmV0Y2goKWAgb24gYVxuICogc2VwYXJhdGUgdGhyZWFkICh0aHJlYWQgQiDigJQgTm9kZSBtYWluLCBvciBhIGRlZGljYXRlZCBmZXRjaCB3b3JrZXJcbiAqIGluIGJyb3dzZXJzKS4gVGhyZWFkIEEgc2VyaWFsaXplcyB0aGUgcmVxdWVzdCwgaGFuZHMgaXQgdG8gQiB2aWFcbiAqIGBwb3N0TWVzc2FnZWAsIHRoZW4gYEF0b21pY3Mud2FpdGBzIG9uIGEgc2lnbmFsIHNsb3QgaW4gYSBTQUIuIEJcbiAqIHBlcmZvcm1zIHRoZSBmZXRjaCwgd3JpdGVzIHRoZSByZXNwb25zZSBpbnRvIHRoZSBTQUIsIGFuZFxuICogYEF0b21pY3Mubm90aWZ5YHMgQSBiYWNrIHRvIGxpZmUuXG4gKlxuICogVGhpcyBtb2R1bGUgaXMgdGhlIHJ1bnRpbWUtYWdub3N0aWMgaGFsZiDigJQgaXQgZGVmaW5lcyB0aGUgU0FCXG4gKiBsYXlvdXQgYW5kIHRoZSBlbmNvZGUvZGVjb2RlIHJvdXRpbmVzLiBUaGUgTm9kZS1zcGVjaWZpYyB0cmFuc3BvcnRcbiAqICh3aGljaCB0aHJlYWQgaXMgQSAvIEIsIGhvdyB0byBwb3N0TWVzc2FnZSwgaG93IHRvIGRldGVjdCB3b3JrZXJcbiAqIGNvbnRleHQpIGxpdmVzIGluIGBodHRwLW5vZGUudHNgLiBBIGZ1dHVyZSBicm93c2VyIHRyYW5zcG9ydCB3b3VsZFxuICogaW1wb3J0IHRoZSBzYW1lIGVuY29kZS9kZWNvZGUgZnJvbSBoZXJlLlxuICpcbiAqICMjIFNBQiBsYXlvdXRcbiAqXG4gKiBUaGUgY29udHJvbCBzZWN0aW9uIGlzIGEgZml4ZWQgOC1zbG90IEludDMyQXJyYXkgYXQgdGhlIHN0YXJ0OlxuICpcbiAqICAgc2xvdCAwOiBzaWduYWwgICAgICAgICAgICDigJQgMCA9IHBlbmRpbmcsIDEgPSByZWFkeS4gQXRvbWljcy53YWl0IHRhcmdldC5cbiAqICAgc2xvdCAxOiBzdGF0dXMgICAgICAgICAgICDigJQgSFRUUCBzdGF0dXMgY29kZSAoMC4uNjU1MzUpIG9uIHN1Y2Nlc3MuXG4gKiAgIHNsb3QgMjogZXJyb3IgY29kZSAgICAgICAg4oCUIDAgPSBvaywgb3RoZXJ3aXNlIG9uZSBvZiBFUlJfKiAoc2VlIGJlbG93KS5cbiAqICAgc2xvdCAzOiBudW0gaGVhZGVycyAgICAgICDigJQgbnVtYmVyIG9mIHJlc3BvbnNlIGhlYWRlcnMgb24gc3VjY2Vzcy5cbiAqICAgc2xvdCA0OiBoZWFkZXJzIHNlY3Rpb24gICDigJQgYnl0ZXMgb2YgdGhlIGhlYWRlcnMgc2VjdGlvbiBvbiBzdWNjZXNzLlxuICogICBzbG90IDU6IGJvZHkgbGVuZ3RoICAgICAgIOKAlCBieXRlcyBvZiB0aGUgcmVzcG9uc2UgYm9keSBvbiBzdWNjZXNzLlxuICogICBzbG90IDY6IGVycm9yIG1zZyBsZW5ndGggIOKAlCBieXRlcyBvZiB0aGUgVVRGLTggZXJyb3IgbWVzc2FnZSBvbiBmYWlsdXJlLlxuICogICBzbG90IDc6IHJlc2VydmVkICAgICAgICAgIOKAlCBmb3IgZnV0dXJlIGdyb3d0aC5cbiAqXG4gKiBEYXRhIHNlY3Rpb24gc3RhcnRzIGF0IGBEQVRBX09GRlNFVGAgKDMyIGJ5dGVzID0gOCDDlyBpMzIpIGFuZCBob2xkc1xuICogZWl0aGVyIHRoZSBoZWFkZXJzLXRoZW4tYm9keSBwYXlsb2FkIChvbiBzdWNjZXNzKSBvciB0aGUgVVRGLThcbiAqIGVycm9yIG1lc3NhZ2UgKG9uIGZhaWx1cmUpLlxuICpcbiAqIEhlYWRlciBlbmNvZGluZyDigJQgcmVwZWF0ZWQgYG51bS1oZWFkZXJzYCB0aW1lczpcbiAqXG4gKiAgIHUzMiBMRSBuYW1lLWxlblxuICogICBuYW1lLWxlbiBieXRlcyBVVEYtOCBoZWFkZXIgbmFtZVxuICogICB1MzIgTEUgdmFsdWUtbGVuXG4gKiAgIHZhbHVlLWxlbiBieXRlcyByYXcgaGVhZGVyIHZhbHVlIChXSVQgaXMgYGxpc3Q8dTg+YClcbiAqXG4gKiBCb2R5OiBgYm9keS1sZW5ndGhgIHJhdyBieXRlcy5cbiAqXG4gKiAjIyBFcnJvciBjb2Rlc1xuICpcbiAqIFRoZSByZXNwb25zZS13cml0ZXIgY2hvb3NlcyBhIG51bWVyaWMgY2F0ZWdvcnkgc28gdGhlIGFkYXB0ZXJcbiAqIGRvZXNuJ3QgaGF2ZSB0byBwYXR0ZXJuLW1hdGNoIHRoZSBlcnJvciBtZXNzYWdlIG9uIHRoZSBoYXBweSBwYXRoLlxuICogRXZlcnkgY2F0ZWdvcnkgYWxzbyBwcm9kdWNlcyBhIG1lc3NhZ2Ugd2l0aCBhIG1hdGNoaW5nIHNlbnRpbmVsXG4gKiBwaHJhc2Ugc28gYWRhcHRlci13YXNtLWNtJ3MgTGF5ZXItMiBlcnJvciBtYXBwZXIgKHdoaWNoIGNsYXNzaWZpZXNcbiAqIGJ5IHN0cmluZykgc3RpbGwgbGFuZHMgb24gdGhlIHJpZ2h0IGBlcnJvci1jYXRlZ29yeWAgdmFyaWFudC5cbiAqL1xuXG5pbXBvcnQgdHlwZSB7IFdhc21vc0hvc3RIdHRwUmVxdWVzdCwgV2FzbW9zSG9zdEh0dHBSZXNwb25zZSB9IGZyb20gJy4vaHR0cC10eXBlcy5qcydcbmV4cG9ydCB0eXBlIHsgV2FzbW9zSG9zdEh0dHBSZXF1ZXN0LCBXYXNtb3NIb3N0SHR0cFJlc3BvbnNlIH0gZnJvbSAnLi9odHRwLXR5cGVzLmpzJ1xuXG4vKiogaTMyIG9mZnNldHMgaW50byB0aGUgY29udHJvbCBzZWN0aW9uLiAqL1xuZXhwb3J0IGNvbnN0IENUUkxfU0lHTkFMID0gMFxuZXhwb3J0IGNvbnN0IENUUkxfU1RBVFVTID0gMVxuZXhwb3J0IGNvbnN0IENUUkxfRVJSX0NPREUgPSAyXG5leHBvcnQgY29uc3QgQ1RSTF9OVU1fSEVBREVSUyA9IDNcbmV4cG9ydCBjb25zdCBDVFJMX0hFQURFUlNfTEVOID0gNFxuZXhwb3J0IGNvbnN0IENUUkxfQk9EWV9MRU4gPSA1XG5leHBvcnQgY29uc3QgQ1RSTF9FUlJfTVNHX0xFTiA9IDZcbmV4cG9ydCBjb25zdCBDVFJMX1JFU0VSVkVEID0gN1xuXG4vKiogTnVtYmVyIG9mIGkzMiBzbG90cyBpbiB0aGUgY29udHJvbCBzZWN0aW9uLiAqL1xuZXhwb3J0IGNvbnN0IENUUkxfU0xPVFMgPSA4XG4vKiogQnl0ZSBvZmZzZXQgd2hlcmUgdGhlIGRhdGEgc2VjdGlvbiBzdGFydHMuICovXG5leHBvcnQgY29uc3QgREFUQV9PRkZTRVQgPSBDVFJMX1NMT1RTICogNFxuXG4vKiogU2lnbmFsIHZhbHVlcyB3cml0dGVuIHRvIENUUkxfU0lHTkFMLiAqL1xuZXhwb3J0IGNvbnN0IFNJR05BTF9QRU5ESU5HID0gMFxuZXhwb3J0IGNvbnN0IFNJR05BTF9SRUFEWSA9IDFcblxuLyoqXG4gKiBFcnJvciBjb2RlcyB3cml0dGVuIHRvIENUUkxfRVJSX0NPREUuIE51bWVyaWMgdGF4b25vbXkgbWlycm9ycyB0aGVcbiAqIFdJVCBgZXJyb3ItY2F0ZWdvcnlgIHZhcmlhbnRzIGluIGB3YXNtb3M6cnVudGltZS90eXBlc2AuIEtlcHRcbiAqIGlubGluZSBoZXJlIHJhdGhlciB0aGFuIHB1bGxlZCBmcm9tIGEgc2hhcmVkIGVudW0gYmVjYXVzZSB0aGlzXG4gKiBtb2R1bGUgaXMgaW50ZW50aW9uYWxseSBzdGFuZGFsb25lLlxuICovXG5leHBvcnQgY29uc3QgRVJSX09LID0gMFxuZXhwb3J0IGNvbnN0IEVSUl9USU1FT1VUID0gMVxuZXhwb3J0IGNvbnN0IEVSUl9ORVRXT1JLID0gMlxuZXhwb3J0IGNvbnN0IEVSUl9JTlZBTElEX0FSRyA9IDNcbmV4cG9ydCBjb25zdCBFUlJfVE9PX0xBUkdFID0gNFxuZXhwb3J0IGNvbnN0IEVSUl9VTlNVUFBPUlRFRCA9IDVcbmV4cG9ydCBjb25zdCBFUlJfT1RIRVIgPSA5OVxuXG4vKiogRGVmYXVsdCBTQUIgc2l6ZSDigJQgNCBNaUIuIEVub3VnaCBmb3IgdHlwaWNhbCBBUEkgcmVzcG9uc2VzOyB0aGVcbiAqICB3cml0ZXIgc2lnbmFscyBgRVJSX1RPT19MQVJHRWAgaWYgYSByZXNwb25zZSB3b3VsZG4ndCBmaXQuICovXG5leHBvcnQgY29uc3QgREVGQVVMVF9CVUZGRVJfQllURVMgPSA0ICogMTAyNCAqIDEwMjRcblxuLyoqIE1pbmltdW0gU0FCIHNpemUg4oCUIGNvbnRyb2wgc2VjdGlvbiArIGEgdG9rZW4gYml0IG9mIGRhdGEuICovXG5leHBvcnQgY29uc3QgTUlOX0JVRkZFUl9CWVRFUyA9IERBVEFfT0ZGU0VUICsgNjRcblxuLyoqXG4gKiBUaGUgbWVzc2FnZSBlbnZlbG9wZSB0aHJlYWQgQSBzZW5kcyB0byB0aHJlYWQgQi4gU3RydWN0dXJlZC1jbG9uZS1cbiAqIHNhZmU6IHByaW1pdGl2ZXMsIGFycmF5cywgVWludDhBcnJheSwgYW5kIFNoYXJlZEFycmF5QnVmZmVyIGFsbFxuICogcm91bmQtdHJpcCBjbGVhbmx5IGFjcm9zcyBhIE1lc3NhZ2VQb3J0LlxuICpcbiAqIFRoZSBkaXNjcmltaW5hdG9yIGZpZWxkIGlzIG5hbWVzcGFjZWQgc28gdGhlIHBhcmVudCdzIHNoYXJlZFxuICogYCdtZXNzYWdlJ2AgaGFuZGxlciBjYW4gZGlzdGluZ3Vpc2ggdGhlc2UgZnJvbSBvdGhlciB0cmFmZmljXG4gKiAoZS5nLiB0ZXN0LW9yY2hlc3RyYXRpb24gbWVzc2FnZXMpLlxuICovXG5leHBvcnQgaW50ZXJmYWNlIEh0dHBGZXRjaFJlcXVlc3RNZXNzYWdlIHtcbiAgcmVhZG9ubHkgX193YXNtb3NIdHRwOiAnZmV0Y2gnXG4gIHJlYWRvbmx5IHNhYjogU2hhcmVkQXJyYXlCdWZmZXJcbiAgcmVhZG9ubHkgcmVxOiBXYXNtb3NIb3N0SHR0cFJlcXVlc3Rcbn1cblxuZXhwb3J0IGZ1bmN0aW9uIGlzSHR0cEZldGNoUmVxdWVzdE1lc3NhZ2UobXNnOiB1bmtub3duKTogbXNnIGlzIEh0dHBGZXRjaFJlcXVlc3RNZXNzYWdlIHtcbiAgcmV0dXJuIChcbiAgICB0eXBlb2YgbXNnID09PSAnb2JqZWN0JyAmJlxuICAgIG1zZyAhPT0gbnVsbCAmJlxuICAgIChtc2cgYXMgeyBfX3dhc21vc0h0dHA/OiB1bmtub3duIH0pLl9fd2FzbW9zSHR0cCA9PT0gJ2ZldGNoJ1xuICApXG59XG5cbmNvbnN0IF9lbmMgPSBuZXcgVGV4dEVuY29kZXIoKVxuY29uc3QgX2RlYyA9IG5ldyBUZXh0RGVjb2RlcigpXG5cbi8qKlxuICogRW5jb2RlIGEgc3VjY2Vzc2Z1bCByZXNwb25zZSBpbnRvIHRoZSBTQUIuIFJldHVybnMgYHRydWVgIGlmIHRoZVxuICogcGF5bG9hZCBmaXRzOyBgZmFsc2VgICh3aXRoIHRoZSBTQUIgbGVmdCBpbiBhbiBFUlJfVE9PX0xBUkdFIHN0YXRlKVxuICogb3RoZXJ3aXNlLlxuICpcbiAqIExheW91dDogY29udHJvbCBzZWN0aW9uIGlzIHdyaXR0ZW4gZmlyc3QgKHN0YXR1cywgZXJyPTAsIGhlYWRlclxuICogY291bnQsIHNlY3Rpb24gbGVuZ3RocyksIHRoZW4gdGhlIGRhdGEgc2VjdGlvbi4gVGhlIHNpZ25hbCBzbG90IGlzXG4gKiBmbGlwcGVkIGJ5IHRoZSBjYWxsZXIgQUZURVIgdGhpcyByZXR1cm5zIHNvIGEgcmFjaW5nIHdhaXRlciBuZXZlclxuICogc2VlcyBhIGhhbGYtd3JpdHRlbiBidWZmZXIuXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBlbmNvZGVSZXNwb25zZVN1Y2Nlc3MoXG4gIHNhYjogU2hhcmVkQXJyYXlCdWZmZXIsXG4gIHN0YXR1czogbnVtYmVyLFxuICBoZWFkZXJzOiBSZWFkb25seUFycmF5PHJlYWRvbmx5IFtzdHJpbmcsIFVpbnQ4QXJyYXldPixcbiAgYm9keTogVWludDhBcnJheSxcbik6IGJvb2xlYW4ge1xuICBjb25zdCBjdHJsID0gbmV3IEludDMyQXJyYXkoc2FiLCAwLCBDVFJMX1NMT1RTKVxuXG4gIC8vIFByZWNvbXB1dGUgaGVhZGVyIHNlY3Rpb24gc2l6ZSDigJQgd29ydGggdGhlIGRvdWJsZSBwYXNzIGJlY2F1c2VcbiAgLy8gd2UgY2FuIGJhaWwgZWFybHkgd2l0aCBFUlJfVE9PX0xBUkdFIHdpdGhvdXQgdG91Y2hpbmcgdGhlIFNBQi5cbiAgbGV0IGhlYWRlcnNMZW4gPSAwXG4gIGNvbnN0IGVuY29kZWROYW1lczogVWludDhBcnJheVtdID0gbmV3IEFycmF5KGhlYWRlcnMubGVuZ3RoKVxuICBmb3IgKGxldCBpID0gMDsgaSA8IGhlYWRlcnMubGVuZ3RoOyBpKyspIHtcbiAgICBjb25zdCBbbmFtZSwgdmFsdWVdID0gaGVhZGVyc1tpXSFcbiAgICBjb25zdCBlbmNOYW1lID0gX2VuYy5lbmNvZGUobmFtZSlcbiAgICBlbmNvZGVkTmFtZXNbaV0gPSBlbmNOYW1lXG4gICAgaGVhZGVyc0xlbiArPSA0ICsgZW5jTmFtZS5sZW5ndGggKyA0ICsgdmFsdWUubGVuZ3RoXG4gIH1cbiAgY29uc3QgdG90YWxEYXRhTGVuID0gaGVhZGVyc0xlbiArIGJvZHkubGVuZ3RoXG4gIGlmIChEQVRBX09GRlNFVCArIHRvdGFsRGF0YUxlbiA+IHNhYi5ieXRlTGVuZ3RoKSB7XG4gICAgd3JpdGVFcnJvckludG8oXG4gICAgICBzYWIsXG4gICAgICBFUlJfVE9PX0xBUkdFLFxuICAgICAgYHdhc21vczpob3N0L2h0dHA6IHJlc3BvbnNlIHRvbyBsYXJnZSAoJHt0b3RhbERhdGFMZW59IGJ5dGVzIHBheWxvYWQpIGAgK1xuICAgICAgICBgZm9yIHNoYXJlZCBidWZmZXIgKCR7c2FiLmJ5dGVMZW5ndGh9IGJ5dGVzIHRvdGFsKS4gYCArXG4gICAgICAgIGBJbmNyZWFzZSB0aGUgY2xpZW50J3MgYnVmZmVyQnl0ZXMgb3B0aW9uIG9yIHNocmluayB0aGUgcmVzcG9uc2UuYCxcbiAgICApXG4gICAgcmV0dXJuIGZhbHNlXG4gIH1cblxuICBjb25zdCBkYXRhID0gbmV3IFVpbnQ4QXJyYXkoc2FiLCBEQVRBX09GRlNFVCwgdG90YWxEYXRhTGVuKVxuICBjb25zdCB2aWV3ID0gbmV3IERhdGFWaWV3KHNhYiwgREFUQV9PRkZTRVQsIHRvdGFsRGF0YUxlbilcbiAgbGV0IG9mZiA9IDBcbiAgZm9yIChsZXQgaSA9IDA7IGkgPCBoZWFkZXJzLmxlbmd0aDsgaSsrKSB7XG4gICAgY29uc3QgWywgdmFsdWVdID0gaGVhZGVyc1tpXSFcbiAgICBjb25zdCBuYW1lID0gZW5jb2RlZE5hbWVzW2ldIVxuICAgIHZpZXcuc2V0VWludDMyKG9mZiwgbmFtZS5sZW5ndGgsIHRydWUpXG4gICAgb2ZmICs9IDRcbiAgICBkYXRhLnNldChuYW1lLCBvZmYpXG4gICAgb2ZmICs9IG5hbWUubGVuZ3RoXG4gICAgdmlldy5zZXRVaW50MzIob2ZmLCB2YWx1ZS5sZW5ndGgsIHRydWUpXG4gICAgb2ZmICs9IDRcbiAgICBkYXRhLnNldCh2YWx1ZSwgb2ZmKVxuICAgIG9mZiArPSB2YWx1ZS5sZW5ndGhcbiAgfVxuICBkYXRhLnNldChib2R5LCBvZmYpXG5cbiAgY3RybFtDVFJMX1NUQVRVU10gPSBzdGF0dXMgJiAweGZmZmZcbiAgY3RybFtDVFJMX0VSUl9DT0RFXSA9IEVSUl9PS1xuICBjdHJsW0NUUkxfTlVNX0hFQURFUlNdID0gaGVhZGVycy5sZW5ndGhcbiAgY3RybFtDVFJMX0hFQURFUlNfTEVOXSA9IGhlYWRlcnNMZW5cbiAgY3RybFtDVFJMX0JPRFlfTEVOXSA9IGJvZHkubGVuZ3RoXG4gIGN0cmxbQ1RSTF9FUlJfTVNHX0xFTl0gPSAwXG4gIHJldHVybiB0cnVlXG59XG5cbi8qKiBXcml0ZSBhbiBlcnJvciBpbnRvIHRoZSBTQUIuIERvZXMgTk9UIGZsaXAgdGhlIHNpZ25hbCBzbG90LiAqL1xuZXhwb3J0IGZ1bmN0aW9uIHdyaXRlRXJyb3JJbnRvKFxuICBzYWI6IFNoYXJlZEFycmF5QnVmZmVyLFxuICBlcnJDb2RlOiBudW1iZXIsXG4gIG1lc3NhZ2U6IHN0cmluZyxcbik6IHZvaWQge1xuICBjb25zdCBjdHJsID0gbmV3IEludDMyQXJyYXkoc2FiLCAwLCBDVFJMX1NMT1RTKVxuICBjb25zdCBlbmNvZGVkID0gX2VuYy5lbmNvZGUobWVzc2FnZSlcbiAgLy8gVHJ1bmNhdGUgaWYgdGhlIG1lc3NhZ2UgaXRzZWxmIGRvZXNuJ3QgZml0IOKAlCBhIHRydW5jYXRlZCBkaWFnbm9zdGljXG4gIC8vIGJlYXRzIGEgaGFuZy4gVGhlIGNhdGVnb3J5IGNvZGUgY2FycmllcyB0aGUgZXNzZW50aWFsIGluZm9ybWF0aW9uLlxuICBjb25zdCBtYXhMZW4gPSBzYWIuYnl0ZUxlbmd0aCAtIERBVEFfT0ZGU0VUXG4gIGNvbnN0IGZpbmFsTGVuID0gTWF0aC5taW4oZW5jb2RlZC5sZW5ndGgsIG1heExlbilcbiAgbmV3IFVpbnQ4QXJyYXkoc2FiLCBEQVRBX09GRlNFVCwgZmluYWxMZW4pLnNldChlbmNvZGVkLnN1YmFycmF5KDAsIGZpbmFsTGVuKSlcbiAgY3RybFtDVFJMX1NUQVRVU10gPSAwXG4gIGN0cmxbQ1RSTF9FUlJfQ09ERV0gPSBlcnJDb2RlXG4gIGN0cmxbQ1RSTF9OVU1fSEVBREVSU10gPSAwXG4gIGN0cmxbQ1RSTF9IRUFERVJTX0xFTl0gPSAwXG4gIGN0cmxbQ1RSTF9CT0RZX0xFTl0gPSAwXG4gIGN0cmxbQ1RSTF9FUlJfTVNHX0xFTl0gPSBmaW5hbExlblxufVxuXG4vKipcbiAqIERlY29kZSB3aGF0ZXZlciB0aGUgU0FCIGN1cnJlbnRseSBob2xkcy4gT24gc3VjY2VzcyByZXR1cm5zIHRoZVxuICogcmVzcG9uc2UgcmVjb3JkOyBvbiBlcnJvciB0aHJvd3Mgd2l0aCBhIHNlbnRpbmVsLWNhcnJ5aW5nIG1lc3NhZ2VcbiAqIHNvIGFkYXB0ZXItd2FzbS1jbSdzIExheWVyLTIgbWFwcGVyIGNsYXNzaWZpZXMgdGhlIHRocm93IGNvcnJlY3RseS5cbiAqXG4gKiBUaGUgc2lnbmFsIHNsb3QgaXMgTk9UIHJlYWQgaGVyZSDigJQgdGhlIGNhbGxlciBoYXMgYWxyZWFkeVxuICogb2JzZXJ2ZWQgaXQgKHZpYSBBdG9taWNzLndhaXQpIGJlZm9yZSBjYWxsaW5nLlxuICovXG5leHBvcnQgZnVuY3Rpb24gZGVjb2RlUmVzcG9uc2Uoc2FiOiBTaGFyZWRBcnJheUJ1ZmZlcik6IFdhc21vc0hvc3RIdHRwUmVzcG9uc2Uge1xuICBjb25zdCBjdHJsID0gbmV3IEludDMyQXJyYXkoc2FiLCAwLCBDVFJMX1NMT1RTKVxuICBjb25zdCBlcnJDb2RlID0gY3RybFtDVFJMX0VSUl9DT0RFXSFcbiAgaWYgKGVyckNvZGUgIT09IEVSUl9PSykge1xuICAgIGNvbnN0IG1zZ0xlbiA9IGN0cmxbQ1RSTF9FUlJfTVNHX0xFTl0hXG4gICAgY29uc3QgbXNnID1cbiAgICAgIG1zZ0xlbiA+IDBcbiAgICAgICAgPyBfZGVjLmRlY29kZShuZXcgVWludDhBcnJheShzYWIsIERBVEFfT0ZGU0VULCBtc2dMZW4pKVxuICAgICAgICA6IGB3YXNtb3M6aG9zdC9odHRwOiBlcnJvciBjb2RlICR7ZXJyQ29kZX1gXG4gICAgdGhyb3cgbmV3IEVycm9yKG1zZylcbiAgfVxuXG4gIGNvbnN0IHN0YXR1cyA9IGN0cmxbQ1RSTF9TVEFUVVNdISAmIDB4ZmZmZlxuICBjb25zdCBudW1IZWFkZXJzID0gY3RybFtDVFJMX05VTV9IRUFERVJTXSFcbiAgY29uc3QgaGVhZGVyc0xlbiA9IGN0cmxbQ1RSTF9IRUFERVJTX0xFTl0hXG4gIGNvbnN0IGJvZHlMZW4gPSBjdHJsW0NUUkxfQk9EWV9MRU5dIVxuXG4gIGNvbnN0IGRhdGEgPSBuZXcgVWludDhBcnJheShzYWIsIERBVEFfT0ZGU0VULCBoZWFkZXJzTGVuICsgYm9keUxlbilcbiAgY29uc3QgdmlldyA9IG5ldyBEYXRhVmlldyhzYWIsIERBVEFfT0ZGU0VULCBoZWFkZXJzTGVuICsgYm9keUxlbilcbiAgY29uc3QgaGVhZGVyczogW3N0cmluZywgVWludDhBcnJheV1bXSA9IG5ldyBBcnJheShudW1IZWFkZXJzKVxuICBsZXQgb2ZmID0gMFxuICBmb3IgKGxldCBpID0gMDsgaSA8IG51bUhlYWRlcnM7IGkrKykge1xuICAgIGNvbnN0IG5hbWVMZW4gPSB2aWV3LmdldFVpbnQzMihvZmYsIHRydWUpXG4gICAgb2ZmICs9IDRcbiAgICBjb25zdCBuYW1lID0gX2RlYy5kZWNvZGUoZGF0YS5zdWJhcnJheShvZmYsIG9mZiArIG5hbWVMZW4pKVxuICAgIG9mZiArPSBuYW1lTGVuXG4gICAgY29uc3QgdmFsdWVMZW4gPSB2aWV3LmdldFVpbnQzMihvZmYsIHRydWUpXG4gICAgb2ZmICs9IDRcbiAgICAvLyBDb3B5IHNvIHRoZSByZXR1cm5lZCBVaW50OEFycmF5IGlzIGluZGVwZW5kZW50IG9mIHRoZSBTQUIg4oCUXG4gICAgLy8gdGhlIFNBQiBpcyBhYm91dCB0byBiZSByZXVzZWQgZm9yIHRoZSBuZXh0IHJlcXVlc3QuXG4gICAgY29uc3QgdmFsdWUgPSBuZXcgVWludDhBcnJheSh2YWx1ZUxlbilcbiAgICB2YWx1ZS5zZXQoZGF0YS5zdWJhcnJheShvZmYsIG9mZiArIHZhbHVlTGVuKSlcbiAgICBvZmYgKz0gdmFsdWVMZW5cbiAgICBoZWFkZXJzW2ldID0gW25hbWUsIHZhbHVlXVxuICB9XG4gIGNvbnN0IGJvZHkgPSBuZXcgVWludDhBcnJheShib2R5TGVuKVxuICBib2R5LnNldChkYXRhLnN1YmFycmF5KGhlYWRlcnNMZW4sIGhlYWRlcnNMZW4gKyBib2R5TGVuKSlcbiAgcmV0dXJuIHsgc3RhdHVzLCBoZWFkZXJzLCBib2R5IH1cbn1cbiIsICIvKipcbiAqIFdpcmUgZm9ybWF0IGZvciB0aGUgU2hhcmVkQXJyYXlCdWZmZXItYmFzZWQgc3luYyBXZWJTb2NrZXQgYnJpZGdlLlxuICpcbiAqIFNpYmxpbmcgdG8gYGh0dHAtcHJvdG9jb2wudHNgLiBTYW1lIHNoYXBlIOKAlCBjb250cm9sIHNlY3Rpb24gb2ZcbiAqIGZpeGVkIGkzMiBzbG90cyBmb2xsb3dlZCBieSBhIGRhdGEgc2VjdGlvbiwgb25lIFNBQiBwZXIgd2FzbS1zaWRlXG4gKiBjYWxsLCBBdG9taWNzLndhaXQgc2lnbmFsbGluZyDigJQgYnV0IHRoZSBXZWJTb2NrZXQgc3VyZmFjZSBpc1xuICogbXVsdGktb3AgKG9wZW4sIHNlbmQsIHJlY3YsIGNsb3NlKSBhbmQgY29ubmVjdGlvbi1zY29wZWQgcmF0aGVyXG4gKiB0aGFuIG9uZS1zaG90IGxpa2UgSFRUUCBmZXRjaC5cbiAqXG4gKiAjIyBUaGUgYmlkaXJlY3Rpb25hbC1idWZmZXIgY2hhbGxlbmdlXG4gKlxuICogV2ViU29ja2V0IGlzIHB1c2gtZHJpdmVuIG9uIHRoZSBuZXR3b3JrIHNpZGUgKHRoZSBwZWVyIHNlbmRzIGZyYW1lc1xuICogd2hlbmV2ZXIgaXQgd2FudHMpIGJ1dCBwdWxsLWRyaXZlbiBvbiB0aGUgd2FzbSBzaWRlICh0aGUgd2FzbSBjYWxsc1xuICogYHJlY3ZgIHdoZW4gcmVhZHkpLiBGcmFtZXMgdGhhdCBhcnJpdmUgYmVmb3JlIHRoZSB3YXNtIGNhbGxzIGByZWN2YFxuICogTVVTVCBiZSBidWZmZXJlZCBieSB0aGUgYXN5bmMtc2lkZSBkcml2ZXIg4oCUIHRoZXkgY2FuJ3QgYmUgZHJvcHBlZFxuICogd2l0aG91dCBicmVha2luZyBhcHBsaWNhdGlvbiBzZW1hbnRpY3MuIEZyYW1lcyB0aGF0IGFycml2ZSBhZnRlclxuICogdGhlIHdhc20ncyBgcmVjdmAgU0FCIGlzIHJlZ2lzdGVyZWQgd2FrZSB0aGUgd2FpdGVyIGltbWVkaWF0ZWx5LlxuICpcbiAqIFRoYXQgYnVmZmVyaW5nIGxpdmVzIGluIHRoZSB0cmFuc3BvcnQgbW9kdWxlIChgd2Vic29ja2V0LW5vZGUudHNgXG4gKiAvIGB3ZWJzb2NrZXQtYnJvd3Nlci50c2ApLCBrZXllZCBieSBjb25uZWN0aW9uIGlkIOKAlCB0aGlzIHByb3RvY29sXG4gKiBmaWxlIG9ubHkgZGVmaW5lcyB0aGUgb24td2lyZSBzaGFwZSBlYWNoIG9wIHVzZXMuXG4gKlxuICogIyMgU0FCIGxheW91dCAoc2hhcmVkIGFjcm9zcyBhbGwgNCBvcHMpXG4gKlxuICogVGhlIGNvbnRyb2wgc2VjdGlvbiBpcyBhIGZpeGVkIDgtc2xvdCBJbnQzMkFycmF5IGF0IHRoZSBzdGFydDpcbiAqXG4gKiAgIHNsb3QgMDogc2lnbmFsICAgICAgICAgICAg4oCUIDAgPSBwZW5kaW5nLCAxID0gcmVhZHkuIEF0b21pY3Mud2FpdCB0YXJnZXQuXG4gKiAgIHNsb3QgMTogZXJyb3IgY29kZSAgICAgICAg4oCUIDAgPSBvaywgb3RoZXJ3aXNlIG9uZSBvZiBFUlJfKiAoc2VlIGJlbG93KS5cbiAqICAgc2xvdCAyOiByZXN1bHQtMSAgICAgICAgICDigJQgb3Atc3BlY2lmaWM6XG4gKiAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgb3BlbjogY29ubmVjdGlvbiBpZCAodTMyKVxuICogICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgIHJlY3Y6IGZyYW1lIGtpbmQgKDA9dGV4dCwgMT1iaW5hcnkpXG4gKiAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgc2VuZC9jbG9zZTogMFxuICogICBzbG90IDM6IHJlc3VsdC0yICAgICAgICAgIOKAlCBvcC1zcGVjaWZpYzpcbiAqICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICByZWN2OiBwYXlsb2FkIGJ5dGUgbGVuZ3RoXG4gKiAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgb3Blbi9zZW5kL2Nsb3NlOiAwXG4gKiAgIHNsb3QgNDogcmVzZXJ2ZWRcbiAqICAgc2xvdCA1OiByZXNlcnZlZFxuICogICBzbG90IDY6IGVycm9yIG1zZyBsZW5ndGggIOKAlCBieXRlcyBvZiBVVEYtOCBlcnJvciBtZXNzYWdlIG9uIGZhaWx1cmUuXG4gKiAgIHNsb3QgNzogcmVzZXJ2ZWQgICAgICAgICAg4oCUIGZvciBmdXR1cmUgZ3Jvd3RoLlxuICpcbiAqIERhdGEgc2VjdGlvbiBzdGFydHMgYXQgREFUQV9PRkZTRVQgKDMyIGJ5dGVzID0gOCDDlyBpMzIpIGFuZCBob2xkc1xuICogZWl0aGVyIHRoZSByZWN2IHBheWxvYWQgKG9uIHN1Y2Nlc3MpIG9yIHRoZSBVVEYtOCBlcnJvciBtZXNzYWdlXG4gKiAob24gZmFpbHVyZSkuIE9wZW4gLyBzZW5kIC8gY2xvc2UgaGF2ZSBubyBkYXRhLXNlY3Rpb24gcGF5bG9hZC5cbiAqXG4gKiAjIyBGcmFtZSBraW5kc1xuICpcbiAqIFdlYlNvY2tldCBmcmFtZXMgY2FycnkgYSB0ZXh0L2JpbmFyeSB0YWcuIFRleHQgZnJhbWVzJyBwYXlsb2FkcyBhcmVcbiAqIHZhbGlkYXRlZCBVVEYtODsgYmluYXJ5IGZyYW1lcyBhcmUgb3BhcXVlIGJ5dGVzLiBJbiB0aGUgU0FCIHdlXG4gKiBhbHdheXMgd3JpdGUgcmF3IGJ5dGVzIChVVEYtOC1lbmNvZGVkIG9uIHRoZSB0ZXh0IHBhdGgpIGFuZCB0aGVcbiAqIHJlY2VpdmVyIGRlY29kZXMgYmFzZWQgb24gdGhlIEZSQU1FX0tJTkQgc2xvdC5cbiAqXG4gKiAjIyBFcnJvciBjb2Rlc1xuICpcbiAqIFJldXNlZCB2ZXJiYXRpbSBmcm9tIGBodHRwLXByb3RvY29sLnRzYCBzbyBhZGFwdGVyLXdhc20tY20nc1xuICogTGF5ZXItMiBlcnJvciBjbGFzc2lmaWVyIGxhbmRzIG9uIHRoZSBzYW1lIGBlcnJvci1jYXRlZ29yeWBcbiAqIHZhcmlhbnRzLiBFdmVyeSBjYXRlZ29yeSBhbHNvIGVtaXRzIGEgc2VudGluZWwtY2FycnlpbmcgbWVzc2FnZSBzb1xuICogdGhlIHN0cmluZy1iYXNlZCBtYXBwZXIgc3RpbGwgY2xhc3NpZmllcyBvbiB0aGUgdGhyb3cgc2lkZS5cbiAqL1xuXG4vKiogRnJhbWUgdmFyaWFudCBlbWl0dGVkIC8gY29uc3VtZWQgYnkgdGhlIHN5bmMtc2lkZSBDb25uZWN0aW9uIEFQSS4gKi9cbmV4cG9ydCB0eXBlIFdzRnJhbWUgPVxuICB8IHsgcmVhZG9ubHkgdGFnOiAndGV4dCc7IHJlYWRvbmx5IHZhbDogc3RyaW5nIH1cbiAgfCB7IHJlYWRvbmx5IHRhZzogJ2JpbmFyeSc7IHJlYWRvbmx5IHZhbDogVWludDhBcnJheSB9XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBEdWNrLXR5cGVkIFdlYlNvY2tldCBjdG9yIC8gaW5zdGFuY2Ugc2hhcGVzIGFuZCB0aGUgc3luYy1zaWRlXG4vLyBDb25uZWN0aW9uIGNsYXNzIGNvbnRyYWN0LiBLZXB0IGhlcmUgKHJhdGhlciB0aGFuIGluIGVhY2ggdHJhbnNwb3J0XG4vLyBtb2R1bGUpIHNvIGJyb3dzZXIgLyBqc3BpIGRvbid0IGhhdmUgdG8gcmVhY2ggYWNyb3NzIHRvIHdlYnNvY2tldC1cbi8vIG5vZGUudHMg4oCUIHdoaWNoIGltcG9ydHMgYG5vZGU6d29ya2VyX3RocmVhZHNgIOKAlCBqdXN0IHRvIG5hbWUgYSB0eXBlLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuZXhwb3J0IGludGVyZmFjZSBXZWJzb2NrZXRDdG9yIHtcbiAgbmV3IChcbiAgICB1cmw6IHN0cmluZyxcbiAgICBwcm90b2NvbHM/OiBzdHJpbmcgfCByZWFkb25seSBzdHJpbmdbXSxcbiAgICAvLyBUaGUgYHdzYCBucG0gcGFja2FnZSBhY2NlcHRzIGEgdGhpcmQgb3B0aW9ucyBhcmcgZm9yIGhlYWRlcnM7XG4gICAgLy8gYnJvd3NlciBgV2ViU29ja2V0YCBkb2Vzbid0LiBQYXNzaW5nIGl0IGlzIGhhcm1sZXNzIGluIGJyb3dzZXJzXG4gICAgLy8gKGV4dHJhIGFyZyBpcyBpZ25vcmVkKSBzbyBiYWNrZW5kcyB0aGF0IHN1cHBvcnQgaXQgYWx3YXlzIGZvcndhcmQuXG4gICAgb3B0aW9ucz86IHsgaGVhZGVycz86IFJlY29yZDxzdHJpbmcsIHN0cmluZz4gfSxcbiAgKTogV2Vic29ja2V0SW5zdGFuY2Vcbn1cblxuZXhwb3J0IGludGVyZmFjZSBXZWJzb2NrZXRJbnN0YW5jZSB7XG4gIGJpbmFyeVR5cGU6IHN0cmluZ1xuICByZWFkeVN0YXRlOiBudW1iZXJcbiAgc2VuZChkYXRhOiBzdHJpbmcgfCBVaW50OEFycmF5IHwgQXJyYXlCdWZmZXIpOiB2b2lkXG4gIGNsb3NlKGNvZGU/OiBudW1iZXIsIHJlYXNvbj86IHN0cmluZyk6IHZvaWRcbiAgYWRkRXZlbnRMaXN0ZW5lcihcbiAgICB0eXBlOiAnb3BlbicgfCAnbWVzc2FnZScgfCAnY2xvc2UnIHwgJ2Vycm9yJyxcbiAgICBsaXN0ZW5lcjogKGV2OiB1bmtub3duKSA9PiB2b2lkLFxuICApOiB2b2lkXG4gIHJlbW92ZUV2ZW50TGlzdGVuZXIoXG4gICAgdHlwZTogJ29wZW4nIHwgJ21lc3NhZ2UnIHwgJ2Nsb3NlJyB8ICdlcnJvcicsXG4gICAgbGlzdGVuZXI6IChldjogdW5rbm93bikgPT4gdm9pZCxcbiAgKTogdm9pZFxufVxuXG4vKiogVGhlIFdzQ29ubmVjdGlvbiBjbGFzcyBzaGFwZSBqY28gLyBjYWxsZXJzIHNlZSBvbiB0aGUgc3luYyBzaWRlLiAqL1xuZXhwb3J0IGludGVyZmFjZSBXc0Nvbm5lY3Rpb25DbHMge1xuICBvcGVuKFxuICAgIHVybDogc3RyaW5nLFxuICAgIHN1YnByb3RvY29scz86IHJlYWRvbmx5IHN0cmluZ1tdLFxuICAgIGhlYWRlcnM/OiBSZWFkb25seUFycmF5PHJlYWRvbmx5IFtzdHJpbmcsIFVpbnQ4QXJyYXldPixcbiAgKTogV3NDb25uZWN0aW9uSW5zdGFuY2Vcbn1cblxuZXhwb3J0IGludGVyZmFjZSBXc0Nvbm5lY3Rpb25JbnN0YW5jZSB7XG4gIHNlbmQoZnJhbWU6IFdzRnJhbWUpOiB2b2lkXG4gIHJlY3YoKTogV3NGcmFtZVxuICBjbG9zZShjb2RlPzogbnVtYmVyLCByZWFzb24/OiBzdHJpbmcpOiB2b2lkXG59XG5cbi8qKiBpMzIgb2Zmc2V0cyBpbnRvIHRoZSBjb250cm9sIHNlY3Rpb24uICovXG5leHBvcnQgY29uc3QgV1NfQ1RSTF9TSUdOQUwgPSAwXG5leHBvcnQgY29uc3QgV1NfQ1RSTF9FUlJfQ09ERSA9IDFcbmV4cG9ydCBjb25zdCBXU19DVFJMX1JFU18xID0gMlxuZXhwb3J0IGNvbnN0IFdTX0NUUkxfUkVTXzIgPSAzXG5leHBvcnQgY29uc3QgV1NfQ1RSTF9SRVNFUlZFRF9BID0gNFxuZXhwb3J0IGNvbnN0IFdTX0NUUkxfUkVTRVJWRURfQiA9IDVcbmV4cG9ydCBjb25zdCBXU19DVFJMX0VSUl9NU0dfTEVOID0gNlxuZXhwb3J0IGNvbnN0IFdTX0NUUkxfUkVTRVJWRURfQyA9IDdcblxuLyoqIE51bWJlciBvZiBpMzIgc2xvdHMgaW4gdGhlIGNvbnRyb2wgc2VjdGlvbi4gKi9cbmV4cG9ydCBjb25zdCBXU19DVFJMX1NMT1RTID0gOFxuLyoqIEJ5dGUgb2Zmc2V0IHdoZXJlIHRoZSBkYXRhIHNlY3Rpb24gc3RhcnRzLiAqL1xuZXhwb3J0IGNvbnN0IFdTX0RBVEFfT0ZGU0VUID0gV1NfQ1RSTF9TTE9UUyAqIDRcblxuLyoqIFNpZ25hbCB2YWx1ZXMgd3JpdHRlbiB0byBXU19DVFJMX1NJR05BTC4gKi9cbmV4cG9ydCBjb25zdCBXU19TSUdOQUxfUEVORElORyA9IDBcbmV4cG9ydCBjb25zdCBXU19TSUdOQUxfUkVBRFkgPSAxXG5cbi8qKiBGcmFtZSBraW5kIHZhbHVlcyB3cml0dGVuIHRvIFdTX0NUUkxfUkVTXzEgYnkgYHJlY3ZgIHJlc3BvbnNlcy4gKi9cbmV4cG9ydCBjb25zdCBXU19GUkFNRV9URVhUID0gMFxuZXhwb3J0IGNvbnN0IFdTX0ZSQU1FX0JJTkFSWSA9IDFcblxuLyoqXG4gKiBFcnJvciBjb2Rlcy4gTnVtZXJpYyB0YXhvbm9teSBtaXJyb3JzIHRoZSBXSVQgYGVycm9yLWNhdGVnb3J5YFxuICogdmFyaWFudHMgaW4gYHdhc21vczpydW50aW1lL3R5cGVzYCDigJQgc2FtZSBhcyB0aGUgSFRUUCBwcm90b2NvbFxuICogKGtlcHQgaW5saW5lIHJhdGhlciB0aGFuIHNoYXJlZCBzbyB0aGUgdHdvIHByb3RvY29sIG1vZHVsZXMgc3RheVxuICogaW5kZXBlbmRlbnRseSB1bmRlcnN0YW5kYWJsZSkuXG4gKi9cbmV4cG9ydCBjb25zdCBXU19FUlJfT0sgPSAwXG5leHBvcnQgY29uc3QgV1NfRVJSX1RJTUVPVVQgPSAxXG5leHBvcnQgY29uc3QgV1NfRVJSX05FVFdPUksgPSAyXG5leHBvcnQgY29uc3QgV1NfRVJSX0lOVkFMSURfQVJHID0gM1xuZXhwb3J0IGNvbnN0IFdTX0VSUl9UT09fTEFSR0UgPSA0XG5leHBvcnQgY29uc3QgV1NfRVJSX1VOU1VQUE9SVEVEID0gNVxuZXhwb3J0IGNvbnN0IFdTX0VSUl9DTE9TRUQgPSA2XG5leHBvcnQgY29uc3QgV1NfRVJSX09USEVSID0gOTlcblxuLyoqXG4gKiBEZWZhdWx0IFNBQiBzaXplIOKAlCA0IE1pQiwgbWF0Y2hpbmcgdGhlIEhUVFAgdHJhbnNwb3J0LiBGcmFtZXNcbiAqIGxhcmdlciB0aGFuIHRoaXMgdHJpcCBXU19FUlJfVE9PX0xBUkdFIG9uIHRoZSByZWN2IHNpZGU7IGNhbGxlcnNcbiAqIHdpdGggYmlnZ2VyLWZyYW1lIHVzZSBjYXNlcyBidW1wIGBidWZmZXJCeXRlc2AgYXQgZW5hYmxlLXRpbWUuXG4gKi9cbmV4cG9ydCBjb25zdCBXU19ERUZBVUxUX0JVRkZFUl9CWVRFUyA9IDQgKiAxMDI0ICogMTAyNFxuXG4vKiogTWluaW11bSBTQUIgc2l6ZSDigJQgY29udHJvbCBzZWN0aW9uICsgYSB0b2tlbiBvZiBkYXRhIHJvb20uICovXG5leHBvcnQgY29uc3QgV1NfTUlOX0JVRkZFUl9CWVRFUyA9IFdTX0RBVEFfT0ZGU0VUICsgNjRcblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIE1lc3NhZ2UgZW52ZWxvcGVzIOKAlCB0aHJlYWQtQSDihpIgdGhyZWFkLUIgcmVxdWVzdCBzaGFwZXMuIEFsbFxuLy8gc3RydWN0dXJlZC1jbG9uZS1zYWZlIChwcmltaXRpdmVzICsgdHlwZWQgYXJyYXlzICsgU2hhcmVkQXJyYXlCdWZmZXIpLlxuLy8gVGhlIGRpc2NyaW1pbmF0b3IgZmllbGQgaXMgbmFtZXNwYWNlZCBzbyB0aGUgcGFyZW50J3Mgc2hhcmVkXG4vLyBgJ21lc3NhZ2UnYCBsaXN0ZW5lciBjYW4gZGlzdGluZ3Vpc2ggdGhlc2UgZnJvbSBIVFRQIHRyYWZmaWMuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG5leHBvcnQgaW50ZXJmYWNlIFdzT3BlblJlcXVlc3RNZXNzYWdlIHtcbiAgcmVhZG9ubHkgX193YXNtb3NXczogJ29wZW4nXG4gIHJlYWRvbmx5IHNhYjogU2hhcmVkQXJyYXlCdWZmZXJcbiAgcmVhZG9ubHkgdXJsOiBzdHJpbmdcbiAgcmVhZG9ubHkgc3VicHJvdG9jb2xzPzogcmVhZG9ubHkgc3RyaW5nW11cbiAgcmVhZG9ubHkgaGVhZGVycz86IFJlYWRvbmx5QXJyYXk8cmVhZG9ubHkgW3N0cmluZywgVWludDhBcnJheV0+XG59XG5cbmV4cG9ydCBpbnRlcmZhY2UgV3NTZW5kUmVxdWVzdE1lc3NhZ2Uge1xuICByZWFkb25seSBfX3dhc21vc1dzOiAnc2VuZCdcbiAgcmVhZG9ubHkgc2FiOiBTaGFyZWRBcnJheUJ1ZmZlclxuICByZWFkb25seSBjb25uSWQ6IG51bWJlclxuICByZWFkb25seSBmcmFtZTogV3NGcmFtZVxufVxuXG5leHBvcnQgaW50ZXJmYWNlIFdzUmVjdlJlcXVlc3RNZXNzYWdlIHtcbiAgcmVhZG9ubHkgX193YXNtb3NXczogJ3JlY3YnXG4gIHJlYWRvbmx5IHNhYjogU2hhcmVkQXJyYXlCdWZmZXJcbiAgcmVhZG9ubHkgY29ubklkOiBudW1iZXJcbn1cblxuZXhwb3J0IGludGVyZmFjZSBXc0Nsb3NlUmVxdWVzdE1lc3NhZ2Uge1xuICByZWFkb25seSBfX3dhc21vc1dzOiAnY2xvc2UnXG4gIHJlYWRvbmx5IHNhYjogU2hhcmVkQXJyYXlCdWZmZXJcbiAgcmVhZG9ubHkgY29ubklkOiBudW1iZXJcbiAgcmVhZG9ubHkgY29kZT86IG51bWJlclxuICByZWFkb25seSByZWFzb24/OiBzdHJpbmdcbn1cblxuZXhwb3J0IHR5cGUgV3NSZXF1ZXN0TWVzc2FnZSA9XG4gIHwgV3NPcGVuUmVxdWVzdE1lc3NhZ2VcbiAgfCBXc1NlbmRSZXF1ZXN0TWVzc2FnZVxuICB8IFdzUmVjdlJlcXVlc3RNZXNzYWdlXG4gIHwgV3NDbG9zZVJlcXVlc3RNZXNzYWdlXG5cbmV4cG9ydCBmdW5jdGlvbiBpc1dzUmVxdWVzdE1lc3NhZ2UobXNnOiB1bmtub3duKTogbXNnIGlzIFdzUmVxdWVzdE1lc3NhZ2Uge1xuICBpZiAodHlwZW9mIG1zZyAhPT0gJ29iamVjdCcgfHwgbXNnID09PSBudWxsKSByZXR1cm4gZmFsc2VcbiAgY29uc3QgdGFnID0gKG1zZyBhcyB7IF9fd2FzbW9zV3M/OiB1bmtub3duIH0pLl9fd2FzbW9zV3NcbiAgcmV0dXJuIHRhZyA9PT0gJ29wZW4nIHx8IHRhZyA9PT0gJ3NlbmQnIHx8IHRhZyA9PT0gJ3JlY3YnIHx8IHRhZyA9PT0gJ2Nsb3NlJ1xufVxuXG5jb25zdCBfZW5jID0gbmV3IFRleHRFbmNvZGVyKClcbmNvbnN0IF9kZWMgPSBuZXcgVGV4dERlY29kZXIoKVxuXG4vKipcbiAqIEVuY29kZSBhIHN1Y2Nlc3NmdWwgYG9wZW5gIHJlc3BvbnNlIGludG8gdGhlIFNBQi4gV3JpdGVzIHRoZVxuICogYXNzaWduZWQgY29ubmVjdGlvbiBpZCBpbnRvIFJFU18xLiBOZXZlciBvdmVyZmxvd3MgKG5vIGRhdGFcbiAqIHNlY3Rpb24gd3JpdHRlbikg4oCUIGFsd2F5cyByZXR1cm5zIGB0cnVlYC5cbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIGVuY29kZU9wZW5TdWNjZXNzKHNhYjogU2hhcmVkQXJyYXlCdWZmZXIsIGNvbm5JZDogbnVtYmVyKTogdHJ1ZSB7XG4gIGNvbnN0IGN0cmwgPSBuZXcgSW50MzJBcnJheShzYWIsIDAsIFdTX0NUUkxfU0xPVFMpXG4gIGN0cmxbV1NfQ1RSTF9FUlJfQ09ERV0gPSBXU19FUlJfT0tcbiAgY3RybFtXU19DVFJMX1JFU18xXSA9IGNvbm5JZCB8IDBcbiAgY3RybFtXU19DVFJMX1JFU18yXSA9IDBcbiAgY3RybFtXU19DVFJMX0VSUl9NU0dfTEVOXSA9IDBcbiAgcmV0dXJuIHRydWVcbn1cblxuLyoqXG4gKiBFbmNvZGUgYSBzdWNjZXNzZnVsIGBzZW5kYCBvciBgY2xvc2VgIHJlc3BvbnNlLiBObyBkYXRhLXNlY3Rpb25cbiAqIHBheWxvYWQ7IGp1c3QgZmxpcHMgRVJSX0NPREUgdG8gT0suXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBlbmNvZGVWb2lkU3VjY2VzcyhzYWI6IFNoYXJlZEFycmF5QnVmZmVyKTogdHJ1ZSB7XG4gIGNvbnN0IGN0cmwgPSBuZXcgSW50MzJBcnJheShzYWIsIDAsIFdTX0NUUkxfU0xPVFMpXG4gIGN0cmxbV1NfQ1RSTF9FUlJfQ09ERV0gPSBXU19FUlJfT0tcbiAgY3RybFtXU19DVFJMX1JFU18xXSA9IDBcbiAgY3RybFtXU19DVFJMX1JFU18yXSA9IDBcbiAgY3RybFtXU19DVFJMX0VSUl9NU0dfTEVOXSA9IDBcbiAgcmV0dXJuIHRydWVcbn1cblxuLyoqXG4gKiBFbmNvZGUgYSBzdWNjZXNzZnVsIGByZWN2YCByZXNwb25zZS4gRnJhbWUga2luZCBnb2VzIGluIFJFU18xO1xuICogcGF5bG9hZCBsZW5ndGggZ29lcyBpbiBSRVNfMjsgVVRGLTggYnl0ZXMgKHRleHQpIG9yIHJhdyBieXRlc1xuICogKGJpbmFyeSkgZmlsbCB0aGUgZGF0YSBzZWN0aW9uLiBSZXR1cm5zIGBmYWxzZWAgb24gb3ZlcmZsb3cgKGFuZFxuICogaGFzIHdyaXR0ZW4gV1NfRVJSX1RPT19MQVJHRSBpbnRvIHRoZSBTQUIpLlxuICovXG5leHBvcnQgZnVuY3Rpb24gZW5jb2RlUmVjdlN1Y2Nlc3Moc2FiOiBTaGFyZWRBcnJheUJ1ZmZlciwgZnJhbWU6IFdzRnJhbWUpOiBib29sZWFuIHtcbiAgY29uc3QgcGF5bG9hZCA9IGZyYW1lLnRhZyA9PT0gJ3RleHQnID8gX2VuYy5lbmNvZGUoZnJhbWUudmFsKSA6IGZyYW1lLnZhbFxuICBpZiAoV1NfREFUQV9PRkZTRVQgKyBwYXlsb2FkLmxlbmd0aCA+IHNhYi5ieXRlTGVuZ3RoKSB7XG4gICAgd3JpdGVXc0Vycm9ySW50byhcbiAgICAgIHNhYixcbiAgICAgIFdTX0VSUl9UT09fTEFSR0UsXG4gICAgICBgd2FzbW9zOmhvc3Qvd2Vic29ja2V0OiByZWN2IGZyYW1lIHRvbyBsYXJnZSAoJHtwYXlsb2FkLmxlbmd0aH0gYnl0ZXMpIGAgK1xuICAgICAgICBgZm9yIHNoYXJlZCBidWZmZXIgKCR7c2FiLmJ5dGVMZW5ndGh9IGJ5dGVzIHRvdGFsKS4gYCArXG4gICAgICAgIGBJbmNyZWFzZSB0aGUgY2xpZW50J3MgYnVmZmVyQnl0ZXMgb3B0aW9uLmAsXG4gICAgKVxuICAgIHJldHVybiBmYWxzZVxuICB9XG4gIGNvbnN0IGN0cmwgPSBuZXcgSW50MzJBcnJheShzYWIsIDAsIFdTX0NUUkxfU0xPVFMpXG4gIG5ldyBVaW50OEFycmF5KHNhYiwgV1NfREFUQV9PRkZTRVQsIHBheWxvYWQubGVuZ3RoKS5zZXQocGF5bG9hZClcbiAgY3RybFtXU19DVFJMX0VSUl9DT0RFXSA9IFdTX0VSUl9PS1xuICBjdHJsW1dTX0NUUkxfUkVTXzFdID0gZnJhbWUudGFnID09PSAndGV4dCcgPyBXU19GUkFNRV9URVhUIDogV1NfRlJBTUVfQklOQVJZXG4gIGN0cmxbV1NfQ1RSTF9SRVNfMl0gPSBwYXlsb2FkLmxlbmd0aFxuICBjdHJsW1dTX0NUUkxfRVJSX01TR19MRU5dID0gMFxuICByZXR1cm4gdHJ1ZVxufVxuXG4vKiogV3JpdGUgYW4gZXJyb3IgaW50byB0aGUgU0FCLiBEb2VzIE5PVCBmbGlwIHRoZSBzaWduYWwgc2xvdC4gKi9cbmV4cG9ydCBmdW5jdGlvbiB3cml0ZVdzRXJyb3JJbnRvKFxuICBzYWI6IFNoYXJlZEFycmF5QnVmZmVyLFxuICBlcnJDb2RlOiBudW1iZXIsXG4gIG1lc3NhZ2U6IHN0cmluZyxcbik6IHZvaWQge1xuICBjb25zdCBjdHJsID0gbmV3IEludDMyQXJyYXkoc2FiLCAwLCBXU19DVFJMX1NMT1RTKVxuICBjb25zdCBlbmNvZGVkID0gX2VuYy5lbmNvZGUobWVzc2FnZSlcbiAgY29uc3QgbWF4TGVuID0gc2FiLmJ5dGVMZW5ndGggLSBXU19EQVRBX09GRlNFVFxuICBjb25zdCBmaW5hbExlbiA9IE1hdGgubWluKGVuY29kZWQubGVuZ3RoLCBtYXhMZW4pXG4gIG5ldyBVaW50OEFycmF5KHNhYiwgV1NfREFUQV9PRkZTRVQsIGZpbmFsTGVuKS5zZXQoZW5jb2RlZC5zdWJhcnJheSgwLCBmaW5hbExlbikpXG4gIGN0cmxbV1NfQ1RSTF9FUlJfQ09ERV0gPSBlcnJDb2RlXG4gIGN0cmxbV1NfQ1RSTF9SRVNfMV0gPSAwXG4gIGN0cmxbV1NfQ1RSTF9SRVNfMl0gPSAwXG4gIGN0cmxbV1NfQ1RSTF9FUlJfTVNHX0xFTl0gPSBmaW5hbExlblxufVxuXG4vKipcbiAqIERlY29kZSBhbiBgb3BlbmAgcmVzcG9uc2Ug4oCUIHJldHVybnMgdGhlIGFzc2lnbmVkIGNvbm5lY3Rpb24gaWQgb25cbiAqIHN1Y2Nlc3MsIHRocm93cyB3aXRoIGEgc2VudGluZWwtY2FycnlpbmcgbWVzc2FnZSBvbiBmYWlsdXJlLlxuICovXG5leHBvcnQgZnVuY3Rpb24gZGVjb2RlT3BlblJlc3BvbnNlKHNhYjogU2hhcmVkQXJyYXlCdWZmZXIpOiBudW1iZXIge1xuICBjb25zdCBjdHJsID0gbmV3IEludDMyQXJyYXkoc2FiLCAwLCBXU19DVFJMX1NMT1RTKVxuICBjb25zdCBlcnJDb2RlID0gY3RybFtXU19DVFJMX0VSUl9DT0RFXSFcbiAgaWYgKGVyckNvZGUgIT09IFdTX0VSUl9PSykgdGhyb3cgZGVjb2RlRXJyb3JGcm9tKHNhYiwgZXJyQ29kZSlcbiAgcmV0dXJuIGN0cmxbV1NfQ1RSTF9SRVNfMV0hID4+PiAwXG59XG5cbi8qKlxuICogRGVjb2RlIGEgYHNlbmRgIG9yIGBjbG9zZWAgcmVzcG9uc2Ug4oCUIHJldHVybnMgbm90aGluZyBvbiBzdWNjZXNzLFxuICogdGhyb3dzIG9uIGZhaWx1cmUuXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBkZWNvZGVWb2lkUmVzcG9uc2Uoc2FiOiBTaGFyZWRBcnJheUJ1ZmZlcik6IHZvaWQge1xuICBjb25zdCBjdHJsID0gbmV3IEludDMyQXJyYXkoc2FiLCAwLCBXU19DVFJMX1NMT1RTKVxuICBjb25zdCBlcnJDb2RlID0gY3RybFtXU19DVFJMX0VSUl9DT0RFXSFcbiAgaWYgKGVyckNvZGUgIT09IFdTX0VSUl9PSykgdGhyb3cgZGVjb2RlRXJyb3JGcm9tKHNhYiwgZXJyQ29kZSlcbn1cblxuLyoqXG4gKiBEZWNvZGUgYSBgcmVjdmAgcmVzcG9uc2Ug4oCUIHJldHVybnMgdGhlIGZyYW1lIG9uIHN1Y2Nlc3MsIHRocm93cyBvblxuICogZmFpbHVyZS4gVGhlIHJldHVybmVkIFVpbnQ4QXJyYXkgKGZvciBiaW5hcnkgZnJhbWVzKSBpcyBhIGZyZXNoXG4gKiBjb3B5IHNvIHRoZSBTQUIgaXMgc2FmZSB0byByZXVzZSBmb3IgdGhlIG5leHQgb3AuXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBkZWNvZGVSZWN2UmVzcG9uc2Uoc2FiOiBTaGFyZWRBcnJheUJ1ZmZlcik6IFdzRnJhbWUge1xuICBjb25zdCBjdHJsID0gbmV3IEludDMyQXJyYXkoc2FiLCAwLCBXU19DVFJMX1NMT1RTKVxuICBjb25zdCBlcnJDb2RlID0gY3RybFtXU19DVFJMX0VSUl9DT0RFXSFcbiAgaWYgKGVyckNvZGUgIT09IFdTX0VSUl9PSykgdGhyb3cgZGVjb2RlRXJyb3JGcm9tKHNhYiwgZXJyQ29kZSlcbiAgY29uc3Qga2luZCA9IGN0cmxbV1NfQ1RSTF9SRVNfMV0hXG4gIGNvbnN0IGxlbiA9IGN0cmxbV1NfQ1RSTF9SRVNfMl0hXG4gIGNvbnN0IGJ5dGVzID0gbmV3IFVpbnQ4QXJyYXkobGVuKVxuICBieXRlcy5zZXQobmV3IFVpbnQ4QXJyYXkoc2FiLCBXU19EQVRBX09GRlNFVCwgbGVuKSlcbiAgaWYgKGtpbmQgPT09IFdTX0ZSQU1FX1RFWFQpIHtcbiAgICByZXR1cm4geyB0YWc6ICd0ZXh0JywgdmFsOiBfZGVjLmRlY29kZShieXRlcykgfVxuICB9XG4gIHJldHVybiB7IHRhZzogJ2JpbmFyeScsIHZhbDogYnl0ZXMgfVxufVxuXG5mdW5jdGlvbiBkZWNvZGVFcnJvckZyb20oc2FiOiBTaGFyZWRBcnJheUJ1ZmZlciwgZXJyQ29kZTogbnVtYmVyKTogRXJyb3Ige1xuICBjb25zdCBjdHJsID0gbmV3IEludDMyQXJyYXkoc2FiLCAwLCBXU19DVFJMX1NMT1RTKVxuICBjb25zdCBtc2dMZW4gPSBjdHJsW1dTX0NUUkxfRVJSX01TR19MRU5dIVxuICBjb25zdCBtc2cgPVxuICAgIG1zZ0xlbiA+IDBcbiAgICAgID8gX2RlYy5kZWNvZGUobmV3IFVpbnQ4QXJyYXkoc2FiLCBXU19EQVRBX09GRlNFVCwgbXNnTGVuKSlcbiAgICAgIDogYHdhc21vczpob3N0L3dlYnNvY2tldDogZXJyb3IgY29kZSAke2VyckNvZGV9YFxuICByZXR1cm4gbmV3IEVycm9yKG1zZylcbn1cbiIsICIvKipcbiAqIExpZ2h0d2VpZ2h0IFdlYkFzc2VtYmx5IENvbXBvbmVudCBNb2RlbCBiaW5hcnkgcGFyc2VyXG4gKlxuICogUGFyc2VzIGNvbXBvbmVudCBiaW5hcmllcyB0byBleHRyYWN0IGltcG9ydCBpbmZvcm1hdGlvbiB3aXRob3V0XG4gKiByZXF1aXJpbmcgaGVhdnl3ZWlnaHQgZGVwZW5kZW5jaWVzIGxpa2UgamNvLlxuICpcbiAqIEJhc2VkIG9uIHRoZSBDb21wb25lbnQgTW9kZWwgYmluYXJ5IGZvcm1hdCBzcGVjaWZpY2F0aW9uLlxuICogaHR0cHM6Ly9naXRodWIuY29tL1dlYkFzc2VtYmx5L2NvbXBvbmVudC1tb2RlbC9ibG9iL21haW4vZGVzaWduL212cC9CaW5hcnkubWRcbiAqL1xuXG5pbXBvcnQgdHlwZSB7IFdhc2lJbnRlcmZhY2UgfSBmcm9tICcuLi9jb3JlL3R5cGVzLmpzJ1xuaW1wb3J0IHsgcGFyc2VJbnRlcmZhY2VTdHJpbmcgfSBmcm9tICcuLi9jb3JlL3R5cGVzLmpzJ1xuXG4vKipcbiAqIFBhcnNlZCBpbXBvcnQgaW5mb3JtYXRpb24gZnJvbSBhIGNvbXBvbmVudFxuICovXG5leHBvcnQgaW50ZXJmYWNlIFBhcnNlZEltcG9ydCB7XG4gIC8qKiBUaGUgZnVsbCBpbXBvcnQgbmFtZSAoZS5nLiwgXCJ3YXNpOnJhbmRvbS9yYW5kb21AMC4yLjBcIikgKi9cbiAgbmFtZTogc3RyaW5nXG4gIC8qKiBQYXJzZWQgV0FTSSBpbnRlcmZhY2UgaWYgaXQncyBhIFdBU0kgaW1wb3J0LCBudWxsIG90aGVyd2lzZSAqL1xuICB3YXNpSW50ZXJmYWNlOiBXYXNpSW50ZXJmYWNlIHwgbnVsbFxuICAvKiogSW1wb3J0IGtpbmQgKGluc3RhbmNlLCBmdW5jLCBldGMuKSAqL1xuICBraW5kOiBJbXBvcnRLaW5kXG59XG5cbmV4cG9ydCB0eXBlIEltcG9ydEtpbmQgPVxuICB8ICdtb2R1bGUnXG4gIHwgJ2Z1bmMnXG4gIHwgJ3ZhbHVlJ1xuICB8ICd0eXBlJ1xuICB8ICdjb21wb25lbnQnXG4gIHwgJ2luc3RhbmNlJ1xuXG4vKipcbiAqIFJlc3VsdCBvZiBwYXJzaW5nIGEgY29tcG9uZW50XG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgUGFyc2VkQ29tcG9uZW50SW5mbyB7XG4gIC8qKiBBbGwgaW1wb3J0cyBmb3VuZCBpbiB0aGUgY29tcG9uZW50ICovXG4gIGltcG9ydHM6IFBhcnNlZEltcG9ydFtdXG4gIC8qKiBKdXN0IHRoZSBXQVNJIGltcG9ydHMgKi9cbiAgd2FzaUltcG9ydHM6IFBhcnNlZEltcG9ydFtdXG4gIC8qKiBJbnRlcmZhY2VzIHJlcXVpcmVkIGJ5IHRoZSBjb21wb25lbnQgKi9cbiAgcmVxdWlyZWRJbnRlcmZhY2VzOiBXYXNpSW50ZXJmYWNlW11cbiAgLyoqIFdoZXRoZXIgdGhpcyBhcHBlYXJzIHRvIGJlIGEgdmFsaWQgY29tcG9uZW50ICovXG4gIGlzQ29tcG9uZW50OiBib29sZWFuXG59XG5cbi8vIENvbXBvbmVudCBNb2RlbCBjb25zdGFudHNcbmNvbnN0IENPTVBPTkVOVF9NQUdJQyA9IG5ldyBVaW50OEFycmF5KFsweDAwLCAweDYxLCAweDczLCAweDZkXSkgLy8gXFwwYXNtXG5jb25zdCBDT01QT05FTlRfVkVSU0lPTiA9IG5ldyBVaW50OEFycmF5KFsweDBkLCAweDAwLCAweDAxLCAweDAwXSkgLy8gdmVyc2lvbiAxMyAoY29tcG9uZW50KVxuXG4vLyBTZWN0aW9uIElEcyBmb3IgY29tcG9uZW50cyAoQ29tcG9uZW50IE1vZGVsIGJpbmFyeSBzcGVjKS5cbi8vIDE9Y29yZTptb2R1bGUsIDI9Y29yZTppbnN0YW5jZSwgMz1jb3JlOnR5cGUsIDQ9Y29tcG9uZW50LCA1PWluc3RhbmNlLFxuLy8gNj1hbGlhcywgNz10eXBlLCA4PWNhbm9uLCA5PXN0YXJ0LCAxMD1pbXBvcnQsIDExPWV4cG9ydC5cbmNvbnN0IFNFQ1RJT05fSU1QT1JUID0gMHgwYVxuXG4vLyBFeHRlcm4tZGVzYyBraW5kcyBpbnNpZGUgYSBjb21wb25lbnQgaW1wb3J0LlxuY29uc3QgRVhURVJOX0tJTkRfQ09SRV9NT0RVTEUgPSAweDAwXG5jb25zdCBFWFRFUk5fS0lORF9GVU5DID0gMHgwMVxuY29uc3QgRVhURVJOX0tJTkRfVkFMVUUgPSAweDAyXG5jb25zdCBFWFRFUk5fS0lORF9UWVBFID0gMHgwM1xuY29uc3QgRVhURVJOX0tJTkRfQ09NUE9ORU5UID0gMHgwNFxuY29uc3QgRVhURVJOX0tJTkRfSU5TVEFOQ0UgPSAweDA1XG5cbi8qKlxuICogU2ltcGxlIGJpbmFyeSByZWFkZXIgd2l0aCBMRUIxMjggc3VwcG9ydFxuICovXG5jbGFzcyBCaW5hcnlSZWFkZXIge1xuICBwcml2YXRlIHZpZXc6IERhdGFWaWV3XG4gIHByaXZhdGUgb2Zmc2V0OiBudW1iZXIgPSAwXG5cbiAgY29uc3RydWN0b3IocHJpdmF0ZSBieXRlczogVWludDhBcnJheSkge1xuICAgIHRoaXMudmlldyA9IG5ldyBEYXRhVmlldyhieXRlcy5idWZmZXIsIGJ5dGVzLmJ5dGVPZmZzZXQsIGJ5dGVzLmJ5dGVMZW5ndGgpXG4gIH1cblxuICBnZXQgcG9zaXRpb24oKTogbnVtYmVyIHtcbiAgICByZXR1cm4gdGhpcy5vZmZzZXRcbiAgfVxuXG4gIHNldCBwb3NpdGlvbihwb3M6IG51bWJlcikge1xuICAgIHRoaXMub2Zmc2V0ID0gcG9zXG4gIH1cblxuICBnZXQgcmVtYWluaW5nKCk6IG51bWJlciB7XG4gICAgcmV0dXJuIHRoaXMuYnl0ZXMubGVuZ3RoIC0gdGhpcy5vZmZzZXRcbiAgfVxuXG4gIHJlYWRCeXRlcyhjb3VudDogbnVtYmVyKTogVWludDhBcnJheSB7XG4gICAgY29uc3QgcmVzdWx0ID0gdGhpcy5ieXRlcy5zdWJhcnJheSh0aGlzLm9mZnNldCwgdGhpcy5vZmZzZXQgKyBjb3VudClcbiAgICB0aGlzLm9mZnNldCArPSBjb3VudFxuICAgIHJldHVybiByZXN1bHRcbiAgfVxuXG4gIHJlYWRCeXRlKCk6IG51bWJlciB7XG4gICAgcmV0dXJuIHRoaXMuYnl0ZXNbdGhpcy5vZmZzZXQrK10hXG4gIH1cblxuICByZWFkVTMyKCk6IG51bWJlciB7XG4gICAgY29uc3QgcmVzdWx0ID0gdGhpcy52aWV3LmdldFVpbnQzMih0aGlzLm9mZnNldCwgdHJ1ZSlcbiAgICB0aGlzLm9mZnNldCArPSA0XG4gICAgcmV0dXJuIHJlc3VsdFxuICB9XG5cbiAgLyoqXG4gICAqIFJlYWQgdW5zaWduZWQgTEVCMTI4IGVuY29kZWQgaW50ZWdlclxuICAgKi9cbiAgcmVhZExlYjEyOFUzMigpOiBudW1iZXIge1xuICAgIGxldCByZXN1bHQgPSAwXG4gICAgbGV0IHNoaWZ0ID0gMFxuICAgIGxldCBieXRlOiBudW1iZXJcblxuICAgIGRvIHtcbiAgICAgIGJ5dGUgPSB0aGlzLmJ5dGVzW3RoaXMub2Zmc2V0KytdIVxuICAgICAgcmVzdWx0IHw9IChieXRlICYgMHg3ZikgPDwgc2hpZnRcbiAgICAgIHNoaWZ0ICs9IDdcbiAgICB9IHdoaWxlIChieXRlICYgMHg4MClcblxuICAgIHJldHVybiByZXN1bHQgPj4+IDBcbiAgfVxuXG4gIC8qKlxuICAgKiBSZWFkIGEgVVRGLTggc3RyaW5nIHdpdGggTEVCMTI4IGxlbmd0aCBwcmVmaXhcbiAgICovXG4gIHJlYWRTdHJpbmcoKTogc3RyaW5nIHtcbiAgICBjb25zdCBsZW5ndGggPSB0aGlzLnJlYWRMZWIxMjhVMzIoKVxuICAgIGNvbnN0IGJ5dGVzID0gdGhpcy5yZWFkQnl0ZXMobGVuZ3RoKVxuICAgIHJldHVybiBuZXcgVGV4dERlY29kZXIoKS5kZWNvZGUoYnl0ZXMpXG4gIH1cblxuICAvKipcbiAgICogU2tpcCBieXRlc1xuICAgKi9cbiAgc2tpcChjb3VudDogbnVtYmVyKTogdm9pZCB7XG4gICAgdGhpcy5vZmZzZXQgKz0gY291bnRcbiAgfVxuXG4gIC8qKlxuICAgKiBDaGVjayBpZiB3ZSd2ZSByZWFjaGVkIHRoZSBlbmRcbiAgICovXG4gIGlzRW9mKCk6IGJvb2xlYW4ge1xuICAgIHJldHVybiB0aGlzLm9mZnNldCA+PSB0aGlzLmJ5dGVzLmxlbmd0aFxuICB9XG59XG5cbi8qKlxuICogUGFyc2UgYSBXZWJBc3NlbWJseSBjb21wb25lbnQgYmluYXJ5IHRvIGV4dHJhY3QgaW1wb3J0IGluZm9ybWF0aW9uXG4gKlxuICogVGhpcyBpcyBhIGxpZ2h0d2VpZ2h0IHBhcnNlciB0aGF0IG9ubHkgZXh0cmFjdHMgd2hhdCdzIG5lZWRlZCBmb3JcbiAqIGluc3RhbnRpYXRpb24gd2l0aG91dCBmdWxsIGNvbXBvbmVudCBtb2RlbCBwYXJzaW5nLlxuICpcbiAqIEBwYXJhbSBieXRlcyAtIFRoZSBjb21wb25lbnQgYmluYXJ5XG4gKiBAcmV0dXJucyBQYXJzZWQgY29tcG9uZW50IGluZm9ybWF0aW9uXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBwYXJzZUNvbXBvbmVudEltcG9ydHMoXG4gIGJ5dGVzOiBBcnJheUJ1ZmZlciB8IFVpbnQ4QXJyYXlcbik6IFBhcnNlZENvbXBvbmVudEluZm8ge1xuICBjb25zdCBkYXRhID0gYnl0ZXMgaW5zdGFuY2VvZiBVaW50OEFycmF5ID8gYnl0ZXMgOiBuZXcgVWludDhBcnJheShieXRlcylcbiAgY29uc3QgcmVhZGVyID0gbmV3IEJpbmFyeVJlYWRlcihkYXRhKVxuXG4gIC8vIENoZWNrIG1hZ2ljIG51bWJlclxuICBjb25zdCBtYWdpYyA9IHJlYWRlci5yZWFkQnl0ZXMoNClcbiAgaWYgKCFhcnJheXNFcXVhbChtYWdpYywgQ09NUE9ORU5UX01BR0lDKSkge1xuICAgIHJldHVybiB7XG4gICAgICBpbXBvcnRzOiBbXSxcbiAgICAgIHdhc2lJbXBvcnRzOiBbXSxcbiAgICAgIHJlcXVpcmVkSW50ZXJmYWNlczogW10sXG4gICAgICBpc0NvbXBvbmVudDogZmFsc2UsXG4gICAgfVxuICB9XG5cbiAgLy8gQ2hlY2sgdmVyc2lvbiAtIHNob3VsZCBiZSBjb21wb25lbnQgdmVyc2lvblxuICBjb25zdCB2ZXJzaW9uID0gcmVhZGVyLnJlYWRCeXRlcyg0KVxuICBjb25zdCBpc0NvbXBvbmVudCA9IGFycmF5c0VxdWFsKHZlcnNpb24sIENPTVBPTkVOVF9WRVJTSU9OKVxuXG4gIGlmICghaXNDb21wb25lbnQpIHtcbiAgICAvLyBUaGlzIG1pZ2h0IGJlIGEgY29yZSBtb2R1bGUsIG5vdCBhIGNvbXBvbmVudFxuICAgIHJldHVybiB7XG4gICAgICBpbXBvcnRzOiBbXSxcbiAgICAgIHdhc2lJbXBvcnRzOiBbXSxcbiAgICAgIHJlcXVpcmVkSW50ZXJmYWNlczogW10sXG4gICAgICBpc0NvbXBvbmVudDogZmFsc2UsXG4gICAgfVxuICB9XG5cbiAgY29uc3QgaW1wb3J0czogUGFyc2VkSW1wb3J0W10gPSBbXVxuXG4gIC8vIFBhcnNlIHNlY3Rpb25zIGxvb2tpbmcgZm9yIGltcG9ydHNcbiAgd2hpbGUgKCFyZWFkZXIuaXNFb2YoKSAmJiByZWFkZXIucmVtYWluaW5nID4gMCkge1xuICAgIGNvbnN0IHNlY3Rpb25JZCA9IHJlYWRlci5yZWFkQnl0ZSgpXG4gICAgY29uc3Qgc2VjdGlvblNpemUgPSByZWFkZXIucmVhZExlYjEyOFUzMigpXG4gICAgY29uc3Qgc2VjdGlvbkVuZCA9IHJlYWRlci5wb3NpdGlvbiArIHNlY3Rpb25TaXplXG5cbiAgICBpZiAoc2VjdGlvbklkID09PSBTRUNUSU9OX0lNUE9SVCkge1xuICAgICAgLy8gUGFyc2UgaW1wb3J0IHNlY3Rpb25cbiAgICAgIGNvbnN0IGltcG9ydENvdW50ID0gcmVhZGVyLnJlYWRMZWIxMjhVMzIoKVxuXG4gICAgICBmb3IgKGxldCBpID0gMDsgaSA8IGltcG9ydENvdW50OyBpKyspIHtcbiAgICAgICAgLy8gaW1wb3J0LW5hbWUgPSBkaXNjcmltaW5hdG9yIGJ5dGUgKDB4MDAgPSBwbGFpbiwgMHgwMSA9IGludGVyZmFjZSlcbiAgICAgICAgLy8gZm9sbG93ZWQgYnkgYSBsZW5ndGgtcHJlZml4ZWQgVVRGLTggc3RyaW5nLiBCb3RoIGZvcm1zIHNoYXJlIHRoZVxuICAgICAgICAvLyBzYW1lIG9uLXdpcmUgcGF5bG9hZDsgdGhlIGJ5dGUgaXMgdGhlIHNlbWFudGljIHRhZyBvbmx5LlxuICAgICAgICByZWFkZXIucmVhZEJ5dGUoKSAvLyBkaXNjcmltaW5hdG9yXG4gICAgICAgIGNvbnN0IGltcG9ydE5hbWUgPSByZWFkZXIucmVhZFN0cmluZygpXG5cbiAgICAgICAgY29uc3QgZXh0ZXJuS2luZCA9IHJlYWRlci5yZWFkQnl0ZSgpXG4gICAgICAgIHNraXBDb21wb25lbnRFeHRlcm5EZXNjKHJlYWRlciwgZXh0ZXJuS2luZClcblxuICAgICAgICBjb25zdCBraW5kID0gY29tcG9uZW50RXh0ZXJuS2luZEZyb21CeXRlKGV4dGVybktpbmQpXG4gICAgICAgIGNvbnN0IHdhc2lJbnRlcmZhY2UgPSB0cnlQYXJzZVdhc2lJbnRlcmZhY2UoaW1wb3J0TmFtZSlcblxuICAgICAgICBpbXBvcnRzLnB1c2goe1xuICAgICAgICAgIG5hbWU6IGltcG9ydE5hbWUsXG4gICAgICAgICAgd2FzaUludGVyZmFjZSxcbiAgICAgICAgICBraW5kLFxuICAgICAgICB9KVxuICAgICAgfVxuICAgIH0gZWxzZSB7XG4gICAgICAvLyBTa2lwIHRoaXMgc2VjdGlvblxuICAgICAgcmVhZGVyLnBvc2l0aW9uID0gc2VjdGlvbkVuZFxuICAgIH1cblxuICAgIC8vIFNhZmV0eTogZW5zdXJlIHdlIGRvbid0IHJlYWQgcGFzdCBzZWN0aW9uIGJvdW5kYXJpZXNcbiAgICBpZiAocmVhZGVyLnBvc2l0aW9uID4gc2VjdGlvbkVuZCkge1xuICAgICAgYnJlYWtcbiAgICB9XG4gIH1cblxuICAvLyBFeHRyYWN0IFdBU0kgaW1wb3J0c1xuICBjb25zdCB3YXNpSW1wb3J0cyA9IGltcG9ydHMuZmlsdGVyKChpKSA9PiBpLndhc2lJbnRlcmZhY2UgIT09IG51bGwpXG4gIGNvbnN0IHJlcXVpcmVkSW50ZXJmYWNlcyA9IHdhc2lJbXBvcnRzXG4gICAgLm1hcCgoaSkgPT4gaS53YXNpSW50ZXJmYWNlISlcbiAgICAuZmlsdGVyKChpZmFjZSwgaW5kZXgsIGFycikgPT4ge1xuICAgICAgLy8gRGVkdXBsaWNhdGVcbiAgICAgIHJldHVybiAoXG4gICAgICAgIGFyci5maW5kSW5kZXgoXG4gICAgICAgICAgKG90aGVyKSA9PlxuICAgICAgICAgICAgb3RoZXIucGFja2FnZSA9PT0gaWZhY2UucGFja2FnZSAmJlxuICAgICAgICAgICAgb3RoZXIubmFtZSA9PT0gaWZhY2UubmFtZSAmJlxuICAgICAgICAgICAgb3RoZXIudmVyc2lvbiA9PT0gaWZhY2UudmVyc2lvblxuICAgICAgICApID09PSBpbmRleFxuICAgICAgKVxuICAgIH0pXG5cbiAgcmV0dXJuIHtcbiAgICBpbXBvcnRzLFxuICAgIHdhc2lJbXBvcnRzLFxuICAgIHJlcXVpcmVkSW50ZXJmYWNlcyxcbiAgICBpc0NvbXBvbmVudDogdHJ1ZSxcbiAgfVxufVxuXG4vKipcbiAqIFRyeSB0byBwYXJzZSBhbiBpbXBvcnQgbmFtZSBhcyBhIFdBU0kgaW50ZXJmYWNlXG4gKi9cbmZ1bmN0aW9uIHRyeVBhcnNlV2FzaUludGVyZmFjZShuYW1lOiBzdHJpbmcpOiBXYXNpSW50ZXJmYWNlIHwgbnVsbCB7XG4gIGlmICghbmFtZS5zdGFydHNXaXRoKCd3YXNpOicpKSB7XG4gICAgcmV0dXJuIG51bGxcbiAgfVxuXG4gIHRyeSB7XG4gICAgcmV0dXJuIHBhcnNlSW50ZXJmYWNlU3RyaW5nKG5hbWUpXG4gIH0gY2F0Y2gge1xuICAgIC8vIE5vdCBhIHZhbGlkIFdBU0kgaW50ZXJmYWNlIHN0cmluZ1xuICAgIHJldHVybiBudWxsXG4gIH1cbn1cblxuLyoqXG4gKiBDb252ZXJ0IGNvbXBvbmVudCBleHRlcm4tZGVzYyBraW5kIGJ5dGUgdG8gZW51bS5cbiAqL1xuZnVuY3Rpb24gY29tcG9uZW50RXh0ZXJuS2luZEZyb21CeXRlKGJ5dGU6IG51bWJlcik6IEltcG9ydEtpbmQge1xuICBzd2l0Y2ggKGJ5dGUpIHtcbiAgICBjYXNlIEVYVEVSTl9LSU5EX0NPUkVfTU9EVUxFOlxuICAgICAgcmV0dXJuICdtb2R1bGUnXG4gICAgY2FzZSBFWFRFUk5fS0lORF9GVU5DOlxuICAgICAgcmV0dXJuICdmdW5jJ1xuICAgIGNhc2UgRVhURVJOX0tJTkRfVkFMVUU6XG4gICAgICByZXR1cm4gJ3ZhbHVlJ1xuICAgIGNhc2UgRVhURVJOX0tJTkRfVFlQRTpcbiAgICAgIHJldHVybiAndHlwZSdcbiAgICBjYXNlIEVYVEVSTl9LSU5EX0NPTVBPTkVOVDpcbiAgICAgIHJldHVybiAnY29tcG9uZW50J1xuICAgIGNhc2UgRVhURVJOX0tJTkRfSU5TVEFOQ0U6XG4gICAgICByZXR1cm4gJ2luc3RhbmNlJ1xuICAgIGRlZmF1bHQ6XG4gICAgICByZXR1cm4gJ2luc3RhbmNlJ1xuICB9XG59XG5cbi8qKlxuICogU2tpcCBhIGNvbXBvbmVudCBpbXBvcnQncyBleHRlcm4tZGVzYyBib2R5LiBQZXIgdGhlIENvbXBvbmVudCBNb2RlbFxuICogYmluYXJ5IHNwZWMsIGFuIGltcG9ydCdzIGV4dGVybi1kZXNjIGlzOlxuICogICAweDAwIDB4MTEgdHlwZWlkeCAgICAgICAgY29yZS1tb2R1bGVcbiAqICAgMHgwMSB0eXBlaWR4ICAgICAgICAgICAgIGZ1bmNcbiAqICAgMHgwMiB2YWx1ZWJvdW5kICAgICAgICAgIHZhbHVlXG4gKiAgIDB4MDMgdHlwZWJvdW5kICAgICAgICAgICB0eXBlXG4gKiAgIDB4MDQgdHlwZWlkeCAgICAgICAgICAgICBjb21wb25lbnRcbiAqICAgMHgwNSB0eXBlaWR4ICAgICAgICAgICAgIGluc3RhbmNlXG4gKiBGb3IgV0FTSSBpbXBvcnRzIHdlIG9ubHkgbmVlZCB0byBhZHZhbmNlIHBhc3QgdGhlIGJvZHkgdG8gcmVhY2ggdGhlXG4gKiBuZXh0IGltcG9ydDsgd2UgZG9uJ3QgZGVjb2RlIHRoZSB0eXBlIGl0c2VsZi5cbiAqL1xuZnVuY3Rpb24gc2tpcENvbXBvbmVudEV4dGVybkRlc2MocmVhZGVyOiBCaW5hcnlSZWFkZXIsIGtpbmQ6IG51bWJlcik6IHZvaWQge1xuICBzd2l0Y2ggKGtpbmQpIHtcbiAgICBjYXNlIEVYVEVSTl9LSU5EX0NPUkVfTU9EVUxFOlxuICAgICAgLy8gMHgwMCAweDExIHR5cGVpZHgg4oCUIHRoZSBraW5kIGJ5dGUgKDB4MDApIGlzIGFscmVhZHkgY29uc3VtZWQ7XG4gICAgICAvLyBza2lwIHRoZSAweDExIHN1Yi10YWcsIHRoZW4gdGhlIHR5cGVpZHguXG4gICAgICByZWFkZXIucmVhZEJ5dGUoKVxuICAgICAgcmVhZGVyLnJlYWRMZWIxMjhVMzIoKVxuICAgICAgYnJlYWtcbiAgICBjYXNlIEVYVEVSTl9LSU5EX0ZVTkM6XG4gICAgY2FzZSBFWFRFUk5fS0lORF9DT01QT05FTlQ6XG4gICAgY2FzZSBFWFRFUk5fS0lORF9JTlNUQU5DRTpcbiAgICAgIHJlYWRlci5yZWFkTGViMTI4VTMyKClcbiAgICAgIGJyZWFrXG4gICAgY2FzZSBFWFRFUk5fS0lORF9WQUxVRTpcbiAgICAgIHNraXBWYWx1ZVR5cGUocmVhZGVyKVxuICAgICAgYnJlYWtcbiAgICBjYXNlIEVYVEVSTl9LSU5EX1RZUEU6XG4gICAgICBza2lwVHlwZUJvdW5kcyhyZWFkZXIpXG4gICAgICBicmVha1xuICAgIGRlZmF1bHQ6XG4gICAgICAvLyBVbmtub3duIGZ1dHVyZSBraW5kOiB0cnkgdG8gYWR2YW5jZSBieSBvbmUgTEVCMTI4IHRvIHJlY292ZXIuXG4gICAgICByZWFkZXIucmVhZExlYjEyOFUzMigpXG4gIH1cbn1cblxuLyoqXG4gKiBTa2lwIGluc3RhbmNlIHR5cGUgKHNpbXBsaWZpZWQpXG4gKi9cbmZ1bmN0aW9uIHNraXBJbnN0YW5jZVR5cGUocmVhZGVyOiBCaW5hcnlSZWFkZXIpOiB2b2lkIHtcbiAgY29uc3Qga2luZCA9IHJlYWRlci5yZWFkQnl0ZSgpXG4gIGlmIChraW5kID09PSAweDAwKSB7XG4gICAgLy8gSW5saW5lIGV4cG9ydHNcbiAgICBjb25zdCBjb3VudCA9IHJlYWRlci5yZWFkTGViMTI4VTMyKClcbiAgICBmb3IgKGxldCBpID0gMDsgaSA8IGNvdW50OyBpKyspIHtcbiAgICAgIHJlYWRlci5yZWFkU3RyaW5nKCkgLy8gZXhwb3J0IG5hbWVcbiAgICAgIHNraXBFeHRlcm5UeXBlKHJlYWRlcilcbiAgICB9XG4gIH0gZWxzZSB7XG4gICAgLy8gVHlwZSBpbmRleCByZWZlcmVuY2VcbiAgICByZWFkZXIucmVhZExlYjEyOFUzMigpXG4gIH1cbn1cblxuLyoqXG4gKiBTa2lwIGV4dGVybiB0eXBlXG4gKi9cbmZ1bmN0aW9uIHNraXBFeHRlcm5UeXBlKHJlYWRlcjogQmluYXJ5UmVhZGVyKTogdm9pZCB7XG4gIGNvbnN0IGtpbmQgPSByZWFkZXIucmVhZEJ5dGUoKVxuICBzd2l0Y2ggKGtpbmQpIHtcbiAgICBjYXNlIDB4MDA6IC8vIGNvcmUgbW9kdWxlXG4gICAgY2FzZSAweDAxOiAvLyBmdW5jXG4gICAgY2FzZSAweDA0OiAvLyBjb21wb25lbnRcbiAgICAgIHJlYWRlci5yZWFkTGViMTI4VTMyKClcbiAgICAgIGJyZWFrXG4gICAgY2FzZSAweDAyOiAvLyB2YWx1ZVxuICAgICAgc2tpcFZhbHVlVHlwZShyZWFkZXIpXG4gICAgICBicmVha1xuICAgIGNhc2UgMHgwMzogLy8gdHlwZVxuICAgICAgc2tpcFR5cGVCb3VuZHMocmVhZGVyKVxuICAgICAgYnJlYWtcbiAgICBjYXNlIDB4MDU6IC8vIGluc3RhbmNlXG4gICAgICBza2lwSW5zdGFuY2VUeXBlKHJlYWRlcilcbiAgICAgIGJyZWFrXG4gIH1cbn1cblxuLyoqXG4gKiBTa2lwIHZhbHVlIHR5cGUgKHNpbXBsaWZpZWQpXG4gKi9cbmZ1bmN0aW9uIHNraXBWYWx1ZVR5cGUocmVhZGVyOiBCaW5hcnlSZWFkZXIpOiB2b2lkIHtcbiAgY29uc3QgYnl0ZSA9IHJlYWRlci5yZWFkQnl0ZSgpXG4gIC8vIE1vc3QgdmFsdWUgdHlwZXMgYXJlIHNpbmdsZS1ieXRlIHByaW1pdGl2ZSB0eXBlc1xuICAvLyBDb21wbGV4IHR5cGVzIHdvdWxkIG5lZWQgbW9yZSBwYXJzaW5nLCBidXQgZm9yIGltcG9ydCBleHRyYWN0aW9uXG4gIC8vIHdlIGp1c3QgbmVlZCB0byBza2lwIHRoZW1cbiAgaWYgKGJ5dGUgPj0gMHg0MCkge1xuICAgIC8vIFNpbmdsZSBieXRlIHR5cGVcbiAgICByZXR1cm5cbiAgfVxuICAvLyBUeXBlIGluZGV4XG4gIHJlYWRlci5yZWFkTGViMTI4VTMyKClcbn1cblxuLyoqXG4gKiBTa2lwIHR5cGUgYm91bmRzXG4gKi9cbmZ1bmN0aW9uIHNraXBUeXBlQm91bmRzKHJlYWRlcjogQmluYXJ5UmVhZGVyKTogdm9pZCB7XG4gIGNvbnN0IGJvdW5kID0gcmVhZGVyLnJlYWRCeXRlKClcbiAgaWYgKGJvdW5kID09PSAweDAwIHx8IGJvdW5kID09PSAweDAxKSB7XG4gICAgcmVhZGVyLnJlYWRMZWIxMjhVMzIoKVxuICB9XG59XG5cbi8qKlxuICogQ2hlY2sgaWYgdHdvIGJ5dGUgYXJyYXlzIGFyZSBlcXVhbFxuICovXG5mdW5jdGlvbiBhcnJheXNFcXVhbChhOiBVaW50OEFycmF5LCBiOiBVaW50OEFycmF5KTogYm9vbGVhbiB7XG4gIGlmIChhLmxlbmd0aCAhPT0gYi5sZW5ndGgpIHJldHVybiBmYWxzZVxuICBmb3IgKGxldCBpID0gMDsgaSA8IGEubGVuZ3RoOyBpKyspIHtcbiAgICBpZiAoYVtpXSAhPT0gYltpXSkgcmV0dXJuIGZhbHNlXG4gIH1cbiAgcmV0dXJuIHRydWVcbn1cblxuLyoqXG4gKiBRdWljayBjaGVjayBpZiBieXRlcyBhcHBlYXIgdG8gYmUgYSBjb21wb25lbnRcbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIGlzQ29tcG9uZW50KGJ5dGVzOiBBcnJheUJ1ZmZlciB8IFVpbnQ4QXJyYXkpOiBib29sZWFuIHtcbiAgY29uc3QgZGF0YSA9IGJ5dGVzIGluc3RhbmNlb2YgVWludDhBcnJheSA/IGJ5dGVzIDogbmV3IFVpbnQ4QXJyYXkoYnl0ZXMpXG4gIGlmIChkYXRhLmxlbmd0aCA8IDgpIHJldHVybiBmYWxzZVxuXG4gIHJldHVybiAoXG4gICAgYXJyYXlzRXF1YWwoZGF0YS5zdWJhcnJheSgwLCA0KSwgQ09NUE9ORU5UX01BR0lDKSAmJlxuICAgIGFycmF5c0VxdWFsKGRhdGEuc3ViYXJyYXkoNCwgOCksIENPTVBPTkVOVF9WRVJTSU9OKVxuICApXG59XG4iLCAiLyoqXG4gKiBDb21wb25lbnQgbG9hZGVyIGZvciBydW50aW1lIGluc3RhbnRpYXRpb25cbiAqXG4gKiBMb2FkcyBhbmQgaW5zdGFudGlhdGVzIFdlYkFzc2VtYmx5IGNvbXBvbmVudHMgd2l0aCBhdXRvbWF0aWNcbiAqIFdBU0kgaW1wb3J0IHJlc29sdXRpb24gdXNpbmcgdGhlIHBvbHlmaWxsLlxuICovXG5cbmltcG9ydCB0eXBlIHsgV2FzaUludGVyZmFjZSwgUG9seWZpbGxDb25maWcgfSBmcm9tICcuLi9jb3JlL3R5cGVzLmpzJ1xuaW1wb3J0IHsgUG9seWZpbGwsIGNyZWF0ZURldlBvbHlmaWxsIH0gZnJvbSAnLi4vY29yZS9wb2x5ZmlsbC5qcydcbmltcG9ydCB7IHBhcnNlQ29tcG9uZW50SW1wb3J0cywgaXNDb21wb25lbnQgfSBmcm9tICcuL3BhcnNlci5qcydcbmltcG9ydCB0eXBlIHsgUGFyc2VkQ29tcG9uZW50SW5mbyB9IGZyb20gJy4vcGFyc2VyLmpzJ1xuXG4vKipcbiAqIE9wdGlvbnMgZm9yIGNyZWF0aW5nIGEgY29tcG9uZW50IGxvYWRlclxuICovXG5leHBvcnQgaW50ZXJmYWNlIENvbXBvbmVudExvYWRlck9wdGlvbnMge1xuICAvKipcbiAgICogUG9seWZpbGwgaW5zdGFuY2UgdG8gdXNlLiBJZiBub3QgcHJvdmlkZWQsIGNyZWF0ZXMgYSBuZXcgb25lLlxuICAgKi9cbiAgcG9seWZpbGw/OiBQb2x5ZmlsbFxuXG4gIC8qKlxuICAgKiBQb2x5ZmlsbCBjb25maWd1cmF0aW9uICh1c2VkIGlmIHBvbHlmaWxsIG5vdCBwcm92aWRlZClcbiAgICovXG4gIHBvbHlmaWxsQ29uZmlnPzogUG9seWZpbGxDb25maWdcblxuICAvKipcbiAgICogVXNlIGRldmVsb3BtZW50IG1vZGUgKGFsbG93IGFsbCBpbnRlcmZhY2VzKVxuICAgKiBAZGVmYXVsdCBmYWxzZVxuICAgKi9cbiAgZGV2TW9kZT86IGJvb2xlYW5cblxuICAvKipcbiAgICogQWRkaXRpb25hbCBpbXBvcnRzIHRvIHByb3ZpZGUgYmV5b25kIFdBU0lcbiAgICovXG4gIGFkZGl0aW9uYWxJbXBvcnRzPzogUmVjb3JkPHN0cmluZywgUmVjb3JkPHN0cmluZywgdW5rbm93bj4+XG5cbiAgLyoqXG4gICAqIENhbGxiYWNrIHdoZW4gaW1wb3J0cyBhcmUgYmVpbmcgcmVzb2x2ZWRcbiAgICovXG4gIG9uUmVzb2x2ZUltcG9ydHM/OiAoaW50ZXJmYWNlczogV2FzaUludGVyZmFjZVtdKSA9PiB2b2lkXG5cbiAgLyoqXG4gICAqIFdoZXRoZXIgdG8gdXNlIGpjbyBmb3IgZnVsbCBpbnRyb3NwZWN0aW9uIHdoZW4gYXZhaWxhYmxlXG4gICAqIEBkZWZhdWx0IGZhbHNlICh1c2UgbGlnaHR3ZWlnaHQgcGFyc2VyKVxuICAgKi9cbiAgdXNlSmNvPzogYm9vbGVhblxufVxuXG4vKipcbiAqIEV4cG9ydHMgZnJvbSBhIGxvYWRlZCBjb21wb25lbnRcbiAqL1xuZXhwb3J0IHR5cGUgQ29tcG9uZW50RXhwb3J0cyA9IFJlY29yZDxzdHJpbmcsIHVua25vd24+XG5cbi8qKlxuICogUmVzdWx0IG9mIGxvYWRpbmcgYSBjb21wb25lbnRcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBMb2FkZWRDb21wb25lbnQ8VCBleHRlbmRzIENvbXBvbmVudEV4cG9ydHMgPSBDb21wb25lbnRFeHBvcnRzPiB7XG4gIC8qKlxuICAgKiBUaGUgY29tcG9uZW50IGV4cG9ydHNcbiAgICovXG4gIGV4cG9ydHM6IFRcblxuICAvKipcbiAgICogVGhlIHBhcnNlZCBjb21wb25lbnQgaW5mb1xuICAgKi9cbiAgY29tcG9uZW50SW5mbzogUGFyc2VkQ29tcG9uZW50SW5mb1xuXG4gIC8qKlxuICAgKiBJbnRlcmZhY2VzIHRoYXQgd2VyZSBsb2FkZWRcbiAgICovXG4gIGxvYWRlZEludGVyZmFjZXM6IFdhc2lJbnRlcmZhY2VbXVxuXG4gIC8qKlxuICAgKiBUaGUgcG9seWZpbGwgaW5zdGFuY2UgdXNlZFxuICAgKi9cbiAgcG9seWZpbGw6IFBvbHlmaWxsXG5cbiAgLyoqXG4gICAqIENsZWFuIHVwIHJlc291cmNlc1xuICAgKi9cbiAgZGVzdHJveSgpOiB2b2lkXG59XG5cbi8qKlxuICogQ29tcG9uZW50IGxvYWRlciBmb3IgZHluYW1pYyBpbnN0YW50aWF0aW9uXG4gKlxuICogQGV4YW1wbGVcbiAqIGBgYHR5cGVzY3JpcHRcbiAqIGNvbnN0IGxvYWRlciA9IGNyZWF0ZUNvbXBvbmVudExvYWRlcih7IGRldk1vZGU6IHRydWUgfSlcbiAqXG4gKiAvLyBMb2FkIGEgY29tcG9uZW50IGZyb20gYnl0ZXNcbiAqIGNvbnN0IGNvbXBvbmVudCA9IGF3YWl0IGxvYWRlci5sb2FkKHdhc21CeXRlcylcbiAqXG4gKiAvLyBDYWxsIGV4cG9ydGVkIGZ1bmN0aW9uc1xuICogY29tcG9uZW50LmV4cG9ydHNbJ215LWZ1bmN0aW9uJ10oKVxuICpcbiAqIC8vIENsZWFuIHVwXG4gKiBjb21wb25lbnQuZGVzdHJveSgpXG4gKiBgYGBcbiAqL1xuZXhwb3J0IGNsYXNzIENvbXBvbmVudExvYWRlciB7XG4gIHByaXZhdGUgcG9seWZpbGw6IFBvbHlmaWxsXG4gIHByaXZhdGUgb3duc1BvbHlmaWxsOiBib29sZWFuXG4gIHByaXZhdGUgb3B0aW9uczogQ29tcG9uZW50TG9hZGVyT3B0aW9uc1xuXG4gIGNvbnN0cnVjdG9yKG9wdGlvbnM6IENvbXBvbmVudExvYWRlck9wdGlvbnMgPSB7fSkge1xuICAgIHRoaXMub3B0aW9ucyA9IG9wdGlvbnNcblxuICAgIGlmIChvcHRpb25zLnBvbHlmaWxsKSB7XG4gICAgICB0aGlzLnBvbHlmaWxsID0gb3B0aW9ucy5wb2x5ZmlsbFxuICAgICAgdGhpcy5vd25zUG9seWZpbGwgPSBmYWxzZVxuICAgIH0gZWxzZSBpZiAob3B0aW9ucy5kZXZNb2RlKSB7XG4gICAgICB0aGlzLnBvbHlmaWxsID0gY3JlYXRlRGV2UG9seWZpbGwoKVxuICAgICAgdGhpcy5vd25zUG9seWZpbGwgPSB0cnVlXG4gICAgfSBlbHNlIHtcbiAgICAgIHRoaXMucG9seWZpbGwgPSBuZXcgUG9seWZpbGwob3B0aW9ucy5wb2x5ZmlsbENvbmZpZylcbiAgICAgIHRoaXMub3duc1BvbHlmaWxsID0gdHJ1ZVxuICAgIH1cbiAgfVxuXG4gIC8qKlxuICAgKiBMb2FkIGEgY29tcG9uZW50IGZyb20gYnl0ZXNcbiAgICovXG4gIGFzeW5jIGxvYWQ8VCBleHRlbmRzIENvbXBvbmVudEV4cG9ydHMgPSBDb21wb25lbnRFeHBvcnRzPihcbiAgICBieXRlczogQXJyYXlCdWZmZXIgfCBVaW50OEFycmF5XG4gICk6IFByb21pc2U8TG9hZGVkQ29tcG9uZW50PFQ+PiB7XG4gICAgLy8gUGFyc2UgY29tcG9uZW50IHRvIGZpbmQgaW1wb3J0c1xuICAgIGNvbnN0IGNvbXBvbmVudEluZm8gPSBhd2FpdCB0aGlzLnBhcnNlQ29tcG9uZW50KGJ5dGVzKVxuXG4gICAgaWYgKCFjb21wb25lbnRJbmZvLmlzQ29tcG9uZW50KSB7XG4gICAgICB0aHJvdyBuZXcgRXJyb3IoXG4gICAgICAgICdOb3QgYSB2YWxpZCBXZWJBc3NlbWJseSBjb21wb25lbnQuIEV4cGVjdGVkIGNvbXBvbmVudCBiaW5hcnkgZm9ybWF0LidcbiAgICAgIClcbiAgICB9XG5cbiAgICAvLyBSZXNvbHZlIFdBU0kgaW1wb3J0c1xuICAgIGNvbnN0IHsgaW1wb3J0cywgbG9hZGVkIH0gPSBhd2FpdCB0aGlzLnJlc29sdmVJbXBvcnRzKFxuICAgICAgY29tcG9uZW50SW5mby5yZXF1aXJlZEludGVyZmFjZXNcbiAgICApXG5cbiAgICAvLyBNZXJnZSB3aXRoIGFkZGl0aW9uYWwgaW1wb3J0c1xuICAgIGNvbnN0IGFsbEltcG9ydHMgPSB7XG4gICAgICAuLi5pbXBvcnRzLFxuICAgICAgLi4udGhpcy5vcHRpb25zLmFkZGl0aW9uYWxJbXBvcnRzLFxuICAgIH1cblxuICAgIC8vIEluc3RhbnRpYXRlIHRoZSBjb21wb25lbnRcbiAgICAvLyBOb3RlOiBOYXRpdmUgY29tcG9uZW50IGluc3RhbnRpYXRpb24gcmVxdWlyZXMgc3BlY2lmaWMgYnJvd3Nlci9ydW50aW1lIHN1cHBvcnRcbiAgICAvLyBUaGlzIGltcGxlbWVudGF0aW9uIHVzZXMgdGhlIHN0YW5kYXJkIFdlYkFzc2VtYmx5IEFQSSB3aGljaCB3b3JrcyB3aXRoXG4gICAgLy8gY29tcG9uZW50cyB0aGF0IGhhdmUgYmVlbiBsb3dlcmVkIHRvIGNvcmUgbW9kdWxlc1xuICAgIGNvbnN0IGluc3RhbmNlID0gYXdhaXQgdGhpcy5pbnN0YW50aWF0ZShieXRlcywgYWxsSW1wb3J0cylcblxuICAgIHJldHVybiB7XG4gICAgICBleHBvcnRzOiBpbnN0YW5jZS5leHBvcnRzIGFzIFQsXG4gICAgICBjb21wb25lbnRJbmZvLFxuICAgICAgbG9hZGVkSW50ZXJmYWNlczogbG9hZGVkLFxuICAgICAgcG9seWZpbGw6IHRoaXMucG9seWZpbGwsXG4gICAgICBkZXN0cm95OiAoKSA9PiB7XG4gICAgICAgIC8vIE9ubHkgZGVzdHJveSBwb2x5ZmlsbCBpZiB3ZSBvd24gaXRcbiAgICAgICAgaWYgKHRoaXMub3duc1BvbHlmaWxsKSB7XG4gICAgICAgICAgdGhpcy5wb2x5ZmlsbC5kZXN0cm95KClcbiAgICAgICAgfVxuICAgICAgfSxcbiAgICB9XG4gIH1cblxuICAvKipcbiAgICogTG9hZCBhIGNvbXBvbmVudCBmcm9tIGEgVVJMXG4gICAqL1xuICBhc3luYyBsb2FkRnJvbVVybDxUIGV4dGVuZHMgQ29tcG9uZW50RXhwb3J0cyA9IENvbXBvbmVudEV4cG9ydHM+KFxuICAgIHVybDogc3RyaW5nXG4gICk6IFByb21pc2U8TG9hZGVkQ29tcG9uZW50PFQ+PiB7XG4gICAgY29uc3QgcmVzcG9uc2UgPSBhd2FpdCBmZXRjaCh1cmwpXG4gICAgaWYgKCFyZXNwb25zZS5vaykge1xuICAgICAgdGhyb3cgbmV3IEVycm9yKGBGYWlsZWQgdG8gZmV0Y2ggY29tcG9uZW50OiAke3Jlc3BvbnNlLnN0YXR1c1RleHR9YClcbiAgICB9XG4gICAgY29uc3QgYnl0ZXMgPSBhd2FpdCByZXNwb25zZS5hcnJheUJ1ZmZlcigpXG4gICAgcmV0dXJuIHRoaXMubG9hZDxUPihieXRlcylcbiAgfVxuXG4gIC8qKlxuICAgKiBMb2FkIGEgY29tcG9uZW50IHdpdGggc3RyZWFtaW5nIGNvbXBpbGF0aW9uXG4gICAqL1xuICBhc3luYyBsb2FkU3RyZWFtaW5nPFQgZXh0ZW5kcyBDb21wb25lbnRFeHBvcnRzID0gQ29tcG9uZW50RXhwb3J0cz4oXG4gICAgc291cmNlOiBSZXNwb25zZSB8IFByb21pc2U8UmVzcG9uc2U+XG4gICk6IFByb21pc2U8TG9hZGVkQ29tcG9uZW50PFQ+PiB7XG4gICAgY29uc3QgcmVzcG9uc2UgPSBhd2FpdCBzb3VyY2VcbiAgICBjb25zdCBieXRlcyA9IGF3YWl0IHJlc3BvbnNlLmFycmF5QnVmZmVyKClcbiAgICByZXR1cm4gdGhpcy5sb2FkPFQ+KGJ5dGVzKVxuICB9XG5cbiAgLyoqXG4gICAqIENoZWNrIGlmIGJ5dGVzIGFyZSBhIHZhbGlkIGNvbXBvbmVudFxuICAgKi9cbiAgaXNDb21wb25lbnQoYnl0ZXM6IEFycmF5QnVmZmVyIHwgVWludDhBcnJheSk6IGJvb2xlYW4ge1xuICAgIHJldHVybiBpc0NvbXBvbmVudChieXRlcylcbiAgfVxuXG4gIC8qKlxuICAgKiBQYXJzZSBhIGNvbXBvbmVudCB3aXRob3V0IGxvYWRpbmdcbiAgICovXG4gIGFzeW5jIHBhcnNlQ29tcG9uZW50KFxuICAgIGJ5dGVzOiBBcnJheUJ1ZmZlciB8IFVpbnQ4QXJyYXlcbiAgKTogUHJvbWlzZTxQYXJzZWRDb21wb25lbnRJbmZvPiB7XG4gICAgaWYgKHRoaXMub3B0aW9ucy51c2VKY28pIHtcbiAgICAgIHJldHVybiB0aGlzLnBhcnNlV2l0aEpjbyhieXRlcylcbiAgICB9XG4gICAgcmV0dXJuIHBhcnNlQ29tcG9uZW50SW1wb3J0cyhieXRlcylcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgdGhlIHBvbHlmaWxsIGluc3RhbmNlXG4gICAqL1xuICBnZXRQb2x5ZmlsbCgpOiBQb2x5ZmlsbCB7XG4gICAgcmV0dXJuIHRoaXMucG9seWZpbGxcbiAgfVxuXG4gIC8qKlxuICAgKiBSZWdpc3RlciBwbHVnaW5zIHdpdGggdGhlIGxvYWRlcidzIHBvbHlmaWxsXG4gICAqL1xuICByZWdpc3RlclBsdWdpbnMoXG4gICAgLi4ucGx1Z2luczogUGFyYW1ldGVyczx0eXBlb2YgUG9seWZpbGwucHJvdG90eXBlLnJlZ2lzdGVyUGx1Z2luPltdXG4gICk6IHZvaWQge1xuICAgIGZvciAoY29uc3QgW3BsdWdpbl0gb2YgcGx1Z2lucykge1xuICAgICAgdGhpcy5wb2x5ZmlsbC5yZWdpc3RlclBsdWdpbihwbHVnaW4pXG4gICAgfVxuICB9XG5cbiAgLyoqXG4gICAqIERlc3Ryb3kgdGhlIGxvYWRlciBhbmQgaXRzIHJlc291cmNlc1xuICAgKi9cbiAgZGVzdHJveSgpOiB2b2lkIHtcbiAgICBpZiAodGhpcy5vd25zUG9seWZpbGwpIHtcbiAgICAgIHRoaXMucG9seWZpbGwuZGVzdHJveSgpXG4gICAgfVxuICB9XG5cbiAgcHJpdmF0ZSBhc3luYyByZXNvbHZlSW1wb3J0cyhcbiAgICBpbnRlcmZhY2VzOiBXYXNpSW50ZXJmYWNlW11cbiAgKTogUHJvbWlzZTx7IGltcG9ydHM6IFJlY29yZDxzdHJpbmcsIFJlY29yZDxzdHJpbmcsIHVua25vd24+PjsgbG9hZGVkOiBXYXNpSW50ZXJmYWNlW10gfT4ge1xuICAgIHRoaXMub3B0aW9ucy5vblJlc29sdmVJbXBvcnRzPy4oaW50ZXJmYWNlcylcblxuICAgIGNvbnN0IHJlc3VsdCA9IGF3YWl0IHRoaXMucG9seWZpbGwuZ2V0SW1wb3J0cyhpbnRlcmZhY2VzLCB7XG4gICAgICB0aHJvd09uTWlzc2luZzogdHJ1ZSxcbiAgICAgIHRocm93T25EZW5pZWQ6IHRydWUsXG4gICAgfSlcblxuICAgIHJldHVybiB7XG4gICAgICBpbXBvcnRzOiByZXN1bHQuaW1wb3J0cyxcbiAgICAgIGxvYWRlZDogcmVzdWx0LmxvYWRlZCxcbiAgICB9XG4gIH1cblxuICBwcml2YXRlIGFzeW5jIGluc3RhbnRpYXRlKFxuICAgIGJ5dGVzOiBBcnJheUJ1ZmZlciB8IFVpbnQ4QXJyYXksXG4gICAgaW1wb3J0czogUmVjb3JkPHN0cmluZywgUmVjb3JkPHN0cmluZywgdW5rbm93bj4+XG4gICk6IFByb21pc2U8V2ViQXNzZW1ibHkuSW5zdGFuY2U+IHtcbiAgICAvLyBHZXQgQXJyYXlCdWZmZXIgZm9yIGluc3RhbnRpYXRpb25cbiAgICBjb25zdCBkYXRhID1cbiAgICAgIGJ5dGVzIGluc3RhbmNlb2YgVWludDhBcnJheVxuICAgICAgICA/IChieXRlcy5idWZmZXIuc2xpY2UoXG4gICAgICAgICAgICBieXRlcy5ieXRlT2Zmc2V0LFxuICAgICAgICAgICAgYnl0ZXMuYnl0ZU9mZnNldCArIGJ5dGVzLmJ5dGVMZW5ndGhcbiAgICAgICAgICApIGFzIEFycmF5QnVmZmVyKVxuICAgICAgICA6IGJ5dGVzXG5cbiAgICAvLyBUcnkgdG8gaW5zdGFudGlhdGVcbiAgICAvLyBOb3RlOiBGb3IgdHJ1ZSBjb21wb25lbnQgbW9kZWwgc3VwcG9ydCwgd2UnZCBuZWVkIHRoZSBjb21wb25lbnQgdG8gYmVcbiAgICAvLyB0cmFuc3BpbGVkIHRvIGEgY29yZSBtb2R1bGUgKGUuZy4sIHVzaW5nIGpjbyB0cmFuc3BpbGUpXG4gICAgdHJ5IHtcbiAgICAgIGNvbnN0IHJlc3VsdDogV2ViQXNzZW1ibHkuV2ViQXNzZW1ibHlJbnN0YW50aWF0ZWRTb3VyY2UgPVxuICAgICAgICBhd2FpdCBXZWJBc3NlbWJseS5pbnN0YW50aWF0ZShcbiAgICAgICAgICBkYXRhIGFzIEJ1ZmZlclNvdXJjZSxcbiAgICAgICAgICBpbXBvcnRzIGFzIFdlYkFzc2VtYmx5LkltcG9ydHNcbiAgICAgICAgKVxuICAgICAgcmV0dXJuIHJlc3VsdC5pbnN0YW5jZVxuICAgIH0gY2F0Y2ggKGVycikge1xuICAgICAgLy8gSWYgaW5zdGFudGlhdGlvbiBmYWlscyB3aXRoIGEgY29tcG9uZW50LCBwcm92aWRlIGhlbHBmdWwgZXJyb3JcbiAgICAgIGlmIChcbiAgICAgICAgZXJyIGluc3RhbmNlb2YgRXJyb3IgJiZcbiAgICAgICAgZXJyLm1lc3NhZ2UuaW5jbHVkZXMoJ2V4cGVjdGVkIG1hZ2ljIHdvcmQnKVxuICAgICAgKSB7XG4gICAgICAgIHRocm93IG5ldyBFcnJvcihcbiAgICAgICAgICAnQ29tcG9uZW50IGluc3RhbnRpYXRpb24gZmFpbGVkLiAnICtcbiAgICAgICAgICAgICdUaGUgY29tcG9uZW50IG1heSBuZWVkIHRvIGJlIHRyYW5zcGlsZWQgdG8gYSBjb3JlIG1vZHVsZSBmaXJzdC4gJyArXG4gICAgICAgICAgICAnVXNlIGpjbyB0cmFuc3BpbGUgb3IgUnVudGltZUJpbmRnZW4gZm9yIGZ1bGwgY29tcG9uZW50IHN1cHBvcnQuJ1xuICAgICAgICApXG4gICAgICB9XG4gICAgICB0aHJvdyBlcnJcbiAgICB9XG4gIH1cblxuICBwcml2YXRlIGFzeW5jIHBhcnNlV2l0aEpjbyhcbiAgICBieXRlczogQXJyYXlCdWZmZXIgfCBVaW50OEFycmF5XG4gICk6IFByb21pc2U8UGFyc2VkQ29tcG9uZW50SW5mbz4ge1xuICAgIHRyeSB7XG4gICAgICBjb25zdCB7IGludHJvc3BlY3QgfSA9IGF3YWl0IGltcG9ydCgnLi4vYnVpbGQvaW50cm9zcGVjdC5qcycpXG4gICAgICBjb25zdCByZXN1bHQgPSBhd2FpdCBpbnRyb3NwZWN0KGJ5dGVzKVxuXG4gICAgICByZXR1cm4ge1xuICAgICAgICBpbXBvcnRzOiByZXN1bHQuaW1wb3J0cy5tYXAoKGlmYWNlKSA9PiAoe1xuICAgICAgICAgIG5hbWU6IGAke2lmYWNlLnBhY2thZ2V9LyR7aWZhY2UubmFtZX1AJHtpZmFjZS52ZXJzaW9ufWAsXG4gICAgICAgICAgd2FzaUludGVyZmFjZTogaWZhY2UsXG4gICAgICAgICAga2luZDogJ2luc3RhbmNlJyBhcyBjb25zdCxcbiAgICAgICAgfSkpLFxuICAgICAgICB3YXNpSW1wb3J0czogcmVzdWx0LmltcG9ydHMubWFwKChpZmFjZSkgPT4gKHtcbiAgICAgICAgICBuYW1lOiBgJHtpZmFjZS5wYWNrYWdlfS8ke2lmYWNlLm5hbWV9QCR7aWZhY2UudmVyc2lvbn1gLFxuICAgICAgICAgIHdhc2lJbnRlcmZhY2U6IGlmYWNlLFxuICAgICAgICAgIGtpbmQ6ICdpbnN0YW5jZScgYXMgY29uc3QsXG4gICAgICAgIH0pKSxcbiAgICAgICAgcmVxdWlyZWRJbnRlcmZhY2VzOiByZXN1bHQuaW1wb3J0cyxcbiAgICAgICAgaXNDb21wb25lbnQ6IHRydWUsXG4gICAgICB9XG4gICAgfSBjYXRjaCB7XG4gICAgICAvLyBGYWxsIGJhY2sgdG8gbGlnaHR3ZWlnaHQgcGFyc2VyXG4gICAgICByZXR1cm4gcGFyc2VDb21wb25lbnRJbXBvcnRzKGJ5dGVzKVxuICAgIH1cbiAgfVxufVxuXG4vKipcbiAqIENyZWF0ZSBhIGNvbXBvbmVudCBsb2FkZXJcbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIGNyZWF0ZUNvbXBvbmVudExvYWRlcihcbiAgb3B0aW9ucz86IENvbXBvbmVudExvYWRlck9wdGlvbnNcbik6IENvbXBvbmVudExvYWRlciB7XG4gIHJldHVybiBuZXcgQ29tcG9uZW50TG9hZGVyKG9wdGlvbnMpXG59XG4iLCAiLyoqXG4gKiBSdW50aW1lIGJpbmRnZW4gZm9yIFdlYkFzc2VtYmx5IENvbXBvbmVudCBNb2RlbFxuICpcbiAqIFByb3ZpZGVzIHJ1bnRpbWUgdHJhbnNwaWxhdGlvbiBhbmQgaW5zdGFudGlhdGlvbiBvZiBjb21wb25lbnRzXG4gKiB3aXRob3V0IGJ1aWxkLXRpbWUgY29kZSBnZW5lcmF0aW9uLlxuICpcbiAqIFRoaXMgdXNlcyBqY28ncyBicm93c2VyIGJ1aWxkIGZvciBjb21wb25lbnQgbW9kZWwgdHJhbnNwaWxhdGlvbixcbiAqIGVuYWJsaW5nIGZ1bGwgY29tcG9uZW50IG1vZGVsIHN1cHBvcnQgaW4gdGhlIGJyb3dzZXIuXG4gKi9cblxuaW1wb3J0IHR5cGUgeyBXYXNpSW50ZXJmYWNlLCBQb2x5ZmlsbENvbmZpZyB9IGZyb20gJy4uL2NvcmUvdHlwZXMuanMnXG5pbXBvcnQgeyBQb2x5ZmlsbCwgY3JlYXRlRGV2UG9seWZpbGwgfSBmcm9tICcuLi9jb3JlL3BvbHlmaWxsLmpzJ1xuaW1wb3J0IHsgcGFyc2VDb21wb25lbnRJbXBvcnRzIH0gZnJvbSAnLi9wYXJzZXIuanMnXG5pbXBvcnQgdHlwZSB7IFBhcnNlZENvbXBvbmVudEluZm8gfSBmcm9tICcuL3BhcnNlci5qcydcblxuLyoqXG4gKiBPcHRpb25zIGZvciBydW50aW1lIGJpbmRnZW5cbiAqL1xuZXhwb3J0IGludGVyZmFjZSBSdW50aW1lQmluZGdlbk9wdGlvbnMge1xuICAvKipcbiAgICogUG9seWZpbGwgaW5zdGFuY2UgdG8gdXNlXG4gICAqL1xuICBwb2x5ZmlsbD86IFBvbHlmaWxsXG5cbiAgLyoqXG4gICAqIFBvbHlmaWxsIGNvbmZpZ3VyYXRpb24gKHVzZWQgaWYgcG9seWZpbGwgbm90IHByb3ZpZGVkKVxuICAgKi9cbiAgcG9seWZpbGxDb25maWc/OiBQb2x5ZmlsbENvbmZpZ1xuXG4gIC8qKlxuICAgKiBVc2UgZGV2ZWxvcG1lbnQgbW9kZSAoYWxsb3cgYWxsIGludGVyZmFjZXMpXG4gICAqIEBkZWZhdWx0IGZhbHNlXG4gICAqL1xuICBkZXZNb2RlPzogYm9vbGVhblxuXG4gIC8qKlxuICAgKiBBZGRpdGlvbmFsIGltcG9ydHMgYmV5b25kIFdBU0lcbiAgICovXG4gIGFkZGl0aW9uYWxJbXBvcnRzPzogUmVjb3JkPHN0cmluZywgUmVjb3JkPHN0cmluZywgdW5rbm93bj4+XG5cbiAgLyoqXG4gICAqIEN1c3RvbSBqY28gb3B0aW9ucyBmb3IgdHJhbnNwaWxhdGlvblxuICAgKi9cbiAgamNvT3B0aW9ucz86IEpjb1RyYW5zcGlsZU9wdGlvbnNcblxuICAvKipcbiAgICogVHJhbnNmb3JtIGVhY2ggZW1pdHRlZCBjb3JlIG1vZHVsZSdzIGJ5dGVzIGJlZm9yZSBjb21waWxpbmcg4oCUIGUuZy4gYVxuICAgKiBiaW5hcnllbi93YXNtLW9wdCBpbnN0cnVtZW50YXRpb24gcGFzcy4gUmVjZWl2ZXMgdGhlIGNvcmUgd2FzbSBhbmQgaXRzIGZpbGVcbiAgICogbmFtZTsgcmV0dXJucyB0aGUgKHBvc3NpYmx5IHJld3JpdHRlbikgd2FzbS4gQSByZXdyaXRlIHRoYXQgYWRkcyBhIGNvcmVcbiAgICogaW1wb3J0IG11c3QgYmUgc2F0aXNmaWVkIHZpYSBgaW5zdGFudGlhdGVDb3JlYC5cbiAgICovXG4gIGluc3RydW1lbnRDb3JlPzogKHdhc206IFVpbnQ4QXJyYXksIG5hbWU6IHN0cmluZykgPT4gVWludDhBcnJheSB8IFByb21pc2U8VWludDhBcnJheT5cblxuICAvKipcbiAgICogQ3VzdG9tIGNvcmUtbW9kdWxlIGluc3RhbnRpYXRpb24sIGZvcndhcmRlZCB0byBqY28ncyBpbnN0YW50aWF0aW9uLW1vZGUgZ2x1ZVxuICAgKiBhcyBpdHMgYGluc3RhbnRpYXRlQ29yZWAgYXJndW1lbnRcbiAgICogKGBpbnN0YW50aWF0ZShnZXRDb3JlTW9kdWxlLCBpbXBvcnRzLCBpbnN0YW50aWF0ZUNvcmUpYCkuIExldHMgYSBjYWxsZXJcbiAgICogc3VwcGx5IGV4dHJhIGNvcmUgaW1wb3J0cyB0aGUgY29tcG9uZW50IG5ldmVyIGRlY2xhcmVkIOKAlCBlLmcuIGFuIGluamVjdGVkXG4gICAqIHlpZWxkL2xvZyBpbXBvcnQgYWRkZWQgYnkgYGluc3RydW1lbnRDb3JlYC4gRGVmYXVsdHMgdG8gYFdlYkFzc2VtYmx5Lmluc3RhbnRpYXRlYC5cbiAgICovXG4gIGluc3RhbnRpYXRlQ29yZT86IChcbiAgICBtb2R1bGU6IFdlYkFzc2VtYmx5Lk1vZHVsZSxcbiAgICBpbXBvcnRzOiBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPlxuICApID0+IFByb21pc2U8V2ViQXNzZW1ibHkuSW5zdGFuY2U+XG59XG5cbi8qKlxuICogT3B0aW9ucyBwYXNzZWQgdG8gamNvIHRyYW5zcGlsZVxuICovXG5leHBvcnQgaW50ZXJmYWNlIEpjb1RyYW5zcGlsZU9wdGlvbnMge1xuICAvKipcbiAgICogTmFtZSBmb3IgdGhlIGNvbXBvbmVudFxuICAgKi9cbiAgbmFtZT86IHN0cmluZ1xuXG4gIC8qKlxuICAgKiBXaGV0aGVyIHRvIHVzZSB0b3AtbGV2ZWwgYXdhaXQgY29tcGF0aWJpbGl0eSBtb2RlXG4gICAqIEBkZWZhdWx0IHRydWUgKGZvciBicm9hZGVyIGJyb3dzZXIgc3VwcG9ydClcbiAgICovXG4gIHRsYUNvbXBhdD86IGJvb2xlYW5cblxuICAvKipcbiAgICogV2hldGhlciB0byBlbWl0IG1pbmlmaWVkIG91dHB1dFxuICAgKiBAZGVmYXVsdCBmYWxzZVxuICAgKi9cbiAgbWluaWZ5PzogYm9vbGVhblxuXG4gIC8qKlxuICAgKiBXaGV0aGVyIHRvIG9wdGltaXplIHRoZSB3YXNtXG4gICAqIEBkZWZhdWx0IGZhbHNlXG4gICAqL1xuICBvcHRpbWl6ZT86IGJvb2xlYW5cblxuICAvKipcbiAgICogQmFzZTY0IGN1dG9mZiBmb3IgaW5saW5pbmcgd2FzbVxuICAgKiBTZXQgdG8gMCB0byBkaXNhYmxlIGlubGluaW5nXG4gICAqIEBkZWZhdWx0IDUwMDBcbiAgICovXG4gIGJhc2U2NEN1dG9mZj86IG51bWJlclxuXG4gIC8qKlxuICAgKiBBc3luYyB0cmFuc3BpbGF0aW9uIG1vZGUuXG4gICAqXG4gICAqIFNldCB0byBgJ2pzcGknYCBmb3IgY29tcG9uZW50cyB3aG9zZSBpbXBvcnRzIFNVU1BFTkQgdGhlIGd1ZXN0IOKAlCBlLmcuXG4gICAqIGJsb2NraW5nIGB3YXNpOmlvL3BvbGxgIChgcG9sbGFibGUuYmxvY2tgKSwgYHdhc2k6aHR0cGAsIGB3YXNpOnNvY2tldHNgLCBvclxuICAgKiBhbnkgaG9zdC1hc3luYyBjdXN0b20gaW50ZXJmYWNlLiBJbiB0aGUgZGVmYXVsdCBgJ3N5bmMnYCBtb2RlIHN1Y2ggaW1wb3J0c1xuICAgKiBjYW5ub3QgYXdhaXQgdGhlIHBvbHlmaWxsJ3MgYXN5bmMgcGx1Z2lucywgc28gdGhlIGd1ZXN0IGNhbm5vdCB0cnVseSBibG9jazpcbiAgICogdGhlIHN5bmMgdHJhbXBvbGluZSBpcyBoYW5kZWQgYSBQcm9taXNlIGl0IGNhbm5vdCBzdXNwZW5kIG9uLiBKU1BJXG4gICAqIChKYXZhU2NyaXB0IFByb21pc2UgSW50ZWdyYXRpb24pIG1ha2VzIHRoZSBzdXNwZW5kIHJlYWwuXG4gICAqXG4gICAqIFJlcXVpcmVzIEpTUEkgc3VwcG9ydCBpbiB0aGUgaG9zdCAoYFdlYkFzc2VtYmx5LlN1c3BlbmRpbmdgL2Bwcm9taXNpbmdgO1xuICAgKiBDaHJvbWUgMTM3KywgTm9kZSAyMispLlxuICAgKiBAZGVmYXVsdCAnc3luYydcbiAgICovXG4gIGFzeW5jTW9kZT86ICdzeW5jJyB8ICdqc3BpJ1xuXG4gIC8qKlxuICAgKiBJbXBvcnRzIHRvIG1ha2UgYXN5bmMgKHN1c3BlbmRpbmcpIHdoZW4gYGFzeW5jTW9kZTogJ2pzcGknYC4gRWFjaCBlbnRyeSBpcyBhXG4gICAqIGpjbyBpbXBvcnQgc3BlY2lmaWVyLCBlLmcuIGAnd2FzaTppby9wb2xsQDAuMi4wI1ttZXRob2RdcG9sbGFibGUuYmxvY2snYCBvciBhXG4gICAqIGN1c3RvbSBgJ215OnBrZy9pZmFjZUAwLjEuMCNmdW5jJ2AuXG4gICAqL1xuICBhc3luY0ltcG9ydHM/OiBzdHJpbmdbXVxuXG4gIC8qKlxuICAgKiBFeHBvcnRzIHRvIG1ha2UgYXN5bmMgKHByb21pc2luZykgd2hlbiBgYXN5bmNNb2RlOiAnanNwaSdgLiBBbnkgZXhwb3J0IHRoYXRcbiAgICogKHRyYW5zaXRpdmVseSkgcmVhY2hlcyBhIHN1c3BlbmRpbmcgaW1wb3J0IG11c3QgYmUgbGlzdGVkLCBlLmcuIGAnaGFuZGxlJ2BcbiAgICogb3IgYCd3YXNpOmNsaS9ydW5AMC4yLjAjcnVuJ2AuXG4gICAqL1xuICBhc3luY0V4cG9ydHM/OiBzdHJpbmdbXVxufVxuXG4vKipcbiAqIFJlc3VsdCBvZiBiaW5kZ2VuXG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgQmluZGdlblJlc3VsdDxUID0gUmVjb3JkPHN0cmluZywgdW5rbm93bj4+IHtcbiAgLyoqXG4gICAqIFRoZSBpbnN0YW50aWF0ZWQgY29tcG9uZW50IGV4cG9ydHNcbiAgICovXG4gIGV4cG9ydHM6IFRcblxuICAvKipcbiAgICogVGhlIGNvbXBvbmVudCBpbmZvXG4gICAqL1xuICBjb21wb25lbnRJbmZvOiBQYXJzZWRDb21wb25lbnRJbmZvXG5cbiAgLyoqXG4gICAqIExvYWRlZCBXQVNJIGludGVyZmFjZXNcbiAgICovXG4gIGxvYWRlZEludGVyZmFjZXM6IFdhc2lJbnRlcmZhY2VbXVxuXG4gIC8qKlxuICAgKiBXaGV0aGVyIGpjbyB3YXMgdXNlZCBmb3IgdHJhbnNwaWxhdGlvblxuICAgKi9cbiAgdXNlZEpjbzogYm9vbGVhblxuXG4gIC8qKlxuICAgKiBDbGVhbiB1cCByZXNvdXJjZXNcbiAgICovXG4gIGRlc3Ryb3koKTogdm9pZFxufVxuXG4vKipcbiAqIFRyYW5zcGlsZSByZXN1bHQgZnJvbSBqY29cbiAqIGZpbGVzIGlzIGFuIGFycmF5IG9mIFtmaWxlbmFtZSwgY29udGVudHNdIHR1cGxlc1xuICovXG5pbnRlcmZhY2UgVHJhbnNwaWxlUmVzdWx0IHtcbiAgZmlsZXM6IEFycmF5PFtzdHJpbmcsIFVpbnQ4QXJyYXldPlxuICBpbXBvcnRzOiBzdHJpbmdbXVxuICBleHBvcnRzOiBBcnJheTxbc3RyaW5nLCAnZnVuY3Rpb24nIHwgJ2luc3RhbmNlJ10+XG59XG5cbi8qKlxuICogVGhlIGluc3RhbnRpYXRlIGZ1bmN0aW9uIHNpZ25hdHVyZSBmcm9tIGpjbyBpbnN0YW50aWF0aW9uIG1vZGVcbiAqL1xudHlwZSBJbnN0YW50aWF0ZUZ1bmN0aW9uPFQ+ID0gKFxuICBnZXRDb3JlTW9kdWxlOiAocGF0aDogc3RyaW5nKSA9PiBQcm9taXNlPFdlYkFzc2VtYmx5Lk1vZHVsZT4sXG4gIGltcG9ydHM6IFJlY29yZDxzdHJpbmcsIFJlY29yZDxzdHJpbmcsIHVua25vd24+PixcbiAgaW5zdGFudGlhdGVDb3JlPzogKFxuICAgIG1vZHVsZTogV2ViQXNzZW1ibHkuTW9kdWxlLFxuICAgIGltcG9ydHM6IFJlY29yZDxzdHJpbmcsIHVua25vd24+XG4gICkgPT4gUHJvbWlzZTxXZWJBc3NlbWJseS5JbnN0YW5jZT5cbikgPT4gUHJvbWlzZTxUPlxuXG4vKipcbiAqIFJ1bnRpbWUgYmluZGdlbiBmb3IgY29tcG9uZW50IG1vZGVsXG4gKlxuICogVGhpcyBjbGFzcyBwcm92aWRlcyBmdWxsIGNvbXBvbmVudCBtb2RlbCBzdXBwb3J0IGJ5OlxuICogMS4gUGFyc2luZyBjb21wb25lbnQgaW1wb3J0c1xuICogMi4gVHJhbnNwaWxpbmcgdGhlIGNvbXBvbmVudCB0byBKYXZhU2NyaXB0K1dBU00gdXNpbmcgamNvIChicm93c2VyIGJ1aWxkKVxuICogMy4gUHJvdmlkaW5nIFdBU0kgaW1wb3J0cyB2aWEgdGhlIHBvbHlmaWxsXG4gKiA0LiBJbnN0YW50aWF0aW5nIGFuZCByZXR1cm5pbmcgdHlwZWQgZXhwb3J0c1xuICpcbiAqIEBleGFtcGxlXG4gKiBgYGB0eXBlc2NyaXB0XG4gKiBpbXBvcnQgeyBSdW50aW1lQmluZGdlbiB9IGZyb20gJ0B0ZWdtZW50dW0vd2FzaS1wb2x5ZmlsbC9ydW50aW1lJ1xuICogaW1wb3J0IHsgcmVnaXN0ZXJDb3JlUGx1Z2lucyB9IGZyb20gJ0B0ZWdtZW50dW0vd2FzaS1wb2x5ZmlsbCdcbiAqXG4gKiAvLyBSZWdpc3RlciBwbHVnaW5zIGZpcnN0XG4gKiBhd2FpdCByZWdpc3RlckNvcmVQbHVnaW5zKClcbiAqXG4gKiBjb25zdCBiaW5kZ2VuID0gbmV3IFJ1bnRpbWVCaW5kZ2VuKHsgZGV2TW9kZTogdHJ1ZSB9KVxuICpcbiAqIC8vIEluc3RhbnRpYXRlIGEgY29tcG9uZW50IGRpcmVjdGx5IGZyb20gLndhc20gYnl0ZXNcbiAqIGNvbnN0IHJlc3VsdCA9IGF3YWl0IGJpbmRnZW4uaW5zdGFudGlhdGU8TXlFeHBvcnRzPih3YXNtQnl0ZXMpXG4gKlxuICogLy8gVXNlIGV4cG9ydHMgd2l0aCB0eXBlIHNhZmV0eVxuICogY29uc3QgdmFsdWUgPSByZXN1bHQuZXhwb3J0cy5teUZ1bmN0aW9uKClcbiAqXG4gKiAvLyBDbGVhbiB1cFxuICogcmVzdWx0LmRlc3Ryb3koKVxuICogYGBgXG4gKi9cbi8qKlxuICogamNvIGdlbmVyYXRlIG9wdGlvbnMgd2l0aCBwcm9wZXIgaW5zdGFudGlhdGlvbiBtb2RlIGZvcm1hdFxuICovXG5pbnRlcmZhY2UgSmNvR2VuZXJhdGVPcHRpb25zIHtcbiAgbmFtZTogc3RyaW5nXG4gIGluc3RhbnRpYXRpb24/OiB7IHRhZzogJ2FzeW5jJyB9IHwgeyB0YWc6ICdzeW5jJyB9XG4gIGFzeW5jTW9kZT86IEpjb0FzeW5jTW9kZVxuICB0bGFDb21wYXQ/OiBib29sZWFuXG4gIGNvbXBhdD86IGJvb2xlYW5cbiAgbm9Ob2RlanNDb21wYXQ/OiBib29sZWFuXG4gIGJhc2U2NEN1dG9mZj86IG51bWJlclxuICB0cmFjaW5nPzogYm9vbGVhblxuICBtYXA/OiBBcnJheTxbc3RyaW5nLCBzdHJpbmddPlxufVxuXG4vKipcbiAqIGpjbydzIGBHZW5lcmF0ZU9wdGlvbnMuYXN5bmNNb2RlYCBzaGFwZTogYG51bGxgID0gc3luYzsgYCdqc3BpJ2AgY2FycmllcyB0aGVcbiAqIHN1c3BlbmRpbmcgaW1wb3J0cyBhbmQgcHJvbWlzaW5nIGV4cG9ydHMuXG4gKi9cbmV4cG9ydCB0eXBlIEpjb0FzeW5jTW9kZSA9IG51bGwgfCB7XG4gIHRhZzogJ2pzcGknXG4gIHZhbDogeyBpbXBvcnRzOiBzdHJpbmdbXTsgZXhwb3J0czogc3RyaW5nW10gfVxufVxuXG4vKipcbiAqIE1hcCB0aGUgcG9seWZpbGwncyBhc3luYyB0cmFuc3BpbGUgb3B0aW9ucyBvbnRvIGpjbydzIGBhc3luY01vZGVgIGFyZ3VtZW50LlxuICogYCdzeW5jJ2AgKHRoZSBkZWZhdWx0KSDihpIgYG51bGxgOyBgJ2pzcGknYCDihpIgYSBKU1BJIGRlc2NyaXB0b3Igd2l0aCB0aGVcbiAqIHN1c3BlbmRpbmcgaW1wb3J0cyAvIHByb21pc2luZyBleHBvcnRzLiBFeHBvcnRlZCBmb3IgdGVzdGluZy5cbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIGJ1aWxkQXN5bmNNb2RlKG9wdHM/OiBKY29UcmFuc3BpbGVPcHRpb25zKTogSmNvQXN5bmNNb2RlIHtcbiAgaWYgKCFvcHRzIHx8IChvcHRzLmFzeW5jTW9kZSA/PyAnc3luYycpICE9PSAnanNwaScpIHtcbiAgICByZXR1cm4gbnVsbFxuICB9XG4gIHJldHVybiB7XG4gICAgdGFnOiAnanNwaScsXG4gICAgdmFsOiB7IGltcG9ydHM6IG9wdHMuYXN5bmNJbXBvcnRzID8/IFtdLCBleHBvcnRzOiBvcHRzLmFzeW5jRXhwb3J0cyA/PyBbXSB9LFxuICB9XG59XG5cbi8qKlxuICogVHlwZSBmb3IgdGhlIGpjbyBnZW5lcmF0ZSBmdW5jdGlvblxuICogTm90ZTogVGhlIGJyb3dzZXIgYnVpbGQgd3JhcHMgdGhpcyBpbiBhc3luYywgYnV0IHR5cGVzIHNob3cgc3luY1xuICovXG50eXBlIEpjb0dlbmVyYXRlRnVuY3Rpb24gPSAoXG4gIGNvbXBvbmVudDogVWludDhBcnJheSxcbiAgb3B0aW9uczogSmNvR2VuZXJhdGVPcHRpb25zXG4pID0+IFRyYW5zcGlsZVJlc3VsdCB8IFByb21pc2U8VHJhbnNwaWxlUmVzdWx0PlxuXG5leHBvcnQgY2xhc3MgUnVudGltZUJpbmRnZW4ge1xuICBwcml2YXRlIHBvbHlmaWxsOiBQb2x5ZmlsbFxuICBwcml2YXRlIG93bnNQb2x5ZmlsbDogYm9vbGVhblxuICBwcml2YXRlIG9wdGlvbnM6IFJ1bnRpbWVCaW5kZ2VuT3B0aW9uc1xuICBwcml2YXRlIGpjb0F2YWlsYWJsZTogYm9vbGVhbiB8IG51bGwgPSBudWxsXG4gIHByaXZhdGUgamNvTW9kdWxlOiB7IGdlbmVyYXRlOiBKY29HZW5lcmF0ZUZ1bmN0aW9uIH0gfCBudWxsID0gbnVsbFxuXG4gIGNvbnN0cnVjdG9yKG9wdGlvbnM6IFJ1bnRpbWVCaW5kZ2VuT3B0aW9ucyA9IHt9KSB7XG4gICAgdGhpcy5vcHRpb25zID0gb3B0aW9uc1xuXG4gICAgaWYgKG9wdGlvbnMucG9seWZpbGwpIHtcbiAgICAgIHRoaXMucG9seWZpbGwgPSBvcHRpb25zLnBvbHlmaWxsXG4gICAgICB0aGlzLm93bnNQb2x5ZmlsbCA9IGZhbHNlXG4gICAgfSBlbHNlIGlmIChvcHRpb25zLmRldk1vZGUpIHtcbiAgICAgIHRoaXMucG9seWZpbGwgPSBjcmVhdGVEZXZQb2x5ZmlsbCgpXG4gICAgICB0aGlzLm93bnNQb2x5ZmlsbCA9IHRydWVcbiAgICB9IGVsc2Uge1xuICAgICAgdGhpcy5wb2x5ZmlsbCA9IG5ldyBQb2x5ZmlsbChvcHRpb25zLnBvbHlmaWxsQ29uZmlnKVxuICAgICAgdGhpcy5vd25zUG9seWZpbGwgPSB0cnVlXG4gICAgfVxuICB9XG5cbiAgLyoqXG4gICAqIEluc3RhbnRpYXRlIGEgY29tcG9uZW50IHdpdGggcnVudGltZSBiaW5kZ2VuXG4gICAqL1xuICBhc3luYyBpbnN0YW50aWF0ZTxUID0gUmVjb3JkPHN0cmluZywgdW5rbm93bj4+KFxuICAgIGJ5dGVzOiBBcnJheUJ1ZmZlciB8IFVpbnQ4QXJyYXlcbiAgKTogUHJvbWlzZTxCaW5kZ2VuUmVzdWx0PFQ+PiB7XG4gICAgLy8gUGFyc2UgY29tcG9uZW50IHRvIHVuZGVyc3RhbmQgaXRzIHN0cnVjdHVyZVxuICAgIGNvbnN0IGNvbXBvbmVudEluZm8gPSBwYXJzZUNvbXBvbmVudEltcG9ydHMoYnl0ZXMpXG5cbiAgICBpZiAoIWNvbXBvbmVudEluZm8uaXNDb21wb25lbnQpIHtcbiAgICAgIC8vIFRyeSBhcyBhIGNvcmUgbW9kdWxlXG4gICAgICByZXR1cm4gdGhpcy5pbnN0YW50aWF0ZUNvcmVNb2R1bGU8VD4oYnl0ZXMsIGNvbXBvbmVudEluZm8pXG4gICAgfVxuXG4gICAgLy8gQ2hlY2sgaWYgamNvIGlzIGF2YWlsYWJsZSBmb3IgZnVsbCBjb21wb25lbnQgbW9kZWwgc3VwcG9ydFxuICAgIGNvbnN0IGhhc0pjbyA9IGF3YWl0IHRoaXMuY2hlY2tKY29BdmFpbGFibGUoKVxuXG4gICAgaWYgKGhhc0pjbykge1xuICAgICAgcmV0dXJuIHRoaXMuaW5zdGFudGlhdGVXaXRoSmNvPFQ+KGJ5dGVzLCBjb21wb25lbnRJbmZvKVxuICAgIH1cblxuICAgIC8vIEZhbGwgYmFjayB0byBkaXJlY3QgaW5zdGFudGlhdGlvbiAobGltaXRlZCBzdXBwb3J0KVxuICAgIHJldHVybiB0aGlzLmluc3RhbnRpYXRlRGlyZWN0PFQ+KGJ5dGVzLCBjb21wb25lbnRJbmZvKVxuICB9XG5cbiAgLyoqXG4gICAqIEluc3RhbnRpYXRlIGEgY29tcG9uZW50IGZyb20gYSBVUkxcbiAgICovXG4gIGFzeW5jIGluc3RhbnRpYXRlRnJvbVVybDxUID0gUmVjb3JkPHN0cmluZywgdW5rbm93bj4+KFxuICAgIHVybDogc3RyaW5nXG4gICk6IFByb21pc2U8QmluZGdlblJlc3VsdDxUPj4ge1xuICAgIGNvbnN0IHJlc3BvbnNlID0gYXdhaXQgZmV0Y2godXJsKVxuICAgIGlmICghcmVzcG9uc2Uub2spIHtcbiAgICAgIHRocm93IG5ldyBFcnJvcihgRmFpbGVkIHRvIGZldGNoIGNvbXBvbmVudDogJHtyZXNwb25zZS5zdGF0dXNUZXh0fWApXG4gICAgfVxuICAgIGNvbnN0IGJ5dGVzID0gYXdhaXQgcmVzcG9uc2UuYXJyYXlCdWZmZXIoKVxuICAgIHJldHVybiB0aGlzLmluc3RhbnRpYXRlPFQ+KGJ5dGVzKVxuICB9XG5cbiAgLyoqXG4gICAqIENoZWNrIGlmIGpjbyBpcyBhdmFpbGFibGUgZm9yIHJ1bnRpbWUgdHJhbnNwaWxhdGlvblxuICAgKi9cbiAgYXN5bmMgaXNKY29BdmFpbGFibGUoKTogUHJvbWlzZTxib29sZWFuPiB7XG4gICAgcmV0dXJuIHRoaXMuY2hlY2tKY29BdmFpbGFibGUoKVxuICB9XG5cbiAgLyoqXG4gICAqIEdldCB0aGUgcG9seWZpbGwgaW5zdGFuY2VcbiAgICovXG4gIGdldFBvbHlmaWxsKCk6IFBvbHlmaWxsIHtcbiAgICByZXR1cm4gdGhpcy5wb2x5ZmlsbFxuICB9XG5cbiAgLyoqXG4gICAqIERlc3Ryb3kgdGhlIGJpbmRnZW4gYW5kIGl0cyByZXNvdXJjZXNcbiAgICovXG4gIGRlc3Ryb3koKTogdm9pZCB7XG4gICAgaWYgKHRoaXMub3duc1BvbHlmaWxsKSB7XG4gICAgICB0aGlzLnBvbHlmaWxsLmRlc3Ryb3koKVxuICAgIH1cbiAgfVxuXG4gIHByaXZhdGUgYXN5bmMgY2hlY2tKY29BdmFpbGFibGUoKTogUHJvbWlzZTxib29sZWFuPiB7XG4gICAgaWYgKHRoaXMuamNvQXZhaWxhYmxlICE9PSBudWxsKSB7XG4gICAgICByZXR1cm4gdGhpcy5qY29BdmFpbGFibGVcbiAgICB9XG5cbiAgICB0cnkge1xuICAgICAgLy8gVXNlIHRoZSBicm93c2VyLWNvbXBhdGlibGUgYnVpbGQgb2YgamNvXG4gICAgICAvLyBUaGlzIGltcG9ydCBwYXRoIHdvcmtzIGluIGJvdGggTm9kZS5qcyBhbmQgYnJvd3NlcnNcbiAgICAgIGNvbnN0IGpjbyA9IGF3YWl0IGltcG9ydCgnQGJ5dGVjb2RlYWxsaWFuY2UvamNvL2NvbXBvbmVudCcpXG4gICAgICB0aGlzLmpjb01vZHVsZSA9IHsgZ2VuZXJhdGU6IGpjby5nZW5lcmF0ZSBhcyBKY29HZW5lcmF0ZUZ1bmN0aW9uIH1cbiAgICAgIHRoaXMuamNvQXZhaWxhYmxlID0gdHJ1ZVxuICAgIH0gY2F0Y2gge1xuICAgICAgdGhpcy5qY29BdmFpbGFibGUgPSBmYWxzZVxuICAgIH1cblxuICAgIHJldHVybiB0aGlzLmpjb0F2YWlsYWJsZVxuICB9XG5cbiAgcHJpdmF0ZSBhc3luYyBpbnN0YW50aWF0ZVdpdGhKY288VD4oXG4gICAgYnl0ZXM6IEFycmF5QnVmZmVyIHwgVWludDhBcnJheSxcbiAgICBjb21wb25lbnRJbmZvOiBQYXJzZWRDb21wb25lbnRJbmZvXG4gICk6IFByb21pc2U8QmluZGdlblJlc3VsdDxUPj4ge1xuICAgIGlmICghdGhpcy5qY29Nb2R1bGUpIHtcbiAgICAgIHRocm93IG5ldyBFcnJvcignamNvIG1vZHVsZSBub3QgbG9hZGVkJylcbiAgICB9XG5cbiAgICAvLyBHZXQgV0FTSSBpbXBvcnRzIGZyb20gcG9seWZpbGxcbiAgICBjb25zdCB7IGltcG9ydHM6IHdhc2lJbXBvcnRzLCBsb2FkZWQgfSA9IGF3YWl0IHRoaXMucG9seWZpbGwuZ2V0SW1wb3J0cyhcbiAgICAgIGNvbXBvbmVudEluZm8ucmVxdWlyZWRJbnRlcmZhY2VzLFxuICAgICAgeyB0aHJvd09uTWlzc2luZzogdHJ1ZSwgdGhyb3dPbkRlbmllZDogdHJ1ZSwgamNvQ29tcGF0OiB0cnVlIH1cbiAgICApXG5cbiAgICAvLyBNZXJnZSB3aXRoIGFkZGl0aW9uYWwgaW1wb3J0c1xuICAgIGNvbnN0IGFsbEltcG9ydHMgPSB7XG4gICAgICAuLi53YXNpSW1wb3J0cyxcbiAgICAgIC4uLnRoaXMub3B0aW9ucy5hZGRpdGlvbmFsSW1wb3J0cyxcbiAgICB9XG5cbiAgICAvLyBUcmFuc3BpbGUgdGhlIGNvbXBvbmVudCB1c2luZyBqY28ncyBnZW5lcmF0ZSBmdW5jdGlvbiB3aXRoIGluc3RhbnRpYXRpb24gbW9kZVxuICAgIGNvbnN0IGRhdGEgPSBieXRlcyBpbnN0YW5jZW9mIFVpbnQ4QXJyYXkgPyBieXRlcyA6IG5ldyBVaW50OEFycmF5KGJ5dGVzKVxuICAgIGNvbnN0IHRyYW5zcGlsZWQ6IFRyYW5zcGlsZVJlc3VsdCA9IGF3YWl0IHRoaXMuamNvTW9kdWxlLmdlbmVyYXRlKGRhdGEsIHtcbiAgICAgIG5hbWU6IHRoaXMub3B0aW9ucy5qY29PcHRpb25zPy5uYW1lID8/ICdjb21wb25lbnQnLFxuICAgICAgaW5zdGFudGlhdGlvbjogeyB0YWc6ICdhc3luYycgfSwgLy8gVXNlIGFzeW5jIGluc3RhbnRpYXRpb24gbW9kZVxuICAgICAgLy8gSlNQSSB3aGVuIHJlcXVlc3RlZCAoc3VzcGVuZGluZyBpbXBvcnRzIC8gcHJvbWlzaW5nIGV4cG9ydHMpLCBlbHNlIHN5bmMuXG4gICAgICBhc3luY01vZGU6IGJ1aWxkQXN5bmNNb2RlKHRoaXMub3B0aW9ucy5qY29PcHRpb25zKSxcbiAgICAgIHRsYUNvbXBhdDogdGhpcy5vcHRpb25zLmpjb09wdGlvbnM/LnRsYUNvbXBhdCA/PyB0cnVlLFxuICAgICAgYmFzZTY0Q3V0b2ZmOiB0aGlzLm9wdGlvbnMuamNvT3B0aW9ucz8uYmFzZTY0Q3V0b2ZmID8/IDUwMDAsXG4gICAgICBub05vZGVqc0NvbXBhdDogdHJ1ZSwgLy8gQnJvd3Nlci1vbmx5IG91dHB1dFxuICAgIH0pXG5cbiAgICAvLyBFeGVjdXRlIHRoZSB0cmFuc3BpbGVkIGNvZGUgYW5kIGdldCBleHBvcnRzXG4gICAgY29uc3QgZXhwb3J0cyA9IGF3YWl0IHRoaXMuZXhlY3V0ZVRyYW5zcGlsZWQ8VD4odHJhbnNwaWxlZCwgYWxsSW1wb3J0cylcblxuICAgIHJldHVybiB7XG4gICAgICBleHBvcnRzLFxuICAgICAgY29tcG9uZW50SW5mbyxcbiAgICAgIGxvYWRlZEludGVyZmFjZXM6IGxvYWRlZCxcbiAgICAgIHVzZWRKY286IHRydWUsXG4gICAgICBkZXN0cm95OiAoKSA9PiB7XG4gICAgICAgIGlmICh0aGlzLm93bnNQb2x5ZmlsbCkge1xuICAgICAgICAgIHRoaXMucG9seWZpbGwuZGVzdHJveSgpXG4gICAgICAgIH1cbiAgICAgIH0sXG4gICAgfVxuICB9XG5cbiAgcHJpdmF0ZSBhc3luYyBleGVjdXRlVHJhbnNwaWxlZDxUPihcbiAgICB0cmFuc3BpbGVkOiBUcmFuc3BpbGVSZXN1bHQsXG4gICAgaW1wb3J0czogUmVjb3JkPHN0cmluZywgUmVjb3JkPHN0cmluZywgdW5rbm93bj4+XG4gICk6IFByb21pc2U8VD4ge1xuICAgIC8vIEZpbGVzIGFyZSB0dXBsZXM6IFtmaWxlbmFtZSwgY29udGVudHNdXG4gICAgLy8gRmluZCB0aGUgbWFpbiBKUyBmaWxlXG4gICAgY29uc3QgbWFpbkpzID0gdHJhbnNwaWxlZC5maWxlcy5maW5kKFxuICAgICAgKFtuYW1lXSkgPT4gbmFtZS5lbmRzV2l0aCgnLmpzJykgJiYgIW5hbWUuZW5kc1dpdGgoJy5kLnRzJylcbiAgICApXG5cbiAgICBpZiAoIW1haW5Kcykge1xuICAgICAgdGhyb3cgbmV3IEVycm9yKCdUcmFuc3BpbGF0aW9uIGRpZCBub3QgcHJvZHVjZSBhIEphdmFTY3JpcHQgZmlsZScpXG4gICAgfVxuXG4gICAgLy8gQ3JlYXRlIGEgbWFwIG9mIFdBU00gZmlsZSBjb250ZW50cyBmb3IgdGhlIGdldENvcmVNb2R1bGUgZnVuY3Rpb25cbiAgICBjb25zdCB3YXNtTW9kdWxlcyA9IG5ldyBNYXA8c3RyaW5nLCBVaW50OEFycmF5PigpXG4gICAgZm9yIChjb25zdCBbbmFtZSwgY29udGVudHNdIG9mIHRyYW5zcGlsZWQuZmlsZXMpIHtcbiAgICAgIGlmIChuYW1lLmVuZHNXaXRoKCcud2FzbScpKSB7XG4gICAgICAgIHdhc21Nb2R1bGVzLnNldChuYW1lLCBjb250ZW50cylcbiAgICAgIH1cbiAgICB9XG5cbiAgICAvLyBDb21waWxlIFdBU00gbW9kdWxlcyBhaGVhZCBvZiB0aW1lLCBvcHRpb25hbGx5IGluc3RydW1lbnRpbmcgZmlyc3QuXG4gICAgY29uc3QgY29tcGlsZWRNb2R1bGVzID0gbmV3IE1hcDxzdHJpbmcsIFdlYkFzc2VtYmx5Lk1vZHVsZT4oKVxuICAgIGZvciAoY29uc3QgW25hbWUsIGNvbnRlbnRzXSBvZiB3YXNtTW9kdWxlcykge1xuICAgICAgY29uc3QgYnl0ZXMgPSB0aGlzLm9wdGlvbnMuaW5zdHJ1bWVudENvcmVcbiAgICAgICAgPyBhd2FpdCB0aGlzLm9wdGlvbnMuaW5zdHJ1bWVudENvcmUoY29udGVudHMsIG5hbWUpXG4gICAgICAgIDogY29udGVudHNcbiAgICAgIC8vIENyZWF0ZSBhIHByb3BlciBBcnJheUJ1ZmZlciBmcm9tIHRoZSBVaW50OEFycmF5XG4gICAgICBjb25zdCBidWZmZXIgPSBieXRlcy5idWZmZXIuc2xpY2UoXG4gICAgICAgIGJ5dGVzLmJ5dGVPZmZzZXQsXG4gICAgICAgIGJ5dGVzLmJ5dGVPZmZzZXQgKyBieXRlcy5ieXRlTGVuZ3RoXG4gICAgICApIGFzIEFycmF5QnVmZmVyXG4gICAgICBjb25zdCBtb2R1bGUgPSBhd2FpdCBXZWJBc3NlbWJseS5jb21waWxlKGJ1ZmZlcilcbiAgICAgIGNvbXBpbGVkTW9kdWxlcy5zZXQobmFtZSwgbW9kdWxlKVxuICAgIH1cblxuICAgIC8vIENyZWF0ZSB0aGUgZ2V0Q29yZU1vZHVsZSBmdW5jdGlvblxuICAgIGNvbnN0IGdldENvcmVNb2R1bGUgPSBhc3luYyAocGF0aDogc3RyaW5nKTogUHJvbWlzZTxXZWJBc3NlbWJseS5Nb2R1bGU+ID0+IHtcbiAgICAgIC8vIE5vcm1hbGl6ZSB0aGUgcGF0aCAtIGpjbyBnZW5lcmF0ZXMgcmVsYXRpdmUgcGF0aHMgbGlrZSAnLi9jb21wb25lbnQuY29yZS53YXNtJ1xuICAgICAgY29uc3Qgbm9ybWFsaXplZFBhdGggPSBwYXRoLnJlcGxhY2UoL15cXC5cXC8vLCAnJylcbiAgICAgIGNvbnN0IG1vZHVsZSA9IGNvbXBpbGVkTW9kdWxlcy5nZXQobm9ybWFsaXplZFBhdGgpXG4gICAgICBpZiAoIW1vZHVsZSkge1xuICAgICAgICB0aHJvdyBuZXcgRXJyb3IoYENvcmUgbW9kdWxlIG5vdCBmb3VuZDogJHtwYXRofWApXG4gICAgICB9XG4gICAgICByZXR1cm4gbW9kdWxlXG4gICAgfVxuXG4gICAgLy8gRXhlY3V0ZSB0aGUgSlMgbW9kdWxlIHRvIGdldCB0aGUgaW5zdGFudGlhdGUgZnVuY3Rpb25cbiAgICBjb25zdCBpbnN0YW50aWF0ZSA9IGF3YWl0IHRoaXMubG9hZEluc3RhbnRpYXRlRnVuY3Rpb248VD4oXG4gICAgICBtYWluSnNbMV0sIC8vIGNvbnRlbnRzIGlzIGF0IGluZGV4IDFcbiAgICAgIHRyYW5zcGlsZWQuZmlsZXNcbiAgICApXG5cbiAgICAvLyBDYWxsIGluc3RhbnRpYXRlIHdpdGggb3VyIGltcG9ydHMsIGZvcndhcmRpbmcgYSBjYWxsZXItc3VwcGxpZWRcbiAgICAvLyBpbnN0YW50aWF0ZUNvcmUgKGUuZy4gdG8gcHJvdmlkZSBhbiBpbmplY3RlZCBjb3JlIGltcG9ydCkuXG4gICAgcmV0dXJuIGluc3RhbnRpYXRlKGdldENvcmVNb2R1bGUsIGltcG9ydHMsIHRoaXMub3B0aW9ucy5pbnN0YW50aWF0ZUNvcmUpXG4gIH1cblxuICBwcml2YXRlIGFzeW5jIGxvYWRJbnN0YW50aWF0ZUZ1bmN0aW9uPFQ+KFxuICAgIGpzQ29udGVudHM6IFVpbnQ4QXJyYXksXG4gICAgYWxsRmlsZXM6IEFycmF5PFtzdHJpbmcsIFVpbnQ4QXJyYXldPlxuICApOiBQcm9taXNlPEluc3RhbnRpYXRlRnVuY3Rpb248VD4+IHtcbiAgICBjb25zdCBqc0NvZGUgPSBuZXcgVGV4dERlY29kZXIoKS5kZWNvZGUoanNDb250ZW50cylcblxuICAgIC8vIEZpbmQgdGhlIG1haW4gSlMgZmlsZSBuYW1lIGZvciBjb21wYXJpc29uXG4gICAgY29uc3QgbWFpbkpzRmlsZSA9IGFsbEZpbGVzLmZpbmQoXG4gICAgICAoW25hbWVdKSA9PiBuYW1lLmVuZHNXaXRoKCcuanMnKSAmJiAhbmFtZS5lbmRzV2l0aCgnLmQudHMnKVxuICAgIClcblxuICAgIC8vIENyZWF0ZSBibG9iIFVSTHMgZm9yIGFueSBhZGRpdGlvbmFsIEpTIGZpbGVzIChsaWtlIC5jb3JlLmpzIGZpbGVzKVxuICAgIGNvbnN0IGpzQmxvYlVybHMgPSBuZXcgTWFwPHN0cmluZywgc3RyaW5nPigpXG5cbiAgICBmb3IgKGNvbnN0IFtuYW1lLCBjb250ZW50c10gb2YgYWxsRmlsZXMpIHtcbiAgICAgIGlmIChcbiAgICAgICAgbmFtZS5lbmRzV2l0aCgnLmpzJykgJiZcbiAgICAgICAgIW5hbWUuZW5kc1dpdGgoJy5kLnRzJykgJiZcbiAgICAgICAgbWFpbkpzRmlsZSAmJiBuYW1lICE9PSBtYWluSnNGaWxlWzBdXG4gICAgICApIHtcbiAgICAgICAgLy8gQ3JlYXRlIGEgcHJvcGVyIEFycmF5QnVmZmVyIGZvciB0aGUgQmxvYlxuICAgICAgICBjb25zdCBidWZmZXIgPSBjb250ZW50cy5idWZmZXIuc2xpY2UoXG4gICAgICAgICAgY29udGVudHMuYnl0ZU9mZnNldCxcbiAgICAgICAgICBjb250ZW50cy5ieXRlT2Zmc2V0ICsgY29udGVudHMuYnl0ZUxlbmd0aFxuICAgICAgICApIGFzIEFycmF5QnVmZmVyXG4gICAgICAgIGNvbnN0IGJsb2IgPSBuZXcgQmxvYihbYnVmZmVyXSwgeyB0eXBlOiAndGV4dC9qYXZhc2NyaXB0JyB9KVxuICAgICAgICBqc0Jsb2JVcmxzLnNldChuYW1lLCBVUkwuY3JlYXRlT2JqZWN0VVJMKGJsb2IpKVxuICAgICAgfVxuICAgIH1cblxuICAgIHRyeSB7XG4gICAgICAvLyBQYXRjaCB0aGUgSlMgdG8gcmVtb3ZlIGFueSBpbXBvcnRzIHdlIG5lZWQgdG8gcmVwbGFjZVxuICAgICAgLy8gamNvIHdpdGggaW5zdGFudGlhdGlvbiBtb2RlIGdlbmVyYXRlcyBzZWxmLWNvbnRhaW5lZCBjb2RlXG4gICAgICAvLyB0aGF0IGRvZXNuJ3QgaW1wb3J0IFdBU0kgc2hpbXMgLSBpdCBleHBlY3RzIHRoZW0gdmlhIHRoZSBpbXBvcnRzIHBhcmFtZXRlclxuICAgICAgbGV0IHBhdGNoZWRKcyA9IGpzQ29kZVxuXG4gICAgICAvLyBSZXBsYWNlIHJlbGF0aXZlIC5qcyBpbXBvcnRzIHdpdGggYmxvYiBVUkxzIGlmIGFueSBleGlzdFxuICAgICAgZm9yIChjb25zdCBbZmlsZW5hbWUsIGJsb2JVcmxdIG9mIGpzQmxvYlVybHMpIHtcbiAgICAgICAgcGF0Y2hlZEpzID0gcGF0Y2hlZEpzLnJlcGxhY2UoXG4gICAgICAgICAgbmV3IFJlZ0V4cChgWydcIl1cXFxcLi8ke2ZpbGVuYW1lLnJlcGxhY2UoJy4nLCAnXFxcXC4nKX1bJ1wiXWAsICdnJyksXG4gICAgICAgICAgYCcke2Jsb2JVcmx9J2BcbiAgICAgICAgKVxuICAgICAgfVxuXG4gICAgICAvLyBDcmVhdGUgYSBibG9iIFVSTCBmb3IgdGhlIG1haW4gSlMgYW5kIGltcG9ydCBpdFxuICAgICAgY29uc3QganNCbG9iID0gbmV3IEJsb2IoW3BhdGNoZWRKc10sIHsgdHlwZTogJ3RleHQvamF2YXNjcmlwdCcgfSlcbiAgICAgIGNvbnN0IGpzVXJsID0gVVJMLmNyZWF0ZU9iamVjdFVSTChqc0Jsb2IpXG5cbiAgICAgIHRyeSB7XG4gICAgICAgIC8vIER5bmFtaWMgaW1wb3J0IHRoZSBtb2R1bGVcbiAgICAgICAgY29uc3QgbW9kdWxlID0gYXdhaXQgaW1wb3J0KC8qIEB2aXRlLWlnbm9yZSAqLyBqc1VybClcblxuICAgICAgICAvLyBUaGUgbW9kdWxlIHNob3VsZCBleHBvcnQgYW4gaW5zdGFudGlhdGUgZnVuY3Rpb25cbiAgICAgICAgaWYgKHR5cGVvZiBtb2R1bGUuaW5zdGFudGlhdGUgIT09ICdmdW5jdGlvbicpIHtcbiAgICAgICAgICB0aHJvdyBuZXcgRXJyb3IoXG4gICAgICAgICAgICAnVHJhbnNwaWxlZCBtb2R1bGUgZG9lcyBub3QgZXhwb3J0IGFuIGluc3RhbnRpYXRlIGZ1bmN0aW9uLiAnICtcbiAgICAgICAgICAgICAgJ1RoaXMgbWF5IGluZGljYXRlIGEgamNvIHZlcnNpb24gbWlzbWF0Y2guJ1xuICAgICAgICAgIClcbiAgICAgICAgfVxuXG4gICAgICAgIHJldHVybiBtb2R1bGUuaW5zdGFudGlhdGUgYXMgSW5zdGFudGlhdGVGdW5jdGlvbjxUPlxuICAgICAgfSBmaW5hbGx5IHtcbiAgICAgICAgVVJMLnJldm9rZU9iamVjdFVSTChqc1VybClcbiAgICAgIH1cbiAgICB9IGZpbmFsbHkge1xuICAgICAgLy8gQ2xlYW4gdXAgYmxvYiBVUkxzXG4gICAgICBmb3IgKGNvbnN0IHVybCBvZiBqc0Jsb2JVcmxzLnZhbHVlcygpKSB7XG4gICAgICAgIFVSTC5yZXZva2VPYmplY3RVUkwodXJsKVxuICAgICAgfVxuICAgIH1cbiAgfVxuXG4gIHByaXZhdGUgYXN5bmMgaW5zdGFudGlhdGVEaXJlY3Q8VD4oXG4gICAgYnl0ZXM6IEFycmF5QnVmZmVyIHwgVWludDhBcnJheSxcbiAgICBjb21wb25lbnRJbmZvOiBQYXJzZWRDb21wb25lbnRJbmZvXG4gICk6IFByb21pc2U8QmluZGdlblJlc3VsdDxUPj4ge1xuICAgIC8vIEdldCBXQVNJIGltcG9ydHNcbiAgICBjb25zdCB7IGltcG9ydHM6IHdhc2lJbXBvcnRzLCBsb2FkZWQgfSA9IGF3YWl0IHRoaXMucG9seWZpbGwuZ2V0SW1wb3J0cyhcbiAgICAgIGNvbXBvbmVudEluZm8ucmVxdWlyZWRJbnRlcmZhY2VzLFxuICAgICAgeyB0aHJvd09uTWlzc2luZzogdHJ1ZSwgdGhyb3dPbkRlbmllZDogdHJ1ZSB9XG4gICAgKVxuXG4gICAgLy8gTWVyZ2Ugd2l0aCBhZGRpdGlvbmFsIGltcG9ydHNcbiAgICBjb25zdCBhbGxJbXBvcnRzID0ge1xuICAgICAgLi4ud2FzaUltcG9ydHMsXG4gICAgICAuLi50aGlzLm9wdGlvbnMuYWRkaXRpb25hbEltcG9ydHMsXG4gICAgfVxuXG4gICAgLy8gVHJ5IGRpcmVjdCBpbnN0YW50aWF0aW9uICh3b3JrcyBmb3Igc29tZSBjb21wb25lbnRzKVxuICAgIHRyeSB7XG4gICAgICBjb25zdCBidWZmZXIgPSBieXRlcyBpbnN0YW5jZW9mIFVpbnQ4QXJyYXkgPyBieXRlcy5idWZmZXIgOiBieXRlc1xuICAgICAgY29uc3QgcmVzdWx0OiBXZWJBc3NlbWJseS5XZWJBc3NlbWJseUluc3RhbnRpYXRlZFNvdXJjZSA9XG4gICAgICAgIGF3YWl0IFdlYkFzc2VtYmx5Lmluc3RhbnRpYXRlKFxuICAgICAgICAgIGJ1ZmZlciBhcyBBcnJheUJ1ZmZlcixcbiAgICAgICAgICBhbGxJbXBvcnRzIGFzIFdlYkFzc2VtYmx5LkltcG9ydHNcbiAgICAgICAgKVxuXG4gICAgICByZXR1cm4ge1xuICAgICAgICBleHBvcnRzOiByZXN1bHQuaW5zdGFuY2UuZXhwb3J0cyBhcyBULFxuICAgICAgICBjb21wb25lbnRJbmZvLFxuICAgICAgICBsb2FkZWRJbnRlcmZhY2VzOiBsb2FkZWQsXG4gICAgICAgIHVzZWRKY286IGZhbHNlLFxuICAgICAgICBkZXN0cm95OiAoKSA9PiB7XG4gICAgICAgICAgaWYgKHRoaXMub3duc1BvbHlmaWxsKSB7XG4gICAgICAgICAgICB0aGlzLnBvbHlmaWxsLmRlc3Ryb3koKVxuICAgICAgICAgIH1cbiAgICAgICAgfSxcbiAgICAgIH1cbiAgICB9IGNhdGNoIChlcnIpIHtcbiAgICAgIHRocm93IG5ldyBFcnJvcihcbiAgICAgICAgYERpcmVjdCBjb21wb25lbnQgaW5zdGFudGlhdGlvbiBmYWlsZWQuIGAgK1xuICAgICAgICAgIGBJbnN0YWxsIEBieXRlY29kZWFsbGlhbmNlL2pjbyBmb3IgZnVsbCBjb21wb25lbnQgbW9kZWwgc3VwcG9ydC4gYCArXG4gICAgICAgICAgYE9yaWdpbmFsIGVycm9yOiAke2VyciBpbnN0YW5jZW9mIEVycm9yID8gZXJyLm1lc3NhZ2UgOiBTdHJpbmcoZXJyKX1gXG4gICAgICApXG4gICAgfVxuICB9XG5cbiAgcHJpdmF0ZSBhc3luYyBpbnN0YW50aWF0ZUNvcmVNb2R1bGU8VD4oXG4gICAgYnl0ZXM6IEFycmF5QnVmZmVyIHwgVWludDhBcnJheSxcbiAgICBjb21wb25lbnRJbmZvOiBQYXJzZWRDb21wb25lbnRJbmZvXG4gICk6IFByb21pc2U8QmluZGdlblJlc3VsdDxUPj4ge1xuICAgIC8vIFRoaXMgaXMgYSBjb3JlIFdBU00gbW9kdWxlLCBub3QgYSBjb21wb25lbnRcbiAgICAvLyBUcnkgZGlyZWN0IGluc3RhbnRpYXRpb24gd2l0aCBhdmFpbGFibGUgaW1wb3J0c1xuXG4gICAgY29uc3QgYnVmZmVyID0gYnl0ZXMgaW5zdGFuY2VvZiBVaW50OEFycmF5ID8gYnl0ZXMuYnVmZmVyIDogYnl0ZXNcbiAgICBjb25zdCByZXN1bHQ6IFdlYkFzc2VtYmx5LldlYkFzc2VtYmx5SW5zdGFudGlhdGVkU291cmNlID1cbiAgICAgIGF3YWl0IFdlYkFzc2VtYmx5Lmluc3RhbnRpYXRlKGJ1ZmZlciBhcyBBcnJheUJ1ZmZlciwge30pXG5cbiAgICByZXR1cm4ge1xuICAgICAgZXhwb3J0czogcmVzdWx0Lmluc3RhbmNlLmV4cG9ydHMgYXMgVCxcbiAgICAgIGNvbXBvbmVudEluZm8sXG4gICAgICBsb2FkZWRJbnRlcmZhY2VzOiBbXSxcbiAgICAgIHVzZWRKY286IGZhbHNlLFxuICAgICAgZGVzdHJveTogKCkgPT4ge1xuICAgICAgICBpZiAodGhpcy5vd25zUG9seWZpbGwpIHtcbiAgICAgICAgICB0aGlzLnBvbHlmaWxsLmRlc3Ryb3koKVxuICAgICAgICB9XG4gICAgICB9LFxuICAgIH1cbiAgfVxufVxuXG4vKipcbiAqIENyZWF0ZSBhIHJ1bnRpbWUgYmluZGdlbiBpbnN0YW5jZVxuICovXG5leHBvcnQgZnVuY3Rpb24gY3JlYXRlUnVudGltZUJpbmRnZW4oXG4gIG9wdGlvbnM/OiBSdW50aW1lQmluZGdlbk9wdGlvbnNcbik6IFJ1bnRpbWVCaW5kZ2VuIHtcbiAgcmV0dXJuIG5ldyBSdW50aW1lQmluZGdlbihvcHRpb25zKVxufVxuIiwgIi8qKlxuICogUHJvdmlkZXIgcmVnaXN0cnkgd2l0aCBzZWxlY3Rpb24gYWxnb3JpdGhtXG4gKlxuICogVGhlIHJlZ2lzdHJ5IG1hbmFnZXMgcHJvdmlkZXIgZGVmaW5pdGlvbnMgYW5kIGhhbmRsZXMgYXV0b21hdGljXG4gKiBzZWxlY3Rpb24gb2YgdGhlIGJlc3QgcHJvdmlkZXIgZm9yIGVhY2ggaW50ZXJmYWNlIGJhc2VkIG9uXG4gKiBlbnZpcm9ubWVudCwgY2FwYWJpbGl0aWVzLCBhbmQgY29uZmlndXJhdGlvbi5cbiAqL1xuXG5pbXBvcnQgdHlwZSB7IFdhc2lJbnRlcmZhY2UsIFBsdWdpbkNvbmZpZyB9IGZyb20gJy4uL2NvcmUvdHlwZXMuanMnXG5pbXBvcnQgeyBmb3JtYXRJbnRlcmZhY2VTdHJpbmcsIGludGVyZmFjZUtleSB9IGZyb20gJy4uL2NvcmUvdHlwZXMuanMnXG5pbXBvcnQgdHlwZSB7XG4gIFByb3ZpZGVyLFxuICBQcm92aWRlckRlZmluaXRpb24sXG4gIFByb3ZpZGVyQ29udGV4dCxcbiAgQ2FwYWJpbGl0aWVzLFxufSBmcm9tICcuL3Byb3ZpZGVyLmpzJ1xuXG4vKipcbiAqIEJ1bmRsZSBjb25maWd1cmF0aW9uXG4gKlxuICogQSBidW5kbGUgaXMgYSBwcmVzZXQgY29uZmlndXJhdGlvbiB0aGF0IHNwZWNpZmllcyB3aGljaCBwcm92aWRlclxuICogdG8gdXNlIGZvciBlYWNoIGludGVyZmFjZS5cbiAqL1xuZXhwb3J0IGludGVyZmFjZSBCdW5kbGVDb25maWcge1xuICAvKiogQnVuZGxlIG5hbWUgKGUuZy4sICdicm93c2VyLWRlZmF1bHQnLCAnbm9kZS1kZWZhdWx0JykgKi9cbiAgbmFtZTogc3RyaW5nXG4gIC8qKiBQcm92aWRlciBtYXBwaW5nczogaW50ZXJmYWNlIGtleSAtPiBwcm92aWRlciBJRCAqL1xuICBwcm92aWRlcnM6IFJlY29yZDxzdHJpbmcsIHN0cmluZz5cbiAgLyoqIERlZmF1bHQgcG9saWN5IHNldHRpbmdzICovXG4gIHBvbGljeURlZmF1bHRzPzogUmVjb3JkPHN0cmluZywgdW5rbm93bj5cbn1cblxuLyoqXG4gKiBQcm92aWRlciBzZWxlY3Rpb24gb3ZlcnJpZGVcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBQcm92aWRlck92ZXJyaWRlIHtcbiAgLyoqIEludGVyZmFjZSB0byBvdmVycmlkZSAoZS5nLiwgJ3dhc2k6cmFuZG9tL3JhbmRvbScpICovXG4gIGludGVyZmFjZTogc3RyaW5nXG4gIC8qKiBQcm92aWRlciBJRCB0byB1c2UgKi9cbiAgcHJvdmlkZXJJZDogc3RyaW5nXG4gIC8qKiBBZGRpdGlvbmFsIGNvbmZpZ3VyYXRpb24gKi9cbiAgY29uZmlnPzogUGx1Z2luQ29uZmlnXG59XG5cbi8qKlxuICogUHJvdmlkZXIgcmVnaXN0cnkgY29uZmlndXJhdGlvblxuICovXG5leHBvcnQgaW50ZXJmYWNlIFByb3ZpZGVyUmVnaXN0cnlDb25maWcge1xuICAvKiogQmFzZSBidW5kbGUgdG8gdXNlICovXG4gIGJ1bmRsZT86IHN0cmluZyB8IEJ1bmRsZUNvbmZpZ1xuICAvKiogUGVyLWludGVyZmFjZSBvdmVycmlkZXMgKi9cbiAgb3ZlcnJpZGVzPzogUHJvdmlkZXJPdmVycmlkZVtdXG4gIC8qKiBGYWxsYmFjayB0byBwcm94eSBwcm92aWRlciBpZiBhdmFpbGFibGUgKi9cbiAgdXNlUHJveHlGYWxsYmFjaz86IGJvb2xlYW5cbiAgLyoqIEVudmlyb25tZW50IGhpbnQgKCdicm93c2VyJywgJ25vZGUnLCAnd29ya2VyJywgZXRjLikgKi9cbiAgZW52aXJvbm1lbnQ/OiBzdHJpbmdcbn1cblxuLyoqXG4gKiBTZWxlY3Rpb24gcmVzdWx0XG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgU2VsZWN0aW9uUmVzdWx0IHtcbiAgLyoqIFNlbGVjdGVkIHByb3ZpZGVyIGRlZmluaXRpb24gKi9cbiAgcHJvdmlkZXI6IFByb3ZpZGVyRGVmaW5pdGlvblxuICAvKiogUmVhc29uIGZvciBzZWxlY3Rpb24gKi9cbiAgcmVhc29uOiAnZXhwbGljaXQnIHwgJ2J1bmRsZScgfCAnYmVzdC1hdmFpbGFibGUnIHwgJ3Byb3h5LWZhbGxiYWNrJyB8ICd1bnN1cHBvcnRlZCdcbiAgLyoqIENvbmZpZ3VyYXRpb24gdG8gdXNlICovXG4gIGNvbmZpZzogUGx1Z2luQ29uZmlnXG59XG5cbi8qKlxuICogRGV0ZWN0ZWQgcnVudGltZSBlbnZpcm9ubWVudFxuICovXG5leHBvcnQgdHlwZSBFbnZpcm9ubWVudCA9ICdicm93c2VyJyB8ICdub2RlJyB8ICdkZW5vJyB8ICdidW4nIHwgJ3dvcmtlcicgfCAndW5rbm93bidcblxuLyoqXG4gKiBEZXRlY3QgdGhlIGN1cnJlbnQgcnVudGltZSBlbnZpcm9ubWVudFxuICovXG5leHBvcnQgZnVuY3Rpb24gZGV0ZWN0RW52aXJvbm1lbnQoKTogRW52aXJvbm1lbnQge1xuICAvLyBDaGVjayBmb3IgRGVub1xuICBpZiAodHlwZW9mIChnbG9iYWxUaGlzIGFzIFJlY29yZDxzdHJpbmcsIHVua25vd24+KS5EZW5vICE9PSAndW5kZWZpbmVkJykge1xuICAgIHJldHVybiAnZGVubydcbiAgfVxuXG4gIC8vIENoZWNrIGZvciBCdW5cbiAgaWYgKHR5cGVvZiAoZ2xvYmFsVGhpcyBhcyBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPikuQnVuICE9PSAndW5kZWZpbmVkJykge1xuICAgIHJldHVybiAnYnVuJ1xuICB9XG5cbiAgLy8gQ2hlY2sgZm9yIE5vZGUuanNcbiAgaWYgKFxuICAgIHR5cGVvZiAoZ2xvYmFsVGhpcyBhcyBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPikucHJvY2VzcyAhPT0gJ3VuZGVmaW5lZCcgJiZcbiAgICAoZ2xvYmFsVGhpcyBhcyBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPiAmIHsgcHJvY2Vzcz86IHsgdmVyc2lvbnM/OiB7IG5vZGU/OiBzdHJpbmcgfSB9IH0pXG4gICAgICAucHJvY2Vzcz8udmVyc2lvbnM/Lm5vZGVcbiAgKSB7XG4gICAgcmV0dXJuICdub2RlJ1xuICB9XG5cbiAgLy8gQ2hlY2sgZm9yIFdlYiBXb3JrZXJcbiAgaWYgKFxuICAgIHR5cGVvZiAoZ2xvYmFsVGhpcyBhcyBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPikuV29ya2VyR2xvYmFsU2NvcGUgIT09ICd1bmRlZmluZWQnICYmXG4gICAgZ2xvYmFsVGhpcyBpbnN0YW5jZW9mIChnbG9iYWxUaGlzIGFzIFJlY29yZDxzdHJpbmcsIHVua25vd24+ICYgeyBXb3JrZXJHbG9iYWxTY29wZT86IHsgbmV3KCk6IHVua25vd24gfSB9KS5Xb3JrZXJHbG9iYWxTY29wZSFcbiAgKSB7XG4gICAgcmV0dXJuICd3b3JrZXInXG4gIH1cblxuICAvLyBDaGVjayBmb3IgYnJvd3NlclxuICBpZiAodHlwZW9mIChnbG9iYWxUaGlzIGFzIFJlY29yZDxzdHJpbmcsIHVua25vd24+KS53aW5kb3cgIT09ICd1bmRlZmluZWQnKSB7XG4gICAgcmV0dXJuICdicm93c2VyJ1xuICB9XG5cbiAgcmV0dXJuICd1bmtub3duJ1xufVxuXG4vKipcbiAqIFByb3ZpZGVyIHJlZ2lzdHJ5XG4gKlxuICogTWFuYWdlcyBwcm92aWRlciByZWdpc3RyYXRpb24gYW5kIHNlbGVjdGlvbi5cbiAqL1xuZXhwb3J0IGNsYXNzIFByb3ZpZGVyUmVnaXN0cnkge1xuICBwcml2YXRlIGRlZmluaXRpb25zOiBNYXA8c3RyaW5nLCBQcm92aWRlckRlZmluaXRpb25bXT4gPSBuZXcgTWFwKClcbiAgcHJpdmF0ZSBidW5kbGVzOiBNYXA8c3RyaW5nLCBCdW5kbGVDb25maWc+ID0gbmV3IE1hcCgpXG4gIHByaXZhdGUgaW5zdGFuY2VzOiBNYXA8c3RyaW5nLCBQcm92aWRlcj4gPSBuZXcgTWFwKClcbiAgcHJpdmF0ZSBjb25maWc6IFByb3ZpZGVyUmVnaXN0cnlDb25maWdcbiAgcHJpdmF0ZSBlbnZpcm9ubWVudDogRW52aXJvbm1lbnRcblxuICBjb25zdHJ1Y3Rvcihjb25maWc6IFByb3ZpZGVyUmVnaXN0cnlDb25maWcgPSB7fSkge1xuICAgIHRoaXMuY29uZmlnID0gY29uZmlnXG4gICAgdGhpcy5lbnZpcm9ubWVudCA9IChjb25maWcuZW52aXJvbm1lbnQgYXMgRW52aXJvbm1lbnQpID8/IGRldGVjdEVudmlyb25tZW50KClcbiAgfVxuXG4gIC8qKlxuICAgKiBSZWdpc3RlciBhIHByb3ZpZGVyIGRlZmluaXRpb25cbiAgICovXG4gIHJlZ2lzdGVyKGRlZmluaXRpb246IFByb3ZpZGVyRGVmaW5pdGlvbik6IHZvaWQge1xuICAgIGNvbnN0IGtleSA9IHRoaXMubWFrZUludGVyZmFjZUtleShkZWZpbml0aW9uLndpdEludGVyZmFjZSlcbiAgICBjb25zdCBleGlzdGluZyA9IHRoaXMuZGVmaW5pdGlvbnMuZ2V0KGtleSkgPz8gW11cbiAgICBleGlzdGluZy5wdXNoKGRlZmluaXRpb24pXG4gICAgLy8gU29ydCBieSBwcmlvcml0eSAoaGlnaGVyIGZpcnN0KVxuICAgIGV4aXN0aW5nLnNvcnQoKGEsIGIpID0+IChiLnByaW9yaXR5ID8/IDApIC0gKGEucHJpb3JpdHkgPz8gMCkpXG4gICAgdGhpcy5kZWZpbml0aW9ucy5zZXQoa2V5LCBleGlzdGluZylcbiAgfVxuXG4gIC8qKlxuICAgKiBSZWdpc3RlciBhIGJ1bmRsZSBjb25maWd1cmF0aW9uXG4gICAqL1xuICByZWdpc3RlckJ1bmRsZShidW5kbGU6IEJ1bmRsZUNvbmZpZyk6IHZvaWQge1xuICAgIHRoaXMuYnVuZGxlcy5zZXQoYnVuZGxlLm5hbWUsIGJ1bmRsZSlcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgYWxsIHJlZ2lzdGVyZWQgcHJvdmlkZXIgSURzIGZvciBhbiBpbnRlcmZhY2VcbiAgICovXG4gIGdldFByb3ZpZGVySWRzKGlmYWNlOiBXYXNpSW50ZXJmYWNlKTogc3RyaW5nW10ge1xuICAgIGNvbnN0IGtleSA9IHRoaXMubWFrZUludGVyZmFjZUtleShpZmFjZSlcbiAgICBjb25zdCBkZWZpbml0aW9ucyA9IHRoaXMuZGVmaW5pdGlvbnMuZ2V0KGtleSkgPz8gW11cbiAgICByZXR1cm4gZGVmaW5pdGlvbnMubWFwKChkKSA9PiBkLmlkKVxuICB9XG5cbiAgLyoqXG4gICAqIEdldCBhIHNwZWNpZmljIHByb3ZpZGVyIGRlZmluaXRpb24gYnkgSURcbiAgICovXG4gIGdldERlZmluaXRpb24oaWZhY2U6IFdhc2lJbnRlcmZhY2UsIHByb3ZpZGVySWQ6IHN0cmluZyk6IFByb3ZpZGVyRGVmaW5pdGlvbiB8IHVuZGVmaW5lZCB7XG4gICAgY29uc3Qga2V5ID0gdGhpcy5tYWtlSW50ZXJmYWNlS2V5KGlmYWNlKVxuICAgIGNvbnN0IGRlZmluaXRpb25zID0gdGhpcy5kZWZpbml0aW9ucy5nZXQoa2V5KSA/PyBbXVxuICAgIHJldHVybiBkZWZpbml0aW9ucy5maW5kKChkKSA9PiBkLmlkID09PSBwcm92aWRlcklkKVxuICB9XG5cbiAgLyoqXG4gICAqIFNlbGVjdCB0aGUgYmVzdCBwcm92aWRlciBmb3IgYW4gaW50ZXJmYWNlXG4gICAqXG4gICAqIFNlbGVjdGlvbiBhbGdvcml0aG06XG4gICAqIDEuIENoZWNrIGV4cGxpY2l0IG92ZXJyaWRlc1xuICAgKiAyLiBDaGVjayBidW5kbGUgY29uZmlndXJhdGlvblxuICAgKiAzLiBGaW5kIGJlc3QgYXZhaWxhYmxlIHByb3ZpZGVyIGZvciBlbnZpcm9ubWVudFxuICAgKiA0LiBGYWxsIGJhY2sgdG8gcHJveHkgcHJvdmlkZXIgaWYgZW5hYmxlZFxuICAgKiA1LiBSZXR1cm4gdW5zdXBwb3J0ZWQgcHJvdmlkZXJcbiAgICovXG4gIHNlbGVjdChpZmFjZTogV2FzaUludGVyZmFjZSk6IFNlbGVjdGlvblJlc3VsdCB7XG4gICAgY29uc3Qga2V5ID0gdGhpcy5tYWtlSW50ZXJmYWNlS2V5KGlmYWNlKVxuICAgIGNvbnN0IGludGVyZmFjZVN0ciA9IGZvcm1hdEludGVyZmFjZVN0cmluZyhpZmFjZSlcblxuICAgIC8vIDEuIENoZWNrIGV4cGxpY2l0IG92ZXJyaWRlc1xuICAgIGNvbnN0IG92ZXJyaWRlID0gdGhpcy5jb25maWcub3ZlcnJpZGVzPy5maW5kKChvKSA9PiBvLmludGVyZmFjZSA9PT0gaW50ZXJmYWNlU3RyIHx8IG8uaW50ZXJmYWNlID09PSBrZXkpXG4gICAgaWYgKG92ZXJyaWRlKSB7XG4gICAgICBjb25zdCBkZWZpbml0aW9uID0gdGhpcy5nZXREZWZpbml0aW9uKGlmYWNlLCBvdmVycmlkZS5wcm92aWRlcklkKVxuICAgICAgaWYgKGRlZmluaXRpb24pIHtcbiAgICAgICAgcmV0dXJuIHtcbiAgICAgICAgICBwcm92aWRlcjogZGVmaW5pdGlvbixcbiAgICAgICAgICByZWFzb246ICdleHBsaWNpdCcsXG4gICAgICAgICAgY29uZmlnOiBvdmVycmlkZS5jb25maWcgPz8ge30sXG4gICAgICAgIH1cbiAgICAgIH1cbiAgICB9XG5cbiAgICAvLyAyLiBDaGVjayBidW5kbGUgY29uZmlndXJhdGlvblxuICAgIGNvbnN0IGJ1bmRsZSA9IHRoaXMuZ2V0QWN0aXZlQnVuZGxlKClcbiAgICBpZiAoYnVuZGxlKSB7XG4gICAgICBjb25zdCBwcm92aWRlcklkID0gYnVuZGxlLnByb3ZpZGVyc1trZXldID8/IGJ1bmRsZS5wcm92aWRlcnNbaW50ZXJmYWNlU3RyXVxuICAgICAgaWYgKHByb3ZpZGVySWQpIHtcbiAgICAgICAgY29uc3QgZGVmaW5pdGlvbiA9IHRoaXMuZ2V0RGVmaW5pdGlvbihpZmFjZSwgcHJvdmlkZXJJZClcbiAgICAgICAgaWYgKGRlZmluaXRpb24pIHtcbiAgICAgICAgICByZXR1cm4ge1xuICAgICAgICAgICAgcHJvdmlkZXI6IGRlZmluaXRpb24sXG4gICAgICAgICAgICByZWFzb246ICdidW5kbGUnLFxuICAgICAgICAgICAgY29uZmlnOiB7fSxcbiAgICAgICAgICB9XG4gICAgICAgIH1cbiAgICAgIH1cbiAgICB9XG5cbiAgICAvLyAzLiBGaW5kIGJlc3QgYXZhaWxhYmxlIHByb3ZpZGVyIGZvciBlbnZpcm9ubWVudFxuICAgIGNvbnN0IGRlZmluaXRpb25zID0gdGhpcy5kZWZpbml0aW9ucy5nZXQoa2V5KSA/PyBbXVxuICAgIGZvciAoY29uc3QgZGVmaW5pdGlvbiBvZiBkZWZpbml0aW9ucykge1xuICAgICAgaWYgKHRoaXMuaXNBdmFpbGFibGVJbkVudmlyb25tZW50KGRlZmluaXRpb24pKSB7XG4gICAgICAgIHJldHVybiB7XG4gICAgICAgICAgcHJvdmlkZXI6IGRlZmluaXRpb24sXG4gICAgICAgICAgcmVhc29uOiAnYmVzdC1hdmFpbGFibGUnLFxuICAgICAgICAgIGNvbmZpZzoge30sXG4gICAgICAgIH1cbiAgICAgIH1cbiAgICB9XG5cbiAgICAvLyA0LiBGYWxsIGJhY2sgdG8gcHJveHkgcHJvdmlkZXIgaWYgZW5hYmxlZFxuICAgIGlmICh0aGlzLmNvbmZpZy51c2VQcm94eUZhbGxiYWNrKSB7XG4gICAgICBjb25zdCBwcm94eURlZiA9IGRlZmluaXRpb25zLmZpbmQoKGQpID0+IGQuaWQuaW5jbHVkZXMoJ3Byb3h5JykgfHwgZC5pZC5pbmNsdWRlcygncmVtb3RlJykpXG4gICAgICBpZiAocHJveHlEZWYpIHtcbiAgICAgICAgcmV0dXJuIHtcbiAgICAgICAgICBwcm92aWRlcjogcHJveHlEZWYsXG4gICAgICAgICAgcmVhc29uOiAncHJveHktZmFsbGJhY2snLFxuICAgICAgICAgIGNvbmZpZzoge30sXG4gICAgICAgIH1cbiAgICAgIH1cbiAgICB9XG5cbiAgICAvLyA1LiBSZXR1cm4gdW5zdXBwb3J0ZWQgcHJvdmlkZXJcbiAgICByZXR1cm4ge1xuICAgICAgcHJvdmlkZXI6IHRoaXMuY3JlYXRlVW5zdXBwb3J0ZWRQcm92aWRlcihpZmFjZSksXG4gICAgICByZWFzb246ICd1bnN1cHBvcnRlZCcsXG4gICAgICBjb25maWc6IHt9LFxuICAgIH1cbiAgfVxuXG4gIC8qKlxuICAgKiBDcmVhdGUgYW5kIGluaXRpYWxpemUgYSBwcm92aWRlciBpbnN0YW5jZVxuICAgKi9cbiAgYXN5bmMgY3JlYXRlUHJvdmlkZXIoXG4gICAgaWZhY2U6IFdhc2lJbnRlcmZhY2UsXG4gICAgY3R4OiBQcm92aWRlckNvbnRleHQsXG4gICAgY29uZmlnPzogUGx1Z2luQ29uZmlnXG4gICk6IFByb21pc2U8UHJvdmlkZXI+IHtcbiAgICBjb25zdCBzZWxlY3Rpb24gPSB0aGlzLnNlbGVjdChpZmFjZSlcblxuICAgIC8vIENoZWNrIGlmIHdlIGFscmVhZHkgaGF2ZSBhbiBpbnN0YW5jZVxuICAgIGNvbnN0IGluc3RhbmNlS2V5ID0gYCR7dGhpcy5tYWtlSW50ZXJmYWNlS2V5KGlmYWNlKX06JHtzZWxlY3Rpb24ucHJvdmlkZXIuaWR9YFxuICAgIGNvbnN0IGV4aXN0aW5nID0gdGhpcy5pbnN0YW5jZXMuZ2V0KGluc3RhbmNlS2V5KVxuICAgIGlmIChleGlzdGluZyAmJiBleGlzdGluZy5zdGF0ZSA9PT0gJ3JlYWR5Jykge1xuICAgICAgcmV0dXJuIGV4aXN0aW5nXG4gICAgfVxuXG4gICAgLy8gQ3JlYXRlIG5ldyBpbnN0YW5jZVxuICAgIGNvbnN0IG1lcmdlZENvbmZpZyA9IHsgLi4uc2VsZWN0aW9uLmNvbmZpZywgLi4uY29uZmlnIH1cbiAgICBjb25zdCBwcm92aWRlciA9IHNlbGVjdGlvbi5wcm92aWRlci5mYWN0b3J5KG1lcmdlZENvbmZpZylcblxuICAgIC8vIEluaXRpYWxpemVcbiAgICBhd2FpdCBwcm92aWRlci5pbml0KGN0eClcblxuICAgIC8vIENhY2hlIGluc3RhbmNlXG4gICAgdGhpcy5pbnN0YW5jZXMuc2V0KGluc3RhbmNlS2V5LCBwcm92aWRlcilcblxuICAgIHJldHVybiBwcm92aWRlclxuICB9XG5cbiAgLyoqXG4gICAqIEdldCBhIGNhY2hlZCBwcm92aWRlciBpbnN0YW5jZSBpZiBhdmFpbGFibGVcbiAgICovXG4gIGdldEluc3RhbmNlKGlmYWNlOiBXYXNpSW50ZXJmYWNlLCBwcm92aWRlcklkPzogc3RyaW5nKTogUHJvdmlkZXIgfCB1bmRlZmluZWQge1xuICAgIGNvbnN0IGtleSA9IHRoaXMubWFrZUludGVyZmFjZUtleShpZmFjZSlcblxuICAgIGlmIChwcm92aWRlcklkKSB7XG4gICAgICByZXR1cm4gdGhpcy5pbnN0YW5jZXMuZ2V0KGAke2tleX06JHtwcm92aWRlcklkfWApXG4gICAgfVxuXG4gICAgLy8gUmV0dXJuIGFueSBjYWNoZWQgaW5zdGFuY2UgZm9yIHRoaXMgaW50ZXJmYWNlXG4gICAgZm9yIChjb25zdCBbaW5zdGFuY2VLZXksIHByb3ZpZGVyXSBvZiB0aGlzLmluc3RhbmNlcykge1xuICAgICAgaWYgKGluc3RhbmNlS2V5LnN0YXJ0c1dpdGgoYCR7a2V5fTpgKSkge1xuICAgICAgICByZXR1cm4gcHJvdmlkZXJcbiAgICAgIH1cbiAgICB9XG5cbiAgICByZXR1cm4gdW5kZWZpbmVkXG4gIH1cblxuICAvKipcbiAgICogQ2xvc2UgYWxsIHByb3ZpZGVyIGluc3RhbmNlc1xuICAgKi9cbiAgYXN5bmMgY2xvc2VBbGwoKTogUHJvbWlzZTx2b2lkPiB7XG4gICAgY29uc3QgY2xvc2VQcm9taXNlczogUHJvbWlzZTx2b2lkPltdID0gW11cblxuICAgIGZvciAoY29uc3QgcHJvdmlkZXIgb2YgdGhpcy5pbnN0YW5jZXMudmFsdWVzKCkpIHtcbiAgICAgIGlmIChwcm92aWRlci5zdGF0ZSA9PT0gJ3JlYWR5Jykge1xuICAgICAgICBjbG9zZVByb21pc2VzLnB1c2goUHJvbWlzZS5yZXNvbHZlKHByb3ZpZGVyLmNsb3NlKCkpKVxuICAgICAgfVxuICAgIH1cblxuICAgIGF3YWl0IFByb21pc2UuYWxsKGNsb3NlUHJvbWlzZXMpXG4gICAgdGhpcy5pbnN0YW5jZXMuY2xlYXIoKVxuICB9XG5cbiAgLyoqXG4gICAqIExpc3QgYWxsIHJlZ2lzdGVyZWQgaW50ZXJmYWNlc1xuICAgKi9cbiAgbGlzdEludGVyZmFjZXMoKTogV2FzaUludGVyZmFjZVtdIHtcbiAgICBjb25zdCBpbnRlcmZhY2VzOiBXYXNpSW50ZXJmYWNlW10gPSBbXVxuICAgIGZvciAoY29uc3QgZGVmaW5pdGlvbnMgb2YgdGhpcy5kZWZpbml0aW9ucy52YWx1ZXMoKSkge1xuICAgICAgY29uc3QgZmlyc3QgPSBkZWZpbml0aW9uc1swXVxuICAgICAgaWYgKGZpcnN0KSB7XG4gICAgICAgIGludGVyZmFjZXMucHVzaChmaXJzdC53aXRJbnRlcmZhY2UpXG4gICAgICB9XG4gICAgfVxuICAgIHJldHVybiBpbnRlcmZhY2VzXG4gIH1cblxuICAvKipcbiAgICogQ2hlY2sgaWYgYSBwcm92aWRlciBpcyBhdmFpbGFibGUgaW4gdGhlIGN1cnJlbnQgZW52aXJvbm1lbnRcbiAgICovXG4gIHByaXZhdGUgaXNBdmFpbGFibGVJbkVudmlyb25tZW50KGRlZmluaXRpb246IFByb3ZpZGVyRGVmaW5pdGlvbik6IGJvb2xlYW4ge1xuICAgIGlmICghZGVmaW5pdGlvbi5lbnZpcm9ubWVudHMgfHwgZGVmaW5pdGlvbi5lbnZpcm9ubWVudHMubGVuZ3RoID09PSAwKSB7XG4gICAgICAvLyBObyBlbnZpcm9ubWVudCByZXN0cmljdGlvbnNcbiAgICAgIHJldHVybiB0cnVlXG4gICAgfVxuICAgIHJldHVybiBkZWZpbml0aW9uLmVudmlyb25tZW50cy5pbmNsdWRlcyh0aGlzLmVudmlyb25tZW50KVxuICB9XG5cbiAgLyoqXG4gICAqIEdldCB0aGUgYWN0aXZlIGJ1bmRsZSBjb25maWd1cmF0aW9uXG4gICAqL1xuICBwcml2YXRlIGdldEFjdGl2ZUJ1bmRsZSgpOiBCdW5kbGVDb25maWcgfCB1bmRlZmluZWQge1xuICAgIGlmICghdGhpcy5jb25maWcuYnVuZGxlKSB7XG4gICAgICByZXR1cm4gdW5kZWZpbmVkXG4gICAgfVxuXG4gICAgaWYgKHR5cGVvZiB0aGlzLmNvbmZpZy5idW5kbGUgPT09ICdzdHJpbmcnKSB7XG4gICAgICByZXR1cm4gdGhpcy5idW5kbGVzLmdldCh0aGlzLmNvbmZpZy5idW5kbGUpXG4gICAgfVxuXG4gICAgcmV0dXJuIHRoaXMuY29uZmlnLmJ1bmRsZVxuICB9XG5cbiAgLyoqXG4gICAqIENyZWF0ZSBhbiB1bnN1cHBvcnRlZCBwcm92aWRlciBmb3IgYW4gaW50ZXJmYWNlXG4gICAqL1xuICBwcml2YXRlIGNyZWF0ZVVuc3VwcG9ydGVkUHJvdmlkZXIoaWZhY2U6IFdhc2lJbnRlcmZhY2UpOiBQcm92aWRlckRlZmluaXRpb24ge1xuICAgIHJldHVybiB7XG4gICAgICBpZDogJ3Vuc3VwcG9ydGVkJyxcbiAgICAgIHdpdEludGVyZmFjZTogaWZhY2UsXG4gICAgICBkZXNjcmlwdGlvbjogYFVuc3VwcG9ydGVkIGludGVyZmFjZTogJHtmb3JtYXRJbnRlcmZhY2VTdHJpbmcoaWZhY2UpfWAsXG4gICAgICBkZWZhdWx0Q2FwYWJpbGl0aWVzOiB7fSxcbiAgICAgIGZhY3Rvcnk6ICgpID0+IG5ldyBVbnN1cHBvcnRlZFByb3ZpZGVyKGlmYWNlKSxcbiAgICB9XG4gIH1cblxuICAvKipcbiAgICogQ3JlYXRlIGludGVyZmFjZSBrZXkgZm9yIGxvb2t1cHNcbiAgICovXG4gIHByaXZhdGUgbWFrZUludGVyZmFjZUtleShpZmFjZTogV2FzaUludGVyZmFjZSk6IHN0cmluZyB7XG4gICAgcmV0dXJuIGludGVyZmFjZUtleShpZmFjZSlcbiAgfVxufVxuXG4vKipcbiAqIFVuc3VwcG9ydGVkIHByb3ZpZGVyXG4gKlxuICogUmV0dXJuZWQgd2hlbiBubyBwcm92aWRlciBpcyBhdmFpbGFibGUgZm9yIGFuIGludGVyZmFjZS5cbiAqIEFsbCBtZXRob2RzIHRocm93IGFuIGVycm9yIGluZGljYXRpbmcgdGhlIGludGVyZmFjZSBpcyBub3Qgc3VwcG9ydGVkLlxuICovXG5jbGFzcyBVbnN1cHBvcnRlZFByb3ZpZGVyIGltcGxlbWVudHMgUHJvdmlkZXIge1xuICByZWFkb25seSBpZCA9ICd1bnN1cHBvcnRlZCdcbiAgcmVhZG9ubHkgd2l0SW50ZXJmYWNlOiBXYXNpSW50ZXJmYWNlXG4gIHJlYWRvbmx5IHN0YXRlID0gJ3JlYWR5JyBhcyBjb25zdFxuXG4gIGNvbnN0cnVjdG9yKGlmYWNlOiBXYXNpSW50ZXJmYWNlKSB7XG4gICAgdGhpcy53aXRJbnRlcmZhY2UgPSBpZmFjZVxuICB9XG5cbiAgY2FwYWJpbGl0aWVzKCk6IENhcGFiaWxpdGllcyB7XG4gICAgcmV0dXJuIHt9XG4gIH1cblxuICBpbml0KCk6IHZvaWQge1xuICAgIC8vIE5vLW9wXG4gIH1cblxuICBnZXRJbXBvcnRzKCk6IFJlY29yZDxzdHJpbmcsIHVua25vd24+IHtcbiAgICBjb25zdCBpbnRlcmZhY2VTdHIgPSBmb3JtYXRJbnRlcmZhY2VTdHJpbmcodGhpcy53aXRJbnRlcmZhY2UpXG4gICAgcmV0dXJuIG5ldyBQcm94eShcbiAgICAgIHt9LFxuICAgICAge1xuICAgICAgICBnZXQ6IChfdGFyZ2V0LCBwcm9wKSA9PiB7XG4gICAgICAgICAgcmV0dXJuICgpID0+IHtcbiAgICAgICAgICAgIHRocm93IG5ldyBFcnJvcihgSW50ZXJmYWNlIG5vdCBzdXBwb3J0ZWQ6ICR7aW50ZXJmYWNlU3RyfS4ke1N0cmluZyhwcm9wKX1gKVxuICAgICAgICAgIH1cbiAgICAgICAgfSxcbiAgICAgIH1cbiAgICApXG4gIH1cblxuICBjbG9zZSgpOiB2b2lkIHtcbiAgICAvLyBOby1vcFxuICB9XG59XG5cbi8qKlxuICogQnVpbHQtaW4gYnVuZGxlIGRlZmluaXRpb25zXG4gKi9cbmV4cG9ydCBjb25zdCBicm93c2VyRGVmYXVsdEJ1bmRsZTogQnVuZGxlQ29uZmlnID0ge1xuICBuYW1lOiAnYnJvd3Nlci1kZWZhdWx0JyxcbiAgcHJvdmlkZXJzOiB7XG4gICAgJ3dhc2k6cmFuZG9tL3JhbmRvbSc6ICdyYW5kb20uY3J5cHRvLndlYicsXG4gICAgJ3dhc2k6cmFuZG9tL2luc2VjdXJlJzogJ3JhbmRvbS5pbnNlY3VyZS5tYXRoJyxcbiAgICAnd2FzaTpyYW5kb20vaW5zZWN1cmUtc2VlZCc6ICdyYW5kb20uaW5zZWN1cmUuc2VlZGVkJyxcbiAgICAnd2FzaTpjbG9ja3MvbW9ub3RvbmljLWNsb2NrJzogJ2Nsb2Nrcy5tb25vdG9uaWMucmVhbCcsXG4gICAgJ3dhc2k6Y2xvY2tzL3dhbGwtY2xvY2snOiAnY2xvY2tzLndhbGwucmVhbCcsXG4gICAgJ3dhc2k6aW8vc3RyZWFtcyc6ICdpby5zdHJlYW1zLndlYnN0cmVhbXMnLFxuICAgICd3YXNpOmlvL3BvbGwnOiAnaW8ucG9sbC5wcm9taXNlJyxcbiAgICAnd2FzaTppby9lcnJvcic6ICdpby5lcnJvci5kZWZhdWx0JyxcbiAgICAnd2FzaTpjbGkvZW52aXJvbm1lbnQnOiAnY2xpLmVudi5icm93c2VyLWNvbmZpZycsXG4gICAgJ3dhc2k6Y2xpL3N0ZGluJzogJ2NsaS5zdGRpby5jb25zb2xlJyxcbiAgICAnd2FzaTpjbGkvc3Rkb3V0JzogJ2NsaS5zdGRpby5jb25zb2xlJyxcbiAgICAnd2FzaTpjbGkvc3RkZXJyJzogJ2NsaS5zdGRpby5jb25zb2xlJyxcbiAgICAnd2FzaTpjbGkvZXhpdCc6ICdjbGkuZXhpdC50aHJvdycsXG4gICAgJ3dhc2k6ZmlsZXN5c3RlbS90eXBlcyc6ICdmcy5vcGZzJyxcbiAgICAnd2FzaTpmaWxlc3lzdGVtL3ByZW9wZW5zJzogJ2ZzLnByZW9wZW5zLm1hbmlmZXN0JyxcbiAgICAnd2FzaTpzb2NrZXRzL25ldHdvcmsnOiAnbmV0LmRpc2FibGVkJyxcbiAgICAnd2FzaTpzb2NrZXRzL2lwLW5hbWUtbG9va3VwJzogJ2Rucy5kb2gnLFxuICAgICd3YXNpOnNvY2tldHMvdGNwJzogJ3RjcC53cy10dW5uZWwnLFxuICAgICd3YXNpOmh0dHAvb3V0Z29pbmctaGFuZGxlcic6ICdodHRwLmNsaWVudC5mZXRjaCcsXG4gICAgJ3dhc2k6aHR0cC9pbmNvbWluZy1oYW5kbGVyJzogJ2h0dHAuc2VydmVyLnNlcnZpY2V3b3JrZXInLFxuICB9LFxufVxuXG5leHBvcnQgY29uc3Qgbm9kZURlZmF1bHRCdW5kbGU6IEJ1bmRsZUNvbmZpZyA9IHtcbiAgbmFtZTogJ25vZGUtZGVmYXVsdCcsXG4gIHByb3ZpZGVyczoge1xuICAgICd3YXNpOnJhbmRvbS9yYW5kb20nOiAncmFuZG9tLmNyeXB0by5ub2RlJyxcbiAgICAnd2FzaTpyYW5kb20vaW5zZWN1cmUnOiAncmFuZG9tLmluc2VjdXJlLm1hdGgnLFxuICAgICd3YXNpOnJhbmRvbS9pbnNlY3VyZS1zZWVkJzogJ3JhbmRvbS5pbnNlY3VyZS5zZWVkZWQnLFxuICAgICd3YXNpOmNsb2Nrcy9tb25vdG9uaWMtY2xvY2snOiAnY2xvY2tzLm1vbm90b25pYy5yZWFsJyxcbiAgICAnd2FzaTpjbG9ja3Mvd2FsbC1jbG9jayc6ICdjbG9ja3Mud2FsbC5yZWFsJyxcbiAgICAnd2FzaTppby9zdHJlYW1zJzogJ2lvLnN0cmVhbXMubm9kZScsXG4gICAgJ3dhc2k6aW8vcG9sbCc6ICdpby5wb2xsLnNjaGVkdWxlcicsXG4gICAgJ3dhc2k6aW8vZXJyb3InOiAnaW8uZXJyb3IuZGVmYXVsdCcsXG4gICAgJ3dhc2k6Y2xpL2Vudmlyb25tZW50JzogJ2NsaS5lbnYubm9kZScsXG4gICAgJ3dhc2k6Y2xpL3N0ZGluJzogJ2NsaS5zdGRpby5ub2RlJyxcbiAgICAnd2FzaTpjbGkvc3Rkb3V0JzogJ2NsaS5zdGRpby5ub2RlJyxcbiAgICAnd2FzaTpjbGkvc3RkZXJyJzogJ2NsaS5zdGRpby5ub2RlJyxcbiAgICAnd2FzaTpjbGkvZXhpdCc6ICdjbGkuZXhpdC50aHJvdycsXG4gICAgJ3dhc2k6ZmlsZXN5c3RlbS90eXBlcyc6ICdmcy5ub2RlJyxcbiAgICAnd2FzaTpmaWxlc3lzdGVtL3ByZW9wZW5zJzogJ2ZzLnByZW9wZW5zLm1hbmlmZXN0JyxcbiAgICAnd2FzaTpzb2NrZXRzL25ldHdvcmsnOiAnbmV0Lm5vZGUnLFxuICAgICd3YXNpOnNvY2tldHMvaXAtbmFtZS1sb29rdXAnOiAnZG5zLm5vZGUnLFxuICAgICd3YXNpOnNvY2tldHMvdGNwJzogJ3RjcC5ub2RlJyxcbiAgICAnd2FzaTpzb2NrZXRzL3VkcCc6ICd1ZHAubm9kZScsXG4gICAgJ3dhc2k6aHR0cC9vdXRnb2luZy1oYW5kbGVyJzogJ2h0dHAuY2xpZW50LnVuZGljaScsXG4gICAgJ3dhc2k6aHR0cC9pbmNvbWluZy1oYW5kbGVyJzogJ2h0dHAuc2VydmVyLm5vZGUnLFxuICB9LFxufVxuXG5leHBvcnQgY29uc3QgZGV0ZXJtaW5pc3RpY1Rlc3RCdW5kbGU6IEJ1bmRsZUNvbmZpZyA9IHtcbiAgbmFtZTogJ2RldGVybWluaXN0aWMtdGVzdCcsXG4gIHByb3ZpZGVyczoge1xuICAgICd3YXNpOnJhbmRvbS9yYW5kb20nOiAncmFuZG9tLnJlcGxheScsXG4gICAgJ3dhc2k6cmFuZG9tL2luc2VjdXJlJzogJ3JhbmRvbS5pbnNlY3VyZS5zZWVkZWQnLFxuICAgICd3YXNpOnJhbmRvbS9pbnNlY3VyZS1zZWVkJzogJ3JhbmRvbS5pbnNlY3VyZS5zZWVkZWQnLFxuICAgICd3YXNpOmNsb2Nrcy9tb25vdG9uaWMtY2xvY2snOiAnY2xvY2tzLm1vbm90b25pYy52aXJ0dWFsJyxcbiAgICAnd2FzaTpjbG9ja3Mvd2FsbC1jbG9jayc6ICdjbG9ja3Mud2FsbC5maXhlZCcsXG4gICAgJ3dhc2k6aW8vc3RyZWFtcyc6ICdpby5zdHJlYW1zLnJpbmdidWZmZXInLFxuICAgICd3YXNpOmlvL3BvbGwnOiAnaW8ucG9sbC5zY2hlZHVsZXInLFxuICAgICd3YXNpOmlvL2Vycm9yJzogJ2lvLmVycm9yLmRlZmF1bHQnLFxuICAgICd3YXNpOmNsaS9lbnZpcm9ubWVudCc6ICdjbGkuZW52LmJyb3dzZXItY29uZmlnJyxcbiAgICAnd2FzaTpjbGkvc3RkaW4nOiAnY2xpLnN0ZGlvLmNhcHR1cmUnLFxuICAgICd3YXNpOmNsaS9zdGRvdXQnOiAnY2xpLnN0ZGlvLmNhcHR1cmUnLFxuICAgICd3YXNpOmNsaS9zdGRlcnInOiAnY2xpLnN0ZGlvLmNhcHR1cmUnLFxuICAgICd3YXNpOmNsaS9leGl0JzogJ2NsaS5leGl0LnRocm93JyxcbiAgICAnd2FzaTpmaWxlc3lzdGVtL3R5cGVzJzogJ2ZzLm1lbScsXG4gICAgJ3dhc2k6ZmlsZXN5c3RlbS9wcmVvcGVucyc6ICdmcy5wcmVvcGVucy5zdGF0aWMnLFxuICAgICd3YXNpOnNvY2tldHMvbmV0d29yayc6ICduZXQuZGlzYWJsZWQnLFxuICAgICd3YXNpOnNvY2tldHMvaXAtbmFtZS1sb29rdXAnOiAnZG5zLnN0YXRpYycsXG4gICAgJ3dhc2k6c29ja2V0cy90Y3AnOiAndGNwLnNpbXVsYXRlZCcsXG4gICAgJ3dhc2k6c29ja2V0cy91ZHAnOiAndWRwLnNpbXVsYXRlZCcsXG4gICAgJ3dhc2k6aHR0cC9vdXRnb2luZy1oYW5kbGVyJzogJ2h0dHAuY2xpZW50LnJlcGxheScsXG4gICAgJ3dhc2k6aHR0cC9pbmNvbWluZy1oYW5kbGVyJzogJ2h0dHAuc2VydmVyLmlucHJvY2VzcycsXG4gIH0sXG59XG5cbi8qKlxuICogQ3JlYXRlIGEgcHJvdmlkZXIgcmVnaXN0cnkgd2l0aCBkZWZhdWx0IGJ1bmRsZXNcbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIGNyZWF0ZVByb3ZpZGVyUmVnaXN0cnkoXG4gIGNvbmZpZzogUHJvdmlkZXJSZWdpc3RyeUNvbmZpZyA9IHt9XG4pOiBQcm92aWRlclJlZ2lzdHJ5IHtcbiAgY29uc3QgcmVnaXN0cnkgPSBuZXcgUHJvdmlkZXJSZWdpc3RyeShjb25maWcpXG5cbiAgLy8gUmVnaXN0ZXIgYnVpbHQtaW4gYnVuZGxlc1xuICByZWdpc3RyeS5yZWdpc3RlckJ1bmRsZShicm93c2VyRGVmYXVsdEJ1bmRsZSlcbiAgcmVnaXN0cnkucmVnaXN0ZXJCdW5kbGUobm9kZURlZmF1bHRCdW5kbGUpXG4gIHJlZ2lzdHJ5LnJlZ2lzdGVyQnVuZGxlKGRldGVybWluaXN0aWNUZXN0QnVuZGxlKVxuXG4gIHJldHVybiByZWdpc3RyeVxufVxuIiwgIi8qKlxuICogVW5pZmllZCByZXNvdXJjZSB0YWJsZXMgZm9yIGhhbmRsZSBtYW5hZ2VtZW50XG4gKlxuICogV0FTSSB1c2VzIGhhbmRsZXMgKHUzMiBpbnRlZ2VycykgdG8gcmVmZXJlbmNlIHJlc291cmNlcyBsaWtlIHN0cmVhbXMsXG4gKiBmaWxlcywgc29ja2V0cywgZXRjLiBUaGlzIG1vZHVsZSBwcm92aWRlcyBhIHVuaWZpZWQgd2F5IHRvIG1hbmFnZVxuICogdGhlc2UgaGFuZGxlcyBhY3Jvc3MgYWxsIHByb3ZpZGVycy5cbiAqL1xuXG5pbXBvcnQgeyBXYXNpRXJyb3IsIFdhc2lFcnJvckNvZGUgfSBmcm9tICcuLi8uLi9zaGFyZWQvZXJyb3JzLmpzJ1xuXG4vKipcbiAqIFJlc291cmNlIHR5cGVzIGZvciB0eXBlLXNhZmUgaGFuZGxlIG1hbmFnZW1lbnRcbiAqL1xuZXhwb3J0IHR5cGUgUmVzb3VyY2VUeXBlID1cbiAgfCAnc3RyZWFtLmlucHV0J1xuICB8ICdzdHJlYW0ub3V0cHV0J1xuICB8ICdwb2xsYWJsZSdcbiAgfCAnZGVzY3JpcHRvcidcbiAgfCAnZGlyZWN0b3J5J1xuICB8ICdzb2NrZXQudGNwJ1xuICB8ICdzb2NrZXQudWRwJ1xuICB8ICdzb2NrZXQubGlzdGVuZXInXG4gIHwgJ2h0dHAucmVxdWVzdCdcbiAgfCAnaHR0cC5yZXNwb25zZSdcbiAgfCAnaHR0cC5ib2R5LmluY29taW5nJ1xuICB8ICdodHRwLmJvZHkub3V0Z29pbmcnXG4gIHwgJ2h0dHAuZmllbGRzJ1xuICB8ICdkbnMucmVzb2x2ZXInXG4gIHwgJ25ldHdvcmsnXG4gIHwgJ3Rlcm1pbmFsLmlucHV0J1xuICB8ICd0ZXJtaW5hbC5vdXRwdXQnXG4gIHwgJ2Vycm9yJ1xuICB8ICdmdXR1cmUnXG5cbi8qKlxuICogUmVzb3VyY2UgZW50cnkgaW4gdGhlIHRhYmxlXG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgUmVzb3VyY2VFbnRyeTxUID0gdW5rbm93bj4ge1xuICAvKiogVGhlIHJlc291cmNlIHR5cGUgKi9cbiAgdHlwZTogUmVzb3VyY2VUeXBlXG4gIC8qKiBUaGUgYWN0dWFsIHJlc291cmNlIG9iamVjdCAqL1xuICB2YWx1ZTogVFxuICAvKiogV2hlbiB0aGUgcmVzb3VyY2Ugd2FzIGNyZWF0ZWQgKi9cbiAgY3JlYXRlZEF0OiBudW1iZXJcbiAgLyoqIFdoZXRoZXIgdGhlIHJlc291cmNlIGlzIGNsb3NlZCAqL1xuICBjbG9zZWQ6IGJvb2xlYW5cbiAgLyoqIE9wdGlvbmFsIHBhcmVudCBoYW5kbGUgKGZvciBoaWVyYXJjaGljYWwgcmVzb3VyY2VzKSAqL1xuICBwYXJlbnQ/OiBudW1iZXJcbiAgLyoqIE9wdGlvbmFsIG1ldGFkYXRhICovXG4gIG1ldGFkYXRhPzogUmVjb3JkPHN0cmluZywgdW5rbm93bj5cbn1cblxuLyoqXG4gKiBIYW5kbGUgYWxsb2NhdGlvbiByZXN1bHRcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBIYW5kbGVBbGxvY2F0aW9uIHtcbiAgLyoqIFRoZSBhbGxvY2F0ZWQgaGFuZGxlICovXG4gIGhhbmRsZTogbnVtYmVyXG4gIC8qKiBGdW5jdGlvbiB0byByZWxlYXNlIHRoZSBoYW5kbGUgKi9cbiAgcmVsZWFzZTogKCkgPT4gdm9pZFxufVxuXG4vKipcbiAqIFJlc291cmNlIHRhYmxlIHN0YXRpc3RpY3NcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBSZXNvdXJjZVN0YXRzIHtcbiAgLyoqIFRvdGFsIGhhbmRsZXMgYWxsb2NhdGVkICovXG4gIHRvdGFsQWxsb2NhdGVkOiBudW1iZXJcbiAgLyoqIEN1cnJlbnRseSBhY3RpdmUgaGFuZGxlcyAqL1xuICBhY3RpdmVDb3VudDogbnVtYmVyXG4gIC8qKiBIYW5kbGVzIGJ5IHR5cGUgKi9cbiAgYnlUeXBlOiBSZWNvcmQ8UmVzb3VyY2VUeXBlLCBudW1iZXI+XG4gIC8qKiBQZWFrIGFjdGl2ZSBjb3VudCAqL1xuICBwZWFrQ291bnQ6IG51bWJlclxufVxuXG4vKipcbiAqIFJlc291cmNlIHRhYmxlIGZvciBtYW5hZ2luZyBXQVNJIGhhbmRsZXNcbiAqXG4gKiBQcm92aWRlcyB0eXBlLXNhZmUgaGFuZGxlIGFsbG9jYXRpb24gYW5kIGxvb2t1cCB3aXRoIHN1cHBvcnQgZm9yOlxuICogLSBUeXBlIGNoZWNraW5nIG9uIGFjY2Vzc1xuICogLSBEb3VibGUtY2xvc2UgZGV0ZWN0aW9uXG4gKiAtIFVzZS1hZnRlci1jbG9zZSBkZXRlY3Rpb25cbiAqIC0gSGFuZGxlIHJlY3ljbGluZ1xuICogLSBTdGF0aXN0aWNzIHRyYWNraW5nXG4gKi9cbmV4cG9ydCBjbGFzcyBSZXNvdXJjZVRhYmxlIHtcbiAgcHJpdmF0ZSBlbnRyaWVzOiBNYXA8bnVtYmVyLCBSZXNvdXJjZUVudHJ5PiA9IG5ldyBNYXAoKVxuICBwcml2YXRlIG5leHRIYW5kbGU6IG51bWJlciA9IDFcbiAgcHJpdmF0ZSBmcmVlSGFuZGxlczogbnVtYmVyW10gPSBbXVxuICBwcml2YXRlIHN0YXRzOiBSZXNvdXJjZVN0YXRzID0ge1xuICAgIHRvdGFsQWxsb2NhdGVkOiAwLFxuICAgIGFjdGl2ZUNvdW50OiAwLFxuICAgIGJ5VHlwZToge30gYXMgUmVjb3JkPFJlc291cmNlVHlwZSwgbnVtYmVyPixcbiAgICBwZWFrQ291bnQ6IDAsXG4gIH1cblxuICAvKipcbiAgICogQWxsb2NhdGUgYSBuZXcgaGFuZGxlIGZvciBhIHJlc291cmNlXG4gICAqL1xuICBhbGxvY2F0ZTxUPih0eXBlOiBSZXNvdXJjZVR5cGUsIHZhbHVlOiBULCBtZXRhZGF0YT86IFJlY29yZDxzdHJpbmcsIHVua25vd24+KTogbnVtYmVyIHtcbiAgICAvLyBSZXVzZSBhIGZyZWVkIGhhbmRsZSBpZiBhdmFpbGFibGVcbiAgICBsZXQgaGFuZGxlOiBudW1iZXJcbiAgICBpZiAodGhpcy5mcmVlSGFuZGxlcy5sZW5ndGggPiAwKSB7XG4gICAgICBoYW5kbGUgPSB0aGlzLmZyZWVIYW5kbGVzLnBvcCgpIVxuICAgIH0gZWxzZSB7XG4gICAgICBoYW5kbGUgPSB0aGlzLm5leHRIYW5kbGUrK1xuICAgIH1cblxuICAgIGNvbnN0IGVudHJ5OiBSZXNvdXJjZUVudHJ5PFQ+ID0ge1xuICAgICAgdHlwZSxcbiAgICAgIHZhbHVlLFxuICAgICAgY3JlYXRlZEF0OiBEYXRlLm5vdygpLFxuICAgICAgY2xvc2VkOiBmYWxzZSxcbiAgICB9XG5cbiAgICBpZiAobWV0YWRhdGEgIT09IHVuZGVmaW5lZCkge1xuICAgICAgZW50cnkubWV0YWRhdGEgPSBtZXRhZGF0YVxuICAgIH1cblxuICAgIHRoaXMuZW50cmllcy5zZXQoaGFuZGxlLCBlbnRyeSlcblxuICAgIC8vIFVwZGF0ZSBzdGF0c1xuICAgIHRoaXMuc3RhdHMudG90YWxBbGxvY2F0ZWQrK1xuICAgIHRoaXMuc3RhdHMuYWN0aXZlQ291bnQrK1xuICAgIHRoaXMuc3RhdHMuYnlUeXBlW3R5cGVdID0gKHRoaXMuc3RhdHMuYnlUeXBlW3R5cGVdID8/IDApICsgMVxuICAgIGlmICh0aGlzLnN0YXRzLmFjdGl2ZUNvdW50ID4gdGhpcy5zdGF0cy5wZWFrQ291bnQpIHtcbiAgICAgIHRoaXMuc3RhdHMucGVha0NvdW50ID0gdGhpcy5zdGF0cy5hY3RpdmVDb3VudFxuICAgIH1cblxuICAgIHJldHVybiBoYW5kbGVcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgYSByZXNvdXJjZSBieSBoYW5kbGVcbiAgICpcbiAgICogQHRocm93cyBXYXNpRXJyb3IgaWYgaGFuZGxlIGlzIGludmFsaWQgb3IgcmVzb3VyY2UgaXMgY2xvc2VkXG4gICAqL1xuICBnZXQ8VD4oaGFuZGxlOiBudW1iZXIsIGV4cGVjdGVkVHlwZT86IFJlc291cmNlVHlwZSk6IFQge1xuICAgIGNvbnN0IGVudHJ5ID0gdGhpcy5lbnRyaWVzLmdldChoYW5kbGUpXG5cbiAgICBpZiAoIWVudHJ5KSB7XG4gICAgICB0aHJvdyBuZXcgV2FzaUVycm9yKFdhc2lFcnJvckNvZGUuSW52YWxpZCwgYEludmFsaWQgaGFuZGxlOiAke2hhbmRsZX1gKVxuICAgIH1cblxuICAgIGlmIChlbnRyeS5jbG9zZWQpIHtcbiAgICAgIHRocm93IG5ldyBXYXNpRXJyb3IoV2FzaUVycm9yQ29kZS5JbnZhbGlkLCBgSGFuZGxlIGFscmVhZHkgY2xvc2VkOiAke2hhbmRsZX1gKVxuICAgIH1cblxuICAgIGlmIChleHBlY3RlZFR5cGUgJiYgZW50cnkudHlwZSAhPT0gZXhwZWN0ZWRUeXBlKSB7XG4gICAgICB0aHJvdyBuZXcgV2FzaUVycm9yKFxuICAgICAgICBXYXNpRXJyb3JDb2RlLkludmFsaWQsXG4gICAgICAgIGBIYW5kbGUgdHlwZSBtaXNtYXRjaDogZXhwZWN0ZWQgJHtleHBlY3RlZFR5cGV9LCBnb3QgJHtlbnRyeS50eXBlfWBcbiAgICAgIClcbiAgICB9XG5cbiAgICByZXR1cm4gZW50cnkudmFsdWUgYXMgVFxuICB9XG5cbiAgLyoqXG4gICAqIFRyeSB0byBnZXQgYSByZXNvdXJjZSBieSBoYW5kbGVcbiAgICpcbiAgICogUmV0dXJucyB1bmRlZmluZWQgaWYgaGFuZGxlIGlzIGludmFsaWQgb3IgcmVzb3VyY2UgaXMgY2xvc2VkXG4gICAqL1xuICB0cnlHZXQ8VD4oaGFuZGxlOiBudW1iZXIsIGV4cGVjdGVkVHlwZT86IFJlc291cmNlVHlwZSk6IFQgfCB1bmRlZmluZWQge1xuICAgIHRyeSB7XG4gICAgICByZXR1cm4gdGhpcy5nZXQ8VD4oaGFuZGxlLCBleHBlY3RlZFR5cGUpXG4gICAgfSBjYXRjaCB7XG4gICAgICByZXR1cm4gdW5kZWZpbmVkXG4gICAgfVxuICB9XG5cbiAgLyoqXG4gICAqIEdldCB0aGUgZW50cnkgZm9yIGEgaGFuZGxlXG4gICAqL1xuICBnZXRFbnRyeShoYW5kbGU6IG51bWJlcik6IFJlc291cmNlRW50cnkgfCB1bmRlZmluZWQge1xuICAgIHJldHVybiB0aGlzLmVudHJpZXMuZ2V0KGhhbmRsZSlcbiAgfVxuXG4gIC8qKlxuICAgKiBDaGVjayBpZiBhIGhhbmRsZSBpcyB2YWxpZCBhbmQgbm90IGNsb3NlZFxuICAgKi9cbiAgaXNWYWxpZChoYW5kbGU6IG51bWJlciwgZXhwZWN0ZWRUeXBlPzogUmVzb3VyY2VUeXBlKTogYm9vbGVhbiB7XG4gICAgY29uc3QgZW50cnkgPSB0aGlzLmVudHJpZXMuZ2V0KGhhbmRsZSlcbiAgICBpZiAoIWVudHJ5IHx8IGVudHJ5LmNsb3NlZCkge1xuICAgICAgcmV0dXJuIGZhbHNlXG4gICAgfVxuICAgIGlmIChleHBlY3RlZFR5cGUgJiYgZW50cnkudHlwZSAhPT0gZXhwZWN0ZWRUeXBlKSB7XG4gICAgICByZXR1cm4gZmFsc2VcbiAgICB9XG4gICAgcmV0dXJuIHRydWVcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgdGhlIHR5cGUgb2YgYSBoYW5kbGVcbiAgICovXG4gIGdldFR5cGUoaGFuZGxlOiBudW1iZXIpOiBSZXNvdXJjZVR5cGUgfCB1bmRlZmluZWQge1xuICAgIHJldHVybiB0aGlzLmVudHJpZXMuZ2V0KGhhbmRsZSk/LnR5cGVcbiAgfVxuXG4gIC8qKlxuICAgKiBDbG9zZSBhIHJlc291cmNlIGhhbmRsZVxuICAgKlxuICAgKiBBZnRlciBjbG9zaW5nLCB0aGUgaGFuZGxlIGlzIG1hcmtlZCBhcyBpbnZhbGlkIGFuZCB3aWxsIGJlIHJlY3ljbGVkLlxuICAgKiBDbG9zaW5nIGFuIGFscmVhZHktY2xvc2VkIGhhbmRsZSBpcyBzYWZlIChuby1vcCkuXG4gICAqXG4gICAqIEByZXR1cm5zIHRydWUgaWYgdGhlIHJlc291cmNlIHdhcyBjbG9zZWQsIGZhbHNlIGlmIGFscmVhZHkgY2xvc2VkXG4gICAqL1xuICBjbG9zZShoYW5kbGU6IG51bWJlcik6IGJvb2xlYW4ge1xuICAgIGNvbnN0IGVudHJ5ID0gdGhpcy5lbnRyaWVzLmdldChoYW5kbGUpXG5cbiAgICBpZiAoIWVudHJ5KSB7XG4gICAgICAvLyBIYW5kbGUgbmV2ZXIgZXhpc3RlZCAtIHRyZWF0IGFzIHN1Y2Nlc3NcbiAgICAgIHJldHVybiBmYWxzZVxuICAgIH1cblxuICAgIGlmIChlbnRyeS5jbG9zZWQpIHtcbiAgICAgIC8vIEFscmVhZHkgY2xvc2VkIC0gc2FmZSwganVzdCByZXR1cm4gZmFsc2VcbiAgICAgIHJldHVybiBmYWxzZVxuICAgIH1cblxuICAgIGVudHJ5LmNsb3NlZCA9IHRydWVcblxuICAgIC8vIFVwZGF0ZSBzdGF0c1xuICAgIHRoaXMuc3RhdHMuYWN0aXZlQ291bnQtLVxuICAgIHRoaXMuc3RhdHMuYnlUeXBlW2VudHJ5LnR5cGVdID0gKHRoaXMuc3RhdHMuYnlUeXBlW2VudHJ5LnR5cGVdID8/IDEpIC0gMVxuXG4gICAgLy8gU2NoZWR1bGUgaGFuZGxlIGZvciByZWN5Y2xpbmdcbiAgICB0aGlzLmZyZWVIYW5kbGVzLnB1c2goaGFuZGxlKVxuXG4gICAgcmV0dXJuIHRydWVcbiAgfVxuXG4gIC8qKlxuICAgKiBDbG9zZSBhIHJlc291cmNlIGFuZCBjYWxsIGl0cyBjbGVhbnVwIGZ1bmN0aW9uXG4gICAqL1xuICBhc3luYyBjbG9zZVdpdGhDbGVhbnVwKFxuICAgIGhhbmRsZTogbnVtYmVyLFxuICAgIGNsZWFudXA6ICh2YWx1ZTogdW5rbm93bikgPT4gdm9pZCB8IFByb21pc2U8dm9pZD5cbiAgKTogUHJvbWlzZTxib29sZWFuPiB7XG4gICAgY29uc3QgZW50cnkgPSB0aGlzLmVudHJpZXMuZ2V0KGhhbmRsZSlcblxuICAgIGlmICghZW50cnkgfHwgZW50cnkuY2xvc2VkKSB7XG4gICAgICByZXR1cm4gZmFsc2VcbiAgICB9XG5cbiAgICB0cnkge1xuICAgICAgYXdhaXQgY2xlYW51cChlbnRyeS52YWx1ZSlcbiAgICB9IGZpbmFsbHkge1xuICAgICAgdGhpcy5jbG9zZShoYW5kbGUpXG4gICAgfVxuXG4gICAgcmV0dXJuIHRydWVcbiAgfVxuXG4gIC8qKlxuICAgKiBVcGRhdGUgdGhlIHZhbHVlIG9mIGEgcmVzb3VyY2VcbiAgICovXG4gIHVwZGF0ZTxUPihoYW5kbGU6IG51bWJlciwgdmFsdWU6IFQpOiB2b2lkIHtcbiAgICBjb25zdCBlbnRyeSA9IHRoaXMuZW50cmllcy5nZXQoaGFuZGxlKVxuXG4gICAgaWYgKCFlbnRyeSkge1xuICAgICAgdGhyb3cgbmV3IFdhc2lFcnJvcihXYXNpRXJyb3JDb2RlLkludmFsaWQsIGBJbnZhbGlkIGhhbmRsZTogJHtoYW5kbGV9YClcbiAgICB9XG5cbiAgICBpZiAoZW50cnkuY2xvc2VkKSB7XG4gICAgICB0aHJvdyBuZXcgV2FzaUVycm9yKFdhc2lFcnJvckNvZGUuSW52YWxpZCwgYEhhbmRsZSBhbHJlYWR5IGNsb3NlZDogJHtoYW5kbGV9YClcbiAgICB9XG5cbiAgICBlbnRyeS52YWx1ZSA9IHZhbHVlXG4gIH1cblxuICAvKipcbiAgICogVXBkYXRlIG1ldGFkYXRhIGZvciBhIHJlc291cmNlXG4gICAqL1xuICB1cGRhdGVNZXRhZGF0YShoYW5kbGU6IG51bWJlciwgbWV0YWRhdGE6IFJlY29yZDxzdHJpbmcsIHVua25vd24+KTogdm9pZCB7XG4gICAgY29uc3QgZW50cnkgPSB0aGlzLmVudHJpZXMuZ2V0KGhhbmRsZSlcblxuICAgIGlmICghZW50cnkpIHtcbiAgICAgIHRocm93IG5ldyBXYXNpRXJyb3IoV2FzaUVycm9yQ29kZS5JbnZhbGlkLCBgSW52YWxpZCBoYW5kbGU6ICR7aGFuZGxlfWApXG4gICAgfVxuXG4gICAgZW50cnkubWV0YWRhdGEgPSB7IC4uLmVudHJ5Lm1ldGFkYXRhLCAuLi5tZXRhZGF0YSB9XG4gIH1cblxuICAvKipcbiAgICogU2V0IHRoZSBwYXJlbnQgaGFuZGxlIGZvciBhIHJlc291cmNlXG4gICAqL1xuICBzZXRQYXJlbnQoaGFuZGxlOiBudW1iZXIsIHBhcmVudDogbnVtYmVyKTogdm9pZCB7XG4gICAgY29uc3QgZW50cnkgPSB0aGlzLmVudHJpZXMuZ2V0KGhhbmRsZSlcblxuICAgIGlmICghZW50cnkpIHtcbiAgICAgIHRocm93IG5ldyBXYXNpRXJyb3IoV2FzaUVycm9yQ29kZS5JbnZhbGlkLCBgSW52YWxpZCBoYW5kbGU6ICR7aGFuZGxlfWApXG4gICAgfVxuXG4gICAgZW50cnkucGFyZW50ID0gcGFyZW50XG4gIH1cblxuICAvKipcbiAgICogR2V0IGFsbCBoYW5kbGVzIG9mIGEgc3BlY2lmaWMgdHlwZVxuICAgKi9cbiAgZ2V0SGFuZGxlc0J5VHlwZSh0eXBlOiBSZXNvdXJjZVR5cGUpOiBudW1iZXJbXSB7XG4gICAgY29uc3QgaGFuZGxlczogbnVtYmVyW10gPSBbXVxuICAgIGZvciAoY29uc3QgW2hhbmRsZSwgZW50cnldIG9mIHRoaXMuZW50cmllcykge1xuICAgICAgaWYgKGVudHJ5LnR5cGUgPT09IHR5cGUgJiYgIWVudHJ5LmNsb3NlZCkge1xuICAgICAgICBoYW5kbGVzLnB1c2goaGFuZGxlKVxuICAgICAgfVxuICAgIH1cbiAgICByZXR1cm4gaGFuZGxlc1xuICB9XG5cbiAgLyoqXG4gICAqIEdldCBhbGwgY2hpbGQgaGFuZGxlcyBvZiBhIHBhcmVudFxuICAgKi9cbiAgZ2V0Q2hpbGRyZW4ocGFyZW50OiBudW1iZXIpOiBudW1iZXJbXSB7XG4gICAgY29uc3QgY2hpbGRyZW46IG51bWJlcltdID0gW11cbiAgICBmb3IgKGNvbnN0IFtoYW5kbGUsIGVudHJ5XSBvZiB0aGlzLmVudHJpZXMpIHtcbiAgICAgIGlmIChlbnRyeS5wYXJlbnQgPT09IHBhcmVudCAmJiAhZW50cnkuY2xvc2VkKSB7XG4gICAgICAgIGNoaWxkcmVuLnB1c2goaGFuZGxlKVxuICAgICAgfVxuICAgIH1cbiAgICByZXR1cm4gY2hpbGRyZW5cbiAgfVxuXG4gIC8qKlxuICAgKiBDbG9zZSBhbGwgY2hpbGQgaGFuZGxlcyBvZiBhIHBhcmVudFxuICAgKi9cbiAgY2xvc2VDaGlsZHJlbihwYXJlbnQ6IG51bWJlcik6IHZvaWQge1xuICAgIGNvbnN0IGNoaWxkcmVuID0gdGhpcy5nZXRDaGlsZHJlbihwYXJlbnQpXG4gICAgZm9yIChjb25zdCBjaGlsZCBvZiBjaGlsZHJlbikge1xuICAgICAgdGhpcy5jbG9zZShjaGlsZClcbiAgICB9XG4gIH1cblxuICAvKipcbiAgICogR2V0IHN0YXRpc3RpY3MgYWJvdXQgdGhlIHJlc291cmNlIHRhYmxlXG4gICAqL1xuICBnZXRTdGF0cygpOiBSZXNvdXJjZVN0YXRzIHtcbiAgICByZXR1cm4geyAuLi50aGlzLnN0YXRzIH1cbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgYWxsIGFjdGl2ZSBoYW5kbGVzIChmb3IgZGVidWdnaW5nKVxuICAgKi9cbiAgZ2V0QWN0aXZlSGFuZGxlcygpOiBBcnJheTx7IGhhbmRsZTogbnVtYmVyOyB0eXBlOiBSZXNvdXJjZVR5cGU7IGNyZWF0ZWRBdDogbnVtYmVyIH0+IHtcbiAgICBjb25zdCBhY3RpdmU6IEFycmF5PHsgaGFuZGxlOiBudW1iZXI7IHR5cGU6IFJlc291cmNlVHlwZTsgY3JlYXRlZEF0OiBudW1iZXIgfT4gPSBbXVxuICAgIGZvciAoY29uc3QgW2hhbmRsZSwgZW50cnldIG9mIHRoaXMuZW50cmllcykge1xuICAgICAgaWYgKCFlbnRyeS5jbG9zZWQpIHtcbiAgICAgICAgYWN0aXZlLnB1c2goe1xuICAgICAgICAgIGhhbmRsZSxcbiAgICAgICAgICB0eXBlOiBlbnRyeS50eXBlLFxuICAgICAgICAgIGNyZWF0ZWRBdDogZW50cnkuY3JlYXRlZEF0LFxuICAgICAgICB9KVxuICAgICAgfVxuICAgIH1cbiAgICByZXR1cm4gYWN0aXZlXG4gIH1cblxuICAvKipcbiAgICogQ2xvc2UgYWxsIHJlc291cmNlc1xuICAgKi9cbiAgY2xvc2VBbGwoKTogdm9pZCB7XG4gICAgZm9yIChjb25zdCBoYW5kbGUgb2YgdGhpcy5lbnRyaWVzLmtleXMoKSkge1xuICAgICAgdGhpcy5jbG9zZShoYW5kbGUpXG4gICAgfVxuICB9XG5cbiAgLyoqXG4gICAqIENsZWFyIHRoZSB0YWJsZSBjb21wbGV0ZWx5IChmb3IgdGVzdGluZylcbiAgICovXG4gIGNsZWFyKCk6IHZvaWQge1xuICAgIHRoaXMuZW50cmllcy5jbGVhcigpXG4gICAgdGhpcy5mcmVlSGFuZGxlcyA9IFtdXG4gICAgdGhpcy5uZXh0SGFuZGxlID0gMVxuICAgIHRoaXMuc3RhdHMgPSB7XG4gICAgICB0b3RhbEFsbG9jYXRlZDogMCxcbiAgICAgIGFjdGl2ZUNvdW50OiAwLFxuICAgICAgYnlUeXBlOiB7fSBhcyBSZWNvcmQ8UmVzb3VyY2VUeXBlLCBudW1iZXI+LFxuICAgICAgcGVha0NvdW50OiAwLFxuICAgIH1cbiAgfVxufVxuXG4vKipcbiAqIFR5cGVkIHJlc291cmNlIGhhbmRsZSB3cmFwcGVyXG4gKlxuICogUHJvdmlkZXMgYSB0eXBlLXNhZmUgd2F5IHRvIHdvcmsgd2l0aCBoYW5kbGVzLlxuICovXG5leHBvcnQgY2xhc3MgVHlwZWRIYW5kbGU8VCwgVHlwZSBleHRlbmRzIFJlc291cmNlVHlwZSA9IFJlc291cmNlVHlwZT4ge1xuICBjb25zdHJ1Y3RvcihcbiAgICBwcml2YXRlIHJlYWRvbmx5IHRhYmxlOiBSZXNvdXJjZVRhYmxlLFxuICAgIHByaXZhdGUgcmVhZG9ubHkgaGFuZGxlOiBudW1iZXIsXG4gICAgcHJpdmF0ZSByZWFkb25seSB0eXBlOiBUeXBlXG4gICkge31cblxuICAvKipcbiAgICogR2V0IHRoZSB1bmRlcmx5aW5nIGhhbmRsZSB2YWx1ZVxuICAgKi9cbiAgZ2V0IGlkKCk6IG51bWJlciB7XG4gICAgcmV0dXJuIHRoaXMuaGFuZGxlXG4gIH1cblxuICAvKipcbiAgICogR2V0IHRoZSByZXNvdXJjZSB2YWx1ZVxuICAgKi9cbiAgZ2V0KCk6IFQge1xuICAgIHJldHVybiB0aGlzLnRhYmxlLmdldDxUPih0aGlzLmhhbmRsZSwgdGhpcy50eXBlKVxuICB9XG5cbiAgLyoqXG4gICAqIFRyeSB0byBnZXQgdGhlIHJlc291cmNlIHZhbHVlXG4gICAqL1xuICB0cnlHZXQoKTogVCB8IHVuZGVmaW5lZCB7XG4gICAgcmV0dXJuIHRoaXMudGFibGUudHJ5R2V0PFQ+KHRoaXMuaGFuZGxlLCB0aGlzLnR5cGUpXG4gIH1cblxuICAvKipcbiAgICogQ2hlY2sgaWYgdGhlIGhhbmRsZSBpcyB2YWxpZFxuICAgKi9cbiAgaXNWYWxpZCgpOiBib29sZWFuIHtcbiAgICByZXR1cm4gdGhpcy50YWJsZS5pc1ZhbGlkKHRoaXMuaGFuZGxlLCB0aGlzLnR5cGUpXG4gIH1cblxuICAvKipcbiAgICogQ2xvc2UgdGhlIGhhbmRsZVxuICAgKi9cbiAgY2xvc2UoKTogYm9vbGVhbiB7XG4gICAgcmV0dXJuIHRoaXMudGFibGUuY2xvc2UodGhpcy5oYW5kbGUpXG4gIH1cblxuICAvKipcbiAgICogVXBkYXRlIHRoZSByZXNvdXJjZSB2YWx1ZVxuICAgKi9cbiAgdXBkYXRlKHZhbHVlOiBUKTogdm9pZCB7XG4gICAgdGhpcy50YWJsZS51cGRhdGUodGhpcy5oYW5kbGUsIHZhbHVlKVxuICB9XG59XG5cbi8qKlxuICogU3RyZWFtLXNwZWNpZmljIHJlc291cmNlIHdyYXBwZXJcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBTdHJlYW1SZXNvdXJjZSB7XG4gIC8qKiBSZWFkIGJ5dGVzIGZyb20gdGhlIHN0cmVhbSAqL1xuICByZWFkPyhsZW5ndGg6IG51bWJlcik6IFByb21pc2U8VWludDhBcnJheSB8IG51bGw+XG4gIC8qKiBXcml0ZSBieXRlcyB0byB0aGUgc3RyZWFtICovXG4gIHdyaXRlPyhkYXRhOiBVaW50OEFycmF5KTogUHJvbWlzZTxudW1iZXI+XG4gIC8qKiBDaGVjayBpZiBzdHJlYW0gaXMgcmVhZGFibGUgKi9cbiAgaXNSZWFkYWJsZT8oKTogYm9vbGVhblxuICAvKiogQ2hlY2sgaWYgc3RyZWFtIGlzIHdyaXRhYmxlICovXG4gIGlzV3JpdGFibGU/KCk6IGJvb2xlYW5cbiAgLyoqIEZsdXNoIHRoZSBzdHJlYW0gKi9cbiAgZmx1c2g/KCk6IFByb21pc2U8dm9pZD5cbiAgLyoqIENsb3NlIHRoZSBzdHJlYW0gKi9cbiAgY2xvc2UoKTogdm9pZCB8IFByb21pc2U8dm9pZD5cbn1cblxuLyoqXG4gKiBQb2xsYWJsZSByZXNvdXJjZSB3cmFwcGVyXG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgUG9sbGFibGVSZXNvdXJjZSB7XG4gIC8qKiBDaGVjayBpZiByZWFkeSB3aXRob3V0IGJsb2NraW5nICovXG4gIHJlYWR5KCk6IGJvb2xlYW5cbiAgLyoqIFdhaXQgdW50aWwgcmVhZHkgKi9cbiAgYmxvY2soKTogUHJvbWlzZTx2b2lkPlxufVxuXG4vKipcbiAqIENyZWF0ZSBhIHBvbGxhYmxlIHRoYXQgcmVzb2x2ZXMgaW1tZWRpYXRlbHlcbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIGNyZWF0ZVJlYWR5UG9sbGFibGUoKTogUG9sbGFibGVSZXNvdXJjZSB7XG4gIHJldHVybiB7XG4gICAgcmVhZHk6ICgpID0+IHRydWUsXG4gICAgYmxvY2s6ICgpID0+IFByb21pc2UucmVzb2x2ZSgpLFxuICB9XG59XG5cbi8qKlxuICogQ3JlYXRlIGEgcG9sbGFibGUgZnJvbSBhIHByb21pc2VcbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIGNyZWF0ZVByb21pc2VQb2xsYWJsZShwcm9taXNlOiBQcm9taXNlPHZvaWQ+KTogUG9sbGFibGVSZXNvdXJjZSB7XG4gIGxldCByZXNvbHZlZCA9IGZhbHNlXG4gIHByb21pc2UudGhlbigoKSA9PiB7XG4gICAgcmVzb2x2ZWQgPSB0cnVlXG4gIH0pXG5cbiAgcmV0dXJuIHtcbiAgICByZWFkeTogKCkgPT4gcmVzb2x2ZWQsXG4gICAgYmxvY2s6ICgpID0+IHByb21pc2UsXG4gIH1cbn1cblxuLyoqXG4gKiBHbG9iYWwgcmVzb3VyY2UgdGFibGVcbiAqXG4gKiBUaGlzIGlzIHRoZSBkZWZhdWx0IHRhYmxlIHVzZWQgYnkgYWxsIHByb3ZpZGVycy5cbiAqL1xuZXhwb3J0IGNvbnN0IGdsb2JhbFJlc291cmNlVGFibGUgPSBuZXcgUmVzb3VyY2VUYWJsZSgpXG4iLCAiLyoqXG4gKiBFbmhhbmNlZCBwb2xpY3kgbW9kdWxlIHdpdGggcXVvdGFzLCByZWRhY3Rpb24sIGFuZCBmZWF0dXJlIHRvZ2dsZXNcbiAqXG4gKiBUaGlzIGV4dGVuZHMgdGhlIGNvcmUgcG9saWN5IHdpdGggYWRkaXRpb25hbCBjYXBhYmlsaXRpZXM6XG4gKiAtIFJhdGUgbGltaXRpbmcgYW5kIHF1b3Rhc1xuICogLSBTZW5zaXRpdmUgZGF0YSByZWRhY3Rpb25cbiAqIC0gRmVhdHVyZSBmbGFnc1xuICogLSBSZXNvdXJjZSBsaW1pdHNcbiAqL1xuXG5pbXBvcnQgdHlwZSB7IFdhc2lJbnRlcmZhY2UsIFBvbGljeSwgUGx1Z2luQ29uZmlnIH0gZnJvbSAnLi4vY29yZS90eXBlcy5qcydcbmltcG9ydCB7IHBhcnNlSW50ZXJmYWNlU3RyaW5nLCBpbnRlcmZhY2VLZXkgfSBmcm9tICcuLi9jb3JlL3R5cGVzLmpzJ1xuXG4vKipcbiAqIFF1b3RhIGNvbmZpZ3VyYXRpb24gZm9yIHJhdGUgbGltaXRpbmdcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBRdW90YUNvbmZpZyB7XG4gIC8qKiBNYXhpbXVtIG9wZXJhdGlvbnMgcGVyIHRpbWUgd2luZG93ICovXG4gIG1heE9wcz86IG51bWJlclxuICAvKiogVGltZSB3aW5kb3cgaW4gbWlsbGlzZWNvbmRzICovXG4gIHdpbmRvd01zPzogbnVtYmVyXG4gIC8qKiBNYXhpbXVtIGJ5dGVzIHBlciB0aW1lIHdpbmRvdyAqL1xuICBtYXhCeXRlcz86IG51bWJlclxuICAvKiogTWF4aW11bSBjb25jdXJyZW50IGNvbm5lY3Rpb25zICovXG4gIG1heENvbm5lY3Rpb25zPzogbnVtYmVyXG4gIC8qKiBNYXhpbXVtIG9wZW4gZmlsZSBkZXNjcmlwdG9ycyAqL1xuICBtYXhPcGVuRmlsZXM/OiBudW1iZXJcbiAgLyoqIE1heGltdW0gbWVtb3J5IHVzYWdlIGluIGJ5dGVzICovXG4gIG1heE1lbW9yeT86IG51bWJlclxufVxuXG4vKipcbiAqIFJlZGFjdGlvbiBydWxlcyBmb3Igc2Vuc2l0aXZlIGRhdGFcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBSZWRhY3Rpb25Db25maWcge1xuICAvKiogRW52aXJvbm1lbnQgdmFyaWFibGUgcGF0dGVybnMgdG8gcmVkYWN0ICovXG4gIGVudlBhdHRlcm5zPzogUmVnRXhwW11cbiAgLyoqIENvbmZpZyBrZXkgcGF0dGVybnMgdG8gcmVkYWN0ICovXG4gIGNvbmZpZ1BhdHRlcm5zPzogUmVnRXhwW11cbiAgLyoqIEhlYWRlciBwYXR0ZXJucyB0byByZWRhY3QgKi9cbiAgaGVhZGVyUGF0dGVybnM/OiBSZWdFeHBbXVxuICAvKiogUGF0aCBwYXR0ZXJucyB0byByZWRhY3QgZnJvbSBsb2dzICovXG4gIHBhdGhQYXR0ZXJucz86IFJlZ0V4cFtdXG4gIC8qKiBDdXN0b20gcmVkYWN0aW9uIGZ1bmN0aW9uICovXG4gIGN1c3RvbT86IChrZXk6IHN0cmluZywgdmFsdWU6IHN0cmluZykgPT4gc3RyaW5nIHwgdW5kZWZpbmVkXG59XG5cbi8qKlxuICogRmVhdHVyZSB0b2dnbGUgY29uZmlndXJhdGlvblxuICovXG5leHBvcnQgaW50ZXJmYWNlIEZlYXR1cmVUb2dnbGVzIHtcbiAgLyoqIEVuYWJsZS9kaXNhYmxlIGZpbGVzeXN0ZW0gYWNjZXNzICovXG4gIGZpbGVzeXN0ZW0/OiBib29sZWFuXG4gIC8qKiBFbmFibGUvZGlzYWJsZSBuZXR3b3JrIGFjY2VzcyAqL1xuICBuZXR3b3JrPzogYm9vbGVhblxuICAvKiogRW5hYmxlL2Rpc2FibGUgZW52aXJvbm1lbnQgdmFyaWFibGUgYWNjZXNzICovXG4gIGVudj86IGJvb2xlYW5cbiAgLyoqIEVuYWJsZS9kaXNhYmxlIHN0YW5kYXJkIEkvTyAqL1xuICBzdGRpbz86IGJvb2xlYW5cbiAgLyoqIEVuYWJsZS9kaXNhYmxlIHJhbmRvbSBudW1iZXIgZ2VuZXJhdGlvbiAqL1xuICByYW5kb20/OiBib29sZWFuXG4gIC8qKiBFbmFibGUvZGlzYWJsZSBjbG9jayBhY2Nlc3MgKi9cbiAgY2xvY2tzPzogYm9vbGVhblxuICAvKiogRW5hYmxlL2Rpc2FibGUgc29ja2V0cyAqL1xuICBzb2NrZXRzPzogYm9vbGVhblxuICAvKiogRW5hYmxlL2Rpc2FibGUgSFRUUCAqL1xuICBodHRwPzogYm9vbGVhblxuICAvKiogQ3VzdG9tIGZlYXR1cmUgZmxhZ3MgKi9cbiAgW2tleTogc3RyaW5nXTogYm9vbGVhbiB8IHVuZGVmaW5lZFxufVxuXG4vKipcbiAqIE5ldHdvcmsgcG9saWN5IGNvbmZpZ3VyYXRpb25cbiAqL1xuZXhwb3J0IGludGVyZmFjZSBOZXR3b3JrUG9saWN5IHtcbiAgLyoqIEFsbG93ZWQgZGVzdGluYXRpb24gaG9zdHMgKGhvc3RuYW1lIG9yIElQKSAqL1xuICBhbGxvd2VkSG9zdHM/OiBzdHJpbmdbXVxuICAvKiogQWxsb3dlZCBkZXN0aW5hdGlvbiBwb3J0cyAqL1xuICBhbGxvd2VkUG9ydHM/OiBudW1iZXJbXVxuICAvKiogQWxsb3dlZCBDSURSIHJhbmdlcyAqL1xuICBhbGxvd2VkQ2lkcnM/OiBzdHJpbmdbXVxuICAvKiogRGVuaWVkIGhvc3RzICh0YWtlcyBwcmVjZWRlbmNlKSAqL1xuICBkZW5pZWRIb3N0cz86IHN0cmluZ1tdXG4gIC8qKiBXaGV0aGVyIHRvIGFsbG93IGFsbCBkZXN0aW5hdGlvbnMgKi9cbiAgYWxsb3dBbGw/OiBib29sZWFuXG4gIC8qKiBNYXhpbXVtIG91dGJvdW5kIGNvbm5lY3Rpb25zICovXG4gIG1heENvbm5lY3Rpb25zPzogbnVtYmVyXG4gIC8qKiBDb25uZWN0aW9uIHRpbWVvdXQgaW4gbWlsbGlzZWNvbmRzICovXG4gIHRpbWVvdXRNcz86IG51bWJlclxufVxuXG4vKipcbiAqIEZpbGVzeXN0ZW0gcG9saWN5IGNvbmZpZ3VyYXRpb25cbiAqL1xuZXhwb3J0IGludGVyZmFjZSBGaWxlc3lzdGVtUG9saWN5IHtcbiAgLyoqIFByZS1vcGVuZWQgZGlyZWN0b3JpZXMgKi9cbiAgcHJlb3BlbnM/OiBBcnJheTx7XG4gICAgZ3Vlc3Q6IHN0cmluZ1xuICAgIGhvc3Q/OiBzdHJpbmdcbiAgICBwZXJtaXNzaW9ucz86ICdyZWFkJyB8ICd3cml0ZScgfCAncmVhZC13cml0ZSdcbiAgfT5cbiAgLyoqIFdoZXRoZXIgdG8gZm9sbG93IHN5bWxpbmtzICovXG4gIGZvbGxvd1N5bWxpbmtzPzogYm9vbGVhblxuICAvKiogTWF4aW11bSBmaWxlIHNpemUgaW4gYnl0ZXMgKi9cbiAgbWF4RmlsZVNpemU/OiBudW1iZXJcbiAgLyoqIE1heGltdW0gdG90YWwgZGlzayB1c2FnZSAqL1xuICBtYXhEaXNrVXNhZ2U/OiBudW1iZXJcbiAgLyoqIERlbmllZCBmaWxlIHBhdHRlcm5zICovXG4gIGRlbmllZFBhdHRlcm5zPzogUmVnRXhwW11cbn1cblxuLyoqXG4gKiBIVFRQIHBvbGljeSBjb25maWd1cmF0aW9uXG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgSHR0cFBvbGljeSB7XG4gIC8qKiBBbGxvd2VkIHJlcXVlc3QgbWV0aG9kcyAqL1xuICBhbGxvd2VkTWV0aG9kcz86IHN0cmluZ1tdXG4gIC8qKiBBbGxvd2VkIGRlc3RpbmF0aW9uIG9yaWdpbnMgKi9cbiAgYWxsb3dlZE9yaWdpbnM/OiBzdHJpbmdbXVxuICAvKiogSGVhZGVycyB0byBhZGQgdG8gYWxsIHJlcXVlc3RzICovXG4gIGFkZEhlYWRlcnM/OiBSZWNvcmQ8c3RyaW5nLCBzdHJpbmc+XG4gIC8qKiBIZWFkZXJzIHRvIHJlbW92ZSBmcm9tIHJlc3BvbnNlcyAqL1xuICBzdHJpcFJlc3BvbnNlSGVhZGVycz86IHN0cmluZ1tdXG4gIC8qKiBNYXhpbXVtIHJlcXVlc3QgYm9keSBzaXplICovXG4gIG1heFJlcXVlc3RCb2R5U2l6ZT86IG51bWJlclxuICAvKiogTWF4aW11bSByZXNwb25zZSBib2R5IHNpemUgKi9cbiAgbWF4UmVzcG9uc2VCb2R5U2l6ZT86IG51bWJlclxuICAvKiogUmVxdWVzdCB0aW1lb3V0IGluIG1pbGxpc2Vjb25kcyAqL1xuICB0aW1lb3V0TXM/OiBudW1iZXJcbn1cblxuLyoqXG4gKiBFbmhhbmNlZCBwb2xpY3kgY29uZmlndXJhdGlvblxuICovXG5leHBvcnQgaW50ZXJmYWNlIEVuaGFuY2VkUG9saWN5Q29uZmlnIHtcbiAgLyoqIERlZmF1bHQgYmVoYXZpb3IgZm9yIGludGVyZmFjZXMgbm90IGV4cGxpY2l0bHkgY29uZmlndXJlZCAqL1xuICBkZWZhdWx0QWxsb3c/OiBib29sZWFuXG4gIC8qKiBJbnRlcmZhY2VzIHRoYXQgYXJlIGV4cGxpY2l0bHkgYWxsb3dlZCAqL1xuICBhbGxvdz86IEFycmF5PFdhc2lJbnRlcmZhY2UgfCBzdHJpbmc+XG4gIC8qKiBJbnRlcmZhY2VzIHRoYXQgYXJlIGV4cGxpY2l0bHkgZGVuaWVkICovXG4gIGRlbnk/OiBBcnJheTxXYXNpSW50ZXJmYWNlIHwgc3RyaW5nPlxuICAvKiogRmVhdHVyZSB0b2dnbGVzICovXG4gIGZlYXR1cmVzPzogRmVhdHVyZVRvZ2dsZXNcbiAgLyoqIFF1b3RhIGNvbmZpZ3VyYXRpb24gKi9cbiAgcXVvdGFzPzogUXVvdGFDb25maWdcbiAgLyoqIFJlZGFjdGlvbiBydWxlcyAqL1xuICByZWRhY3Rpb24/OiBSZWRhY3Rpb25Db25maWdcbiAgLyoqIE5ldHdvcmsgcG9saWN5ICovXG4gIG5ldHdvcms/OiBOZXR3b3JrUG9saWN5XG4gIC8qKiBGaWxlc3lzdGVtIHBvbGljeSAqL1xuICBmaWxlc3lzdGVtPzogRmlsZXN5c3RlbVBvbGljeVxuICAvKiogSFRUUCBwb2xpY3kgKi9cbiAgaHR0cD86IEh0dHBQb2xpY3lcbiAgLyoqIEVudmlyb25tZW50IHZhcmlhYmxlcyB0byBleHBvc2UgKi9cbiAgZW52PzogUmVjb3JkPHN0cmluZywgc3RyaW5nPiB8IGJvb2xlYW5cbiAgLyoqIENvbW1hbmQgbGluZSBhcmd1bWVudHMgKi9cbiAgYXJncz86IHN0cmluZ1tdIHwgYm9vbGVhblxufVxuXG4vKipcbiAqIFF1b3RhIHRyYWNrZXIgZm9yIHJhdGUgbGltaXRpbmdcbiAqL1xuZXhwb3J0IGNsYXNzIFF1b3RhVHJhY2tlciB7XG4gIHByaXZhdGUgcmVhZG9ubHkgY29uZmlnOiBRdW90YUNvbmZpZ1xuICBwcml2YXRlIG9wQ291bnQ6IG51bWJlciA9IDBcbiAgcHJpdmF0ZSBieXRlQ291bnQ6IG51bWJlciA9IDBcbiAgcHJpdmF0ZSBjb25uZWN0aW9uQ291bnQ6IG51bWJlciA9IDBcbiAgcHJpdmF0ZSBvcGVuRmlsZUNvdW50OiBudW1iZXIgPSAwXG4gIHByaXZhdGUgd2luZG93U3RhcnQ6IG51bWJlciA9IERhdGUubm93KClcblxuICBjb25zdHJ1Y3Rvcihjb25maWc6IFF1b3RhQ29uZmlnID0ge30pIHtcbiAgICB0aGlzLmNvbmZpZyA9IGNvbmZpZ1xuICB9XG5cbiAgLyoqXG4gICAqIENoZWNrIGlmIGFuIG9wZXJhdGlvbiBpcyBhbGxvd2VkXG4gICAqL1xuICBjaGVja09wKCk6IGJvb2xlYW4ge1xuICAgIHRoaXMubWF5YmVSZXNldFdpbmRvdygpXG5cbiAgICBpZiAodGhpcy5jb25maWcubWF4T3BzICE9PSB1bmRlZmluZWQgJiYgdGhpcy5vcENvdW50ID49IHRoaXMuY29uZmlnLm1heE9wcykge1xuICAgICAgcmV0dXJuIGZhbHNlXG4gICAgfVxuXG4gICAgcmV0dXJuIHRydWVcbiAgfVxuXG4gIC8qKlxuICAgKiBSZWNvcmQgYW4gb3BlcmF0aW9uXG4gICAqL1xuICByZWNvcmRPcCgpOiB2b2lkIHtcbiAgICB0aGlzLm1heWJlUmVzZXRXaW5kb3coKVxuICAgIHRoaXMub3BDb3VudCsrXG4gIH1cblxuICAvKipcbiAgICogQ2hlY2sgaWYgYnl0ZXMgdHJhbnNmZXIgaXMgYWxsb3dlZFxuICAgKi9cbiAgY2hlY2tCeXRlcyhjb3VudDogbnVtYmVyKTogYm9vbGVhbiB7XG4gICAgdGhpcy5tYXliZVJlc2V0V2luZG93KClcblxuICAgIGlmICh0aGlzLmNvbmZpZy5tYXhCeXRlcyAhPT0gdW5kZWZpbmVkICYmIHRoaXMuYnl0ZUNvdW50ICsgY291bnQgPiB0aGlzLmNvbmZpZy5tYXhCeXRlcykge1xuICAgICAgcmV0dXJuIGZhbHNlXG4gICAgfVxuXG4gICAgcmV0dXJuIHRydWVcbiAgfVxuXG4gIC8qKlxuICAgKiBSZWNvcmQgYnl0ZXMgdHJhbnNmZXJyZWRcbiAgICovXG4gIHJlY29yZEJ5dGVzKGNvdW50OiBudW1iZXIpOiB2b2lkIHtcbiAgICB0aGlzLm1heWJlUmVzZXRXaW5kb3coKVxuICAgIHRoaXMuYnl0ZUNvdW50ICs9IGNvdW50XG4gIH1cblxuICAvKipcbiAgICogQ2hlY2sgaWYgYSBuZXcgY29ubmVjdGlvbiBpcyBhbGxvd2VkXG4gICAqL1xuICBjaGVja0Nvbm5lY3Rpb24oKTogYm9vbGVhbiB7XG4gICAgaWYgKHRoaXMuY29uZmlnLm1heENvbm5lY3Rpb25zICE9PSB1bmRlZmluZWQgJiYgdGhpcy5jb25uZWN0aW9uQ291bnQgPj0gdGhpcy5jb25maWcubWF4Q29ubmVjdGlvbnMpIHtcbiAgICAgIHJldHVybiBmYWxzZVxuICAgIH1cbiAgICByZXR1cm4gdHJ1ZVxuICB9XG5cbiAgLyoqXG4gICAqIFJlY29yZCBhIGNvbm5lY3Rpb24gb3BlbmVkXG4gICAqL1xuICByZWNvcmRDb25uZWN0aW9uT3BlbigpOiB2b2lkIHtcbiAgICB0aGlzLmNvbm5lY3Rpb25Db3VudCsrXG4gIH1cblxuICAvKipcbiAgICogUmVjb3JkIGEgY29ubmVjdGlvbiBjbG9zZWRcbiAgICovXG4gIHJlY29yZENvbm5lY3Rpb25DbG9zZSgpOiB2b2lkIHtcbiAgICB0aGlzLmNvbm5lY3Rpb25Db3VudCA9IE1hdGgubWF4KDAsIHRoaXMuY29ubmVjdGlvbkNvdW50IC0gMSlcbiAgfVxuXG4gIC8qKlxuICAgKiBDaGVjayBpZiBvcGVuaW5nIGEgZmlsZSBpcyBhbGxvd2VkXG4gICAqL1xuICBjaGVja09wZW5GaWxlKCk6IGJvb2xlYW4ge1xuICAgIGlmICh0aGlzLmNvbmZpZy5tYXhPcGVuRmlsZXMgIT09IHVuZGVmaW5lZCAmJiB0aGlzLm9wZW5GaWxlQ291bnQgPj0gdGhpcy5jb25maWcubWF4T3BlbkZpbGVzKSB7XG4gICAgICByZXR1cm4gZmFsc2VcbiAgICB9XG4gICAgcmV0dXJuIHRydWVcbiAgfVxuXG4gIC8qKlxuICAgKiBSZWNvcmQgYSBmaWxlIG9wZW5lZFxuICAgKi9cbiAgcmVjb3JkRmlsZU9wZW4oKTogdm9pZCB7XG4gICAgdGhpcy5vcGVuRmlsZUNvdW50KytcbiAgfVxuXG4gIC8qKlxuICAgKiBSZWNvcmQgYSBmaWxlIGNsb3NlZFxuICAgKi9cbiAgcmVjb3JkRmlsZUNsb3NlKCk6IHZvaWQge1xuICAgIHRoaXMub3BlbkZpbGVDb3VudCA9IE1hdGgubWF4KDAsIHRoaXMub3BlbkZpbGVDb3VudCAtIDEpXG4gIH1cblxuICAvKipcbiAgICogR2V0IGN1cnJlbnQgcXVvdGEgdXNhZ2VcbiAgICovXG4gIGdldFVzYWdlKCk6IHtcbiAgICBvcHM6IG51bWJlclxuICAgIGJ5dGVzOiBudW1iZXJcbiAgICBjb25uZWN0aW9uczogbnVtYmVyXG4gICAgb3BlbkZpbGVzOiBudW1iZXJcbiAgfSB7XG4gICAgdGhpcy5tYXliZVJlc2V0V2luZG93KClcbiAgICByZXR1cm4ge1xuICAgICAgb3BzOiB0aGlzLm9wQ291bnQsXG4gICAgICBieXRlczogdGhpcy5ieXRlQ291bnQsXG4gICAgICBjb25uZWN0aW9uczogdGhpcy5jb25uZWN0aW9uQ291bnQsXG4gICAgICBvcGVuRmlsZXM6IHRoaXMub3BlbkZpbGVDb3VudCxcbiAgICB9XG4gIH1cblxuICAvKipcbiAgICogUmVzZXQgdGhlIHRpbWUgd2luZG93IGlmIG5lZWRlZFxuICAgKi9cbiAgcHJpdmF0ZSBtYXliZVJlc2V0V2luZG93KCk6IHZvaWQge1xuICAgIGNvbnN0IG5vdyA9IERhdGUubm93KClcbiAgICBjb25zdCB3aW5kb3dNcyA9IHRoaXMuY29uZmlnLndpbmRvd01zID8/IDYwMDAwXG5cbiAgICBpZiAobm93IC0gdGhpcy53aW5kb3dTdGFydCA+PSB3aW5kb3dNcykge1xuICAgICAgdGhpcy5vcENvdW50ID0gMFxuICAgICAgdGhpcy5ieXRlQ291bnQgPSAwXG4gICAgICB0aGlzLndpbmRvd1N0YXJ0ID0gbm93XG4gICAgfVxuICB9XG59XG5cbi8qKlxuICogUmVkYWN0b3IgZm9yIHNlbnNpdGl2ZSBkYXRhXG4gKi9cbmV4cG9ydCBjbGFzcyBSZWRhY3RvciB7XG4gIHByaXZhdGUgcmVhZG9ubHkgY29uZmlnOiBSZWRhY3Rpb25Db25maWdcblxuICBjb25zdHJ1Y3Rvcihjb25maWc6IFJlZGFjdGlvbkNvbmZpZyA9IHt9KSB7XG4gICAgdGhpcy5jb25maWcgPSBjb25maWdcbiAgfVxuXG4gIC8qKlxuICAgKiBSZWRhY3QgYW4gZW52aXJvbm1lbnQgdmFyaWFibGUgdmFsdWVcbiAgICovXG4gIHJlZGFjdEVudihrZXk6IHN0cmluZywgdmFsdWU6IHN0cmluZyk6IHN0cmluZyB7XG4gICAgaWYgKHRoaXMuY29uZmlnLmN1c3RvbSkge1xuICAgICAgY29uc3QgcmVzdWx0ID0gdGhpcy5jb25maWcuY3VzdG9tKGtleSwgdmFsdWUpXG4gICAgICBpZiAocmVzdWx0ICE9PSB1bmRlZmluZWQpIHtcbiAgICAgICAgcmV0dXJuIHJlc3VsdFxuICAgICAgfVxuICAgIH1cblxuICAgIGZvciAoY29uc3QgcGF0dGVybiBvZiB0aGlzLmNvbmZpZy5lbnZQYXR0ZXJucyA/PyBbXSkge1xuICAgICAgaWYgKHBhdHRlcm4udGVzdChrZXkpKSB7XG4gICAgICAgIHJldHVybiAnW1JFREFDVEVEXSdcbiAgICAgIH1cbiAgICB9XG5cbiAgICByZXR1cm4gdmFsdWVcbiAgfVxuXG4gIC8qKlxuICAgKiBSZWRhY3QgYSBjb25maWcgdmFsdWVcbiAgICovXG4gIHJlZGFjdENvbmZpZyhrZXk6IHN0cmluZywgdmFsdWU6IHN0cmluZyk6IHN0cmluZyB7XG4gICAgaWYgKHRoaXMuY29uZmlnLmN1c3RvbSkge1xuICAgICAgY29uc3QgcmVzdWx0ID0gdGhpcy5jb25maWcuY3VzdG9tKGtleSwgdmFsdWUpXG4gICAgICBpZiAocmVzdWx0ICE9PSB1bmRlZmluZWQpIHtcbiAgICAgICAgcmV0dXJuIHJlc3VsdFxuICAgICAgfVxuICAgIH1cblxuICAgIGZvciAoY29uc3QgcGF0dGVybiBvZiB0aGlzLmNvbmZpZy5jb25maWdQYXR0ZXJucyA/PyBbXSkge1xuICAgICAgaWYgKHBhdHRlcm4udGVzdChrZXkpKSB7XG4gICAgICAgIHJldHVybiAnW1JFREFDVEVEXSdcbiAgICAgIH1cbiAgICB9XG5cbiAgICByZXR1cm4gdmFsdWVcbiAgfVxuXG4gIC8qKlxuICAgKiBSZWRhY3QgYSBoZWFkZXIgdmFsdWVcbiAgICovXG4gIHJlZGFjdEhlYWRlcihuYW1lOiBzdHJpbmcsIHZhbHVlOiBzdHJpbmcpOiBzdHJpbmcge1xuICAgIGlmICh0aGlzLmNvbmZpZy5jdXN0b20pIHtcbiAgICAgIGNvbnN0IHJlc3VsdCA9IHRoaXMuY29uZmlnLmN1c3RvbShuYW1lLCB2YWx1ZSlcbiAgICAgIGlmIChyZXN1bHQgIT09IHVuZGVmaW5lZCkge1xuICAgICAgICByZXR1cm4gcmVzdWx0XG4gICAgICB9XG4gICAgfVxuXG4gICAgZm9yIChjb25zdCBwYXR0ZXJuIG9mIHRoaXMuY29uZmlnLmhlYWRlclBhdHRlcm5zID8/IFtdKSB7XG4gICAgICBpZiAocGF0dGVybi50ZXN0KG5hbWUpKSB7XG4gICAgICAgIHJldHVybiAnW1JFREFDVEVEXSdcbiAgICAgIH1cbiAgICB9XG5cbiAgICByZXR1cm4gdmFsdWVcbiAgfVxuXG4gIC8qKlxuICAgKiBSZWRhY3QgYSBwYXRoIGZvciBsb2dnaW5nXG4gICAqL1xuICByZWRhY3RQYXRoKHBhdGg6IHN0cmluZyk6IHN0cmluZyB7XG4gICAgZm9yIChjb25zdCBwYXR0ZXJuIG9mIHRoaXMuY29uZmlnLnBhdGhQYXR0ZXJucyA/PyBbXSkge1xuICAgICAgaWYgKHBhdHRlcm4udGVzdChwYXRoKSkge1xuICAgICAgICByZXR1cm4gJ1tSRURBQ1RFRCBQQVRIXSdcbiAgICAgIH1cbiAgICB9XG5cbiAgICByZXR1cm4gcGF0aFxuICB9XG5cbiAgLyoqXG4gICAqIFJlZGFjdCBlbnZpcm9ubWVudCB2YXJpYWJsZXMgb2JqZWN0XG4gICAqL1xuICByZWRhY3RFbnZPYmplY3QoZW52OiBSZWNvcmQ8c3RyaW5nLCBzdHJpbmc+KTogUmVjb3JkPHN0cmluZywgc3RyaW5nPiB7XG4gICAgY29uc3QgcmVzdWx0OiBSZWNvcmQ8c3RyaW5nLCBzdHJpbmc+ID0ge31cbiAgICBmb3IgKGNvbnN0IFtrZXksIHZhbHVlXSBvZiBPYmplY3QuZW50cmllcyhlbnYpKSB7XG4gICAgICByZXN1bHRba2V5XSA9IHRoaXMucmVkYWN0RW52KGtleSwgdmFsdWUpXG4gICAgfVxuICAgIHJldHVybiByZXN1bHRcbiAgfVxuXG4gIC8qKlxuICAgKiBSZWRhY3QgaGVhZGVycyBvYmplY3RcbiAgICovXG4gIHJlZGFjdEhlYWRlcnMoaGVhZGVyczogUmVjb3JkPHN0cmluZywgc3RyaW5nPik6IFJlY29yZDxzdHJpbmcsIHN0cmluZz4ge1xuICAgIGNvbnN0IHJlc3VsdDogUmVjb3JkPHN0cmluZywgc3RyaW5nPiA9IHt9XG4gICAgZm9yIChjb25zdCBba2V5LCB2YWx1ZV0gb2YgT2JqZWN0LmVudHJpZXMoaGVhZGVycykpIHtcbiAgICAgIHJlc3VsdFtrZXldID0gdGhpcy5yZWRhY3RIZWFkZXIoa2V5LCB2YWx1ZSlcbiAgICB9XG4gICAgcmV0dXJuIHJlc3VsdFxuICB9XG59XG5cbi8qKlxuICogRGVmYXVsdCByZWRhY3Rpb24gcGF0dGVybnMgZm9yIHNlbnNpdGl2ZSBkYXRhXG4gKi9cbmV4cG9ydCBjb25zdCBkZWZhdWx0UmVkYWN0aW9uUGF0dGVybnM6IFJlZGFjdGlvbkNvbmZpZyA9IHtcbiAgZW52UGF0dGVybnM6IFtcbiAgICAvcGFzc3dvcmQvaSxcbiAgICAvc2VjcmV0L2ksXG4gICAgL2FwaVtfLV0/a2V5L2ksXG4gICAgL3Rva2VuL2ksXG4gICAgL2F1dGgvaSxcbiAgICAvY3JlZGVudGlhbC9pLFxuICAgIC9wcml2YXRlW18tXT9rZXkvaSxcbiAgXSxcbiAgY29uZmlnUGF0dGVybnM6IFtcbiAgICAvcGFzc3dvcmQvaSxcbiAgICAvc2VjcmV0L2ksXG4gICAgL2tleS9pLFxuICAgIC90b2tlbi9pLFxuICBdLFxuICBoZWFkZXJQYXR0ZXJuczogW1xuICAgIC9hdXRob3JpemF0aW9uL2ksXG4gICAgL2Nvb2tpZS9pLFxuICAgIC94LWFwaS1rZXkvaSxcbiAgICAveC1hdXRoLXRva2VuL2ksXG4gIF0sXG59XG5cbi8qKlxuICogRW5oYW5jZWQgY29uZmlndXJhYmxlIHBvbGljeVxuICovXG5leHBvcnQgY2xhc3MgRW5oYW5jZWRQb2xpY3kgaW1wbGVtZW50cyBQb2xpY3kge1xuICBwcml2YXRlIHJlYWRvbmx5IGNvbmZpZzogRW5oYW5jZWRQb2xpY3lDb25maWdcbiAgcHJpdmF0ZSByZWFkb25seSBhbGxvd1NldDogU2V0PHN0cmluZz5cbiAgcHJpdmF0ZSByZWFkb25seSBkZW55U2V0OiBTZXQ8c3RyaW5nPlxuICBwcml2YXRlIHJlYWRvbmx5IHF1b3RhVHJhY2tlcjogUXVvdGFUcmFja2VyXG4gIHByaXZhdGUgcmVhZG9ubHkgcmVkYWN0b3I6IFJlZGFjdG9yXG5cbiAgY29uc3RydWN0b3IoY29uZmlnOiBFbmhhbmNlZFBvbGljeUNvbmZpZyA9IHt9KSB7XG4gICAgdGhpcy5jb25maWcgPSBjb25maWdcbiAgICB0aGlzLmFsbG93U2V0ID0gbmV3IFNldCgpXG4gICAgdGhpcy5kZW55U2V0ID0gbmV3IFNldCgpXG4gICAgdGhpcy5xdW90YVRyYWNrZXIgPSBuZXcgUXVvdGFUcmFja2VyKGNvbmZpZy5xdW90YXMpXG4gICAgdGhpcy5yZWRhY3RvciA9IG5ldyBSZWRhY3Rvcihjb25maWcucmVkYWN0aW9uID8/IGRlZmF1bHRSZWRhY3Rpb25QYXR0ZXJucylcblxuICAgIC8vIEJ1aWxkIGFsbG93IHNldFxuICAgIGZvciAoY29uc3QgaWZhY2Ugb2YgY29uZmlnLmFsbG93ID8/IFtdKSB7XG4gICAgICBjb25zdCBwYXJzZWQgPSB0eXBlb2YgaWZhY2UgPT09ICdzdHJpbmcnID8gcGFyc2VJbnRlcmZhY2VTdHJpbmcoaWZhY2UpIDogaWZhY2VcbiAgICAgIHRoaXMuYWxsb3dTZXQuYWRkKHRoaXMubWFrZUtleShwYXJzZWQpKVxuICAgIH1cblxuICAgIC8vIEJ1aWxkIGRlbnkgc2V0XG4gICAgZm9yIChjb25zdCBpZmFjZSBvZiBjb25maWcuZGVueSA/PyBbXSkge1xuICAgICAgY29uc3QgcGFyc2VkID0gdHlwZW9mIGlmYWNlID09PSAnc3RyaW5nJyA/IHBhcnNlSW50ZXJmYWNlU3RyaW5nKGlmYWNlKSA6IGlmYWNlXG4gICAgICB0aGlzLmRlbnlTZXQuYWRkKHRoaXMubWFrZUtleShwYXJzZWQpKVxuICAgIH1cbiAgfVxuXG4gIC8qKlxuICAgKiBDaGVjayBpZiBhbiBpbnRlcmZhY2UgaXMgYWxsb3dlZFxuICAgKi9cbiAgYWxsb3coaWZhY2U6IFdhc2lJbnRlcmZhY2UpOiBib29sZWFuIHtcbiAgICBjb25zdCBrZXkgPSB0aGlzLm1ha2VLZXkoaWZhY2UpXG5cbiAgICAvLyBDaGVjayBleHBsaWNpdCBkZW55IGZpcnN0XG4gICAgaWYgKHRoaXMuZGVueVNldC5oYXMoa2V5KSkge1xuICAgICAgcmV0dXJuIGZhbHNlXG4gICAgfVxuXG4gICAgLy8gQ2hlY2sgZmVhdHVyZSB0b2dnbGVzXG4gICAgaWYgKCF0aGlzLmNoZWNrRmVhdHVyZVRvZ2dsZShpZmFjZSkpIHtcbiAgICAgIHJldHVybiBmYWxzZVxuICAgIH1cblxuICAgIC8vIENoZWNrIGV4cGxpY2l0IGFsbG93XG4gICAgaWYgKHRoaXMuYWxsb3dTZXQuaGFzKGtleSkpIHtcbiAgICAgIHJldHVybiB0cnVlXG4gICAgfVxuXG4gICAgLy8gRmFsbCBiYWNrIHRvIGRlZmF1bHRcbiAgICByZXR1cm4gdGhpcy5jb25maWcuZGVmYXVsdEFsbG93ID8/IGZhbHNlXG4gIH1cblxuICAvKipcbiAgICogR2V0IGNvbmZpZ3VyYXRpb24gZm9yIGFuIGludGVyZmFjZVxuICAgKi9cbiAgY29uZmlndXJlKGlmYWNlOiBXYXNpSW50ZXJmYWNlKTogUGx1Z2luQ29uZmlnIHtcbiAgICBjb25zdCBjb25maWc6IFBsdWdpbkNvbmZpZyA9IHsgb3B0aW9uczoge30gfVxuXG4gICAgLy8gQWRkIGZpbGVzeXN0ZW0gY29uZmlndXJhdGlvblxuICAgIGlmIChpZmFjZS5wYWNrYWdlID09PSAnd2FzaTpmaWxlc3lzdGVtJykge1xuICAgICAgY29uZmlnLm9wdGlvbnMhWydwcmVvcGVucyddID0gdGhpcy5jb25maWcuZmlsZXN5c3RlbT8ucHJlb3BlbnMgPz8gW11cbiAgICAgIGNvbmZpZy5vcHRpb25zIVsnZm9sbG93U3ltbGlua3MnXSA9IHRoaXMuY29uZmlnLmZpbGVzeXN0ZW0/LmZvbGxvd1N5bWxpbmtzID8/IGZhbHNlXG4gICAgICBjb25maWcub3B0aW9ucyFbJ21heEZpbGVTaXplJ10gPSB0aGlzLmNvbmZpZy5maWxlc3lzdGVtPy5tYXhGaWxlU2l6ZVxuICAgIH1cblxuICAgIC8vIEFkZCBDTEkgY29uZmlndXJhdGlvblxuICAgIGlmIChpZmFjZS5wYWNrYWdlID09PSAnd2FzaTpjbGknKSB7XG4gICAgICBpZiAoaWZhY2UubmFtZSA9PT0gJ2Vudmlyb25tZW50Jykge1xuICAgICAgICBpZiAodGhpcy5jb25maWcuZW52ID09PSB0cnVlKSB7XG4gICAgICAgICAgY29uZmlnLm9wdGlvbnMhWydpbmhlcml0RW52J10gPSB0cnVlXG4gICAgICAgIH0gZWxzZSBpZiAodHlwZW9mIHRoaXMuY29uZmlnLmVudiA9PT0gJ29iamVjdCcpIHtcbiAgICAgICAgICBjb25maWcub3B0aW9ucyFbJ2VudiddID0gdGhpcy5jb25maWcuZW52XG4gICAgICAgIH0gZWxzZSB7XG4gICAgICAgICAgY29uZmlnLm9wdGlvbnMhWydlbnYnXSA9IHt9XG4gICAgICAgIH1cbiAgICAgIH1cbiAgICB9XG5cbiAgICAvLyBBZGQgbmV0d29yayBjb25maWd1cmF0aW9uXG4gICAgaWYgKGlmYWNlLnBhY2thZ2UgPT09ICd3YXNpOnNvY2tldHMnIHx8IGlmYWNlLnBhY2thZ2UgPT09ICd3YXNpOmh0dHAnKSB7XG4gICAgICBjb25maWcub3B0aW9ucyFbJ25ldHdvcmsnXSA9IHRoaXMuY29uZmlnLm5ldHdvcmsgPz8geyBhbGxvd0FsbDogZmFsc2UgfVxuICAgIH1cblxuICAgIC8vIEFkZCBIVFRQIGNvbmZpZ3VyYXRpb25cbiAgICBpZiAoaWZhY2UucGFja2FnZSA9PT0gJ3dhc2k6aHR0cCcpIHtcbiAgICAgIGNvbmZpZy5vcHRpb25zIVsnaHR0cCddID0gdGhpcy5jb25maWcuaHR0cCA/PyB7fVxuICAgIH1cblxuICAgIHJldHVybiBjb25maWdcbiAgfVxuXG4gIC8qKlxuICAgKiBHZXQgdGhlIHF1b3RhIHRyYWNrZXJcbiAgICovXG4gIGdldFF1b3RhVHJhY2tlcigpOiBRdW90YVRyYWNrZXIge1xuICAgIHJldHVybiB0aGlzLnF1b3RhVHJhY2tlclxuICB9XG5cbiAgLyoqXG4gICAqIEdldCB0aGUgcmVkYWN0b3JcbiAgICovXG4gIGdldFJlZGFjdG9yKCk6IFJlZGFjdG9yIHtcbiAgICByZXR1cm4gdGhpcy5yZWRhY3RvclxuICB9XG5cbiAgLyoqXG4gICAqIENoZWNrIGlmIGEgbmV0d29yayBkZXN0aW5hdGlvbiBpcyBhbGxvd2VkXG4gICAqL1xuICBjaGVja05ldHdvcmtEZXN0aW5hdGlvbihob3N0OiBzdHJpbmcsIHBvcnQ6IG51bWJlcik6IGJvb2xlYW4ge1xuICAgIGNvbnN0IG5ldHdvcmsgPSB0aGlzLmNvbmZpZy5uZXR3b3JrXG5cbiAgICBpZiAoIW5ldHdvcmspIHtcbiAgICAgIHJldHVybiBmYWxzZVxuICAgIH1cblxuICAgIGlmIChuZXR3b3JrLmFsbG93QWxsKSB7XG4gICAgICAvLyBDaGVjayBkZW5pZWRIb3N0c1xuICAgICAgaWYgKG5ldHdvcmsuZGVuaWVkSG9zdHM/LmluY2x1ZGVzKGhvc3QpKSB7XG4gICAgICAgIHJldHVybiBmYWxzZVxuICAgICAgfVxuICAgICAgcmV0dXJuIHRydWVcbiAgICB9XG5cbiAgICAvLyBDaGVjayBhbGxvd2VkSG9zdHNcbiAgICBpZiAobmV0d29yay5hbGxvd2VkSG9zdHMgJiYgIW5ldHdvcmsuYWxsb3dlZEhvc3RzLmluY2x1ZGVzKGhvc3QpKSB7XG4gICAgICByZXR1cm4gZmFsc2VcbiAgICB9XG5cbiAgICAvLyBDaGVjayBhbGxvd2VkUG9ydHNcbiAgICBpZiAobmV0d29yay5hbGxvd2VkUG9ydHMgJiYgIW5ldHdvcmsuYWxsb3dlZFBvcnRzLmluY2x1ZGVzKHBvcnQpKSB7XG4gICAgICByZXR1cm4gZmFsc2VcbiAgICB9XG5cbiAgICAvLyBDaGVjayBkZW5pZWRIb3N0c1xuICAgIGlmIChuZXR3b3JrLmRlbmllZEhvc3RzPy5pbmNsdWRlcyhob3N0KSkge1xuICAgICAgcmV0dXJuIGZhbHNlXG4gICAgfVxuXG4gICAgcmV0dXJuIHRydWVcbiAgfVxuXG4gIC8qKlxuICAgKiBDaGVjayBpZiBhIGZpbGVzeXN0ZW0gcGF0aCBpcyBhbGxvd2VkXG4gICAqL1xuICBjaGVja0ZpbGVzeXN0ZW1QYXRoKHBhdGg6IHN0cmluZyk6IGJvb2xlYW4ge1xuICAgIGNvbnN0IGZzID0gdGhpcy5jb25maWcuZmlsZXN5c3RlbVxuXG4gICAgaWYgKCFmcykge1xuICAgICAgcmV0dXJuIGZhbHNlXG4gICAgfVxuXG4gICAgLy8gQ2hlY2sgZGVuaWVkIHBhdHRlcm5zXG4gICAgZm9yIChjb25zdCBwYXR0ZXJuIG9mIGZzLmRlbmllZFBhdHRlcm5zID8/IFtdKSB7XG4gICAgICBpZiAocGF0dGVybi50ZXN0KHBhdGgpKSB7XG4gICAgICAgIHJldHVybiBmYWxzZVxuICAgICAgfVxuICAgIH1cblxuICAgIHJldHVybiB0cnVlXG4gIH1cblxuICAvKipcbiAgICogQ2hlY2sgaWYgYW4gSFRUUCByZXF1ZXN0IGlzIGFsbG93ZWRcbiAgICovXG4gIGNoZWNrSHR0cFJlcXVlc3QobWV0aG9kOiBzdHJpbmcsIHVybDogc3RyaW5nKTogYm9vbGVhbiB7XG4gICAgY29uc3QgaHR0cCA9IHRoaXMuY29uZmlnLmh0dHBcblxuICAgIGlmICghaHR0cCkge1xuICAgICAgcmV0dXJuIHRydWUgLy8gTm8gSFRUUCBwb2xpY3kgbWVhbnMgYWxsb3cgYWxsXG4gICAgfVxuXG4gICAgLy8gQ2hlY2sgbWV0aG9kXG4gICAgaWYgKGh0dHAuYWxsb3dlZE1ldGhvZHMgJiYgIWh0dHAuYWxsb3dlZE1ldGhvZHMuaW5jbHVkZXMobWV0aG9kLnRvVXBwZXJDYXNlKCkpKSB7XG4gICAgICByZXR1cm4gZmFsc2VcbiAgICB9XG5cbiAgICAvLyBDaGVjayBvcmlnaW5cbiAgICBpZiAoaHR0cC5hbGxvd2VkT3JpZ2lucykge1xuICAgICAgdHJ5IHtcbiAgICAgICAgY29uc3Qgb3JpZ2luID0gbmV3IFVSTCh1cmwpLm9yaWdpblxuICAgICAgICBpZiAoIWh0dHAuYWxsb3dlZE9yaWdpbnMuaW5jbHVkZXMob3JpZ2luKSkge1xuICAgICAgICAgIHJldHVybiBmYWxzZVxuICAgICAgICB9XG4gICAgICB9IGNhdGNoIHtcbiAgICAgICAgcmV0dXJuIGZhbHNlXG4gICAgICB9XG4gICAgfVxuXG4gICAgcmV0dXJuIHRydWVcbiAgfVxuXG4gIC8qKlxuICAgKiBDaGVjayBmZWF0dXJlIHRvZ2dsZSBmb3IgYW4gaW50ZXJmYWNlXG4gICAqL1xuICBwcml2YXRlIGNoZWNrRmVhdHVyZVRvZ2dsZShpZmFjZTogV2FzaUludGVyZmFjZSk6IGJvb2xlYW4ge1xuICAgIGNvbnN0IGZlYXR1cmVzID0gdGhpcy5jb25maWcuZmVhdHVyZXNcblxuICAgIGlmICghZmVhdHVyZXMpIHtcbiAgICAgIHJldHVybiB0cnVlXG4gICAgfVxuXG4gICAgc3dpdGNoIChpZmFjZS5wYWNrYWdlKSB7XG4gICAgICBjYXNlICd3YXNpOmZpbGVzeXN0ZW0nOlxuICAgICAgICByZXR1cm4gZmVhdHVyZXMuZmlsZXN5c3RlbSAhPT0gZmFsc2VcbiAgICAgIGNhc2UgJ3dhc2k6c29ja2V0cyc6XG4gICAgICAgIHJldHVybiBmZWF0dXJlcy5zb2NrZXRzICE9PSBmYWxzZSAmJiBmZWF0dXJlcy5uZXR3b3JrICE9PSBmYWxzZVxuICAgICAgY2FzZSAnd2FzaTpodHRwJzpcbiAgICAgICAgcmV0dXJuIGZlYXR1cmVzLmh0dHAgIT09IGZhbHNlICYmIGZlYXR1cmVzLm5ldHdvcmsgIT09IGZhbHNlXG4gICAgICBjYXNlICd3YXNpOnJhbmRvbSc6XG4gICAgICAgIHJldHVybiBmZWF0dXJlcy5yYW5kb20gIT09IGZhbHNlXG4gICAgICBjYXNlICd3YXNpOmNsb2Nrcyc6XG4gICAgICAgIHJldHVybiBmZWF0dXJlcy5jbG9ja3MgIT09IGZhbHNlXG4gICAgICBjYXNlICd3YXNpOmNsaSc6XG4gICAgICAgIGlmIChpZmFjZS5uYW1lID09PSAnZW52aXJvbm1lbnQnKSB7XG4gICAgICAgICAgcmV0dXJuIGZlYXR1cmVzLmVudiAhPT0gZmFsc2VcbiAgICAgICAgfVxuICAgICAgICBpZiAoaWZhY2UubmFtZSA9PT0gJ3N0ZGluJyB8fCBpZmFjZS5uYW1lID09PSAnc3Rkb3V0JyB8fCBpZmFjZS5uYW1lID09PSAnc3RkZXJyJykge1xuICAgICAgICAgIHJldHVybiBmZWF0dXJlcy5zdGRpbyAhPT0gZmFsc2VcbiAgICAgICAgfVxuICAgICAgICByZXR1cm4gdHJ1ZVxuICAgICAgZGVmYXVsdDpcbiAgICAgICAgcmV0dXJuIHRydWVcbiAgICB9XG4gIH1cblxuICBwcml2YXRlIG1ha2VLZXkoaWZhY2U6IFdhc2lJbnRlcmZhY2UpOiBzdHJpbmcge1xuICAgIHJldHVybiBpbnRlcmZhY2VLZXkoaWZhY2UpXG4gIH1cbn1cblxuLyoqXG4gKiBDcmVhdGUgYW4gZW5oYW5jZWQgcG9saWN5XG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBjcmVhdGVFbmhhbmNlZFBvbGljeShjb25maWc6IEVuaGFuY2VkUG9saWN5Q29uZmlnID0ge30pOiBFbmhhbmNlZFBvbGljeSB7XG4gIHJldHVybiBuZXcgRW5oYW5jZWRQb2xpY3koY29uZmlnKVxufVxuXG4vKipcbiAqIENyZWF0ZSBhIHNlY3VyZSBwb2xpY3kgd2l0aCBzZW5zaWJsZSBkZWZhdWx0c1xuICovXG5leHBvcnQgZnVuY3Rpb24gY3JlYXRlU2VjdXJlUG9saWN5KGNvbmZpZzogUGFydGlhbDxFbmhhbmNlZFBvbGljeUNvbmZpZz4gPSB7fSk6IEVuaGFuY2VkUG9saWN5IHtcbiAgcmV0dXJuIG5ldyBFbmhhbmNlZFBvbGljeSh7XG4gICAgZGVmYXVsdEFsbG93OiBmYWxzZSxcbiAgICBmZWF0dXJlczoge1xuICAgICAgZmlsZXN5c3RlbTogZmFsc2UsXG4gICAgICBuZXR3b3JrOiBmYWxzZSxcbiAgICAgIHNvY2tldHM6IGZhbHNlLFxuICAgICAgaHR0cDogZmFsc2UsXG4gICAgICBlbnY6IGZhbHNlLFxuICAgICAgcmFuZG9tOiB0cnVlLFxuICAgICAgY2xvY2tzOiB0cnVlLFxuICAgICAgc3RkaW86IHRydWUsXG4gICAgICAuLi5jb25maWcuZmVhdHVyZXMsXG4gICAgfSxcbiAgICByZWRhY3Rpb246IHtcbiAgICAgIC4uLmRlZmF1bHRSZWRhY3Rpb25QYXR0ZXJucyxcbiAgICAgIC4uLmNvbmZpZy5yZWRhY3Rpb24sXG4gICAgfSxcbiAgICBxdW90YXM6IHtcbiAgICAgIG1heE9wczogMTAwMDAsXG4gICAgICB3aW5kb3dNczogNjAwMDAsXG4gICAgICBtYXhDb25uZWN0aW9uczogMTAsXG4gICAgICBtYXhPcGVuRmlsZXM6IDEwMCxcbiAgICAgIC4uLmNvbmZpZy5xdW90YXMsXG4gICAgfSxcbiAgICAuLi5jb25maWcsXG4gIH0pXG59XG4iLCAiLyoqXG4gKiBBdWRpdCB3cmFwcGVyIGZvciBwcm92aWRlcnNcbiAqXG4gKiBMb2dzIGFsbCBtZXRob2QgY2FsbHMgd2l0aCBhcmd1bWVudHMsIHJlc3VsdHMsIGFuZCBkdXJhdGlvbnMuXG4gKiBTdXBwb3J0cyByZWRhY3Rpb24gb2Ygc2Vuc2l0aXZlIGRhdGEuXG4gKi9cblxuaW1wb3J0IHR5cGUge1xuICBQcm92aWRlcixcbiAgUHJvdmlkZXJDb250ZXh0LFxuICBMb2dnZXIsXG59IGZyb20gJy4uL3Byb3ZpZGVyLmpzJ1xuaW1wb3J0IHR5cGUgeyBSZWRhY3RvciB9IGZyb20gJy4uL3BvbGljeS5qcydcbmltcG9ydCB7IGZvcm1hdEludGVyZmFjZVN0cmluZyB9IGZyb20gJy4uLy4uL2NvcmUvdHlwZXMuanMnXG5cbi8qKlxuICogQXVkaXQgbG9nIGVudHJ5XG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgQXVkaXRMb2dFbnRyeSB7XG4gIC8qKiBUaW1lc3RhbXAgb2YgdGhlIGNhbGwgKi9cbiAgdGltZXN0YW1wOiBudW1iZXJcbiAgLyoqIFByb3ZpZGVyIElEICovXG4gIHByb3ZpZGVySWQ6IHN0cmluZ1xuICAvKiogSW50ZXJmYWNlIGJlaW5nIGNhbGxlZCAqL1xuICBpbnRlcmZhY2U6IHN0cmluZ1xuICAvKiogTWV0aG9kIG5hbWUgKi9cbiAgbWV0aG9kOiBzdHJpbmdcbiAgLyoqIENhbGwgYXJndW1lbnRzIChtYXkgYmUgcmVkYWN0ZWQpICovXG4gIGFyZ3M6IHVua25vd25bXVxuICAvKiogQ2FsbCByZXN1bHQgKG1heSBiZSByZWRhY3RlZCkgKi9cbiAgcmVzdWx0PzogdW5rbm93blxuICAvKiogRXJyb3IgaWYgdGhlIGNhbGwgZmFpbGVkICovXG4gIGVycm9yPzogc3RyaW5nXG4gIC8qKiBEdXJhdGlvbiBpbiBtaWxsaXNlY29uZHMgKi9cbiAgZHVyYXRpb25NczogbnVtYmVyXG4gIC8qKiBBZGRpdGlvbmFsIGNvbnRleHQgKi9cbiAgY29udGV4dD86IFJlY29yZDxzdHJpbmcsIHVua25vd24+XG59XG5cbi8qKlxuICogQXVkaXQgc2luayBpbnRlcmZhY2UgZm9yIHJlY2VpdmluZyBsb2cgZW50cmllc1xuICovXG5leHBvcnQgaW50ZXJmYWNlIEF1ZGl0U2luayB7XG4gIC8qKiBMb2cgYW4gYXVkaXQgZW50cnkgKi9cbiAgbG9nKGVudHJ5OiBBdWRpdExvZ0VudHJ5KTogdm9pZFxuICAvKiogRmx1c2ggYW55IGJ1ZmZlcmVkIGVudHJpZXMgKi9cbiAgZmx1c2g/KCk6IHZvaWQgfCBQcm9taXNlPHZvaWQ+XG59XG5cbi8qKlxuICogQ29uc29sZSBhdWRpdCBzaW5rIC0gbG9ncyB0byBjb25zb2xlXG4gKi9cbmV4cG9ydCBjbGFzcyBDb25zb2xlQXVkaXRTaW5rIGltcGxlbWVudHMgQXVkaXRTaW5rIHtcbiAgcHJpdmF0ZSByZWFkb25seSBsb2dnZXI6IExvZ2dlclxuXG4gIGNvbnN0cnVjdG9yKGxvZ2dlcj86IExvZ2dlcikge1xuICAgIHRoaXMubG9nZ2VyID0gbG9nZ2VyID8/IGNvbnNvbGVcbiAgfVxuXG4gIGxvZyhlbnRyeTogQXVkaXRMb2dFbnRyeSk6IHZvaWQge1xuICAgIGNvbnN0IHN0YXR1cyA9IGVudHJ5LmVycm9yID8gJ0ZBSUxFRCcgOiAnT0snXG4gICAgY29uc3QgbXNnID0gYFtBVURJVF0gJHtlbnRyeS5wcm92aWRlcklkfS4ke2VudHJ5Lm1ldGhvZH0gJHtzdGF0dXN9ICgke2VudHJ5LmR1cmF0aW9uTXMudG9GaXhlZCgyKX1tcylgXG5cbiAgICBpZiAoZW50cnkuZXJyb3IpIHtcbiAgICAgIHRoaXMubG9nZ2VyLndhcm4obXNnLCB7IGVycm9yOiBlbnRyeS5lcnJvciwgYXJnczogZW50cnkuYXJncyB9KVxuICAgIH0gZWxzZSB7XG4gICAgICB0aGlzLmxvZ2dlci5kZWJ1Zyhtc2csIHsgYXJnczogZW50cnkuYXJncywgcmVzdWx0OiBlbnRyeS5yZXN1bHQgfSlcbiAgICB9XG4gIH1cbn1cblxuLyoqXG4gKiBBcnJheSBhdWRpdCBzaW5rIC0gY29sbGVjdHMgZW50cmllcyBpbiBtZW1vcnlcbiAqL1xuZXhwb3J0IGNsYXNzIEFycmF5QXVkaXRTaW5rIGltcGxlbWVudHMgQXVkaXRTaW5rIHtcbiAgcmVhZG9ubHkgZW50cmllczogQXVkaXRMb2dFbnRyeVtdID0gW11cbiAgcHJpdmF0ZSByZWFkb25seSBtYXhFbnRyaWVzOiBudW1iZXJcblxuICBjb25zdHJ1Y3RvcihtYXhFbnRyaWVzOiBudW1iZXIgPSAxMDAwMCkge1xuICAgIHRoaXMubWF4RW50cmllcyA9IG1heEVudHJpZXNcbiAgfVxuXG4gIGxvZyhlbnRyeTogQXVkaXRMb2dFbnRyeSk6IHZvaWQge1xuICAgIHRoaXMuZW50cmllcy5wdXNoKGVudHJ5KVxuXG4gICAgLy8gVHJpbSBpZiBvdmVyIG1heFxuICAgIGlmICh0aGlzLmVudHJpZXMubGVuZ3RoID4gdGhpcy5tYXhFbnRyaWVzKSB7XG4gICAgICB0aGlzLmVudHJpZXMuc2hpZnQoKVxuICAgIH1cbiAgfVxuXG4gIGNsZWFyKCk6IHZvaWQge1xuICAgIHRoaXMuZW50cmllcy5sZW5ndGggPSAwXG4gIH1cblxuICBnZXRFbnRyaWVzKCk6IEF1ZGl0TG9nRW50cnlbXSB7XG4gICAgcmV0dXJuIFsuLi50aGlzLmVudHJpZXNdXG4gIH1cblxuICBnZXRFbnRyaWVzRm9yTWV0aG9kKG1ldGhvZDogc3RyaW5nKTogQXVkaXRMb2dFbnRyeVtdIHtcbiAgICByZXR1cm4gdGhpcy5lbnRyaWVzLmZpbHRlcigoZSkgPT4gZS5tZXRob2QgPT09IG1ldGhvZClcbiAgfVxuXG4gIGdldEVudHJpZXNGb3JQcm92aWRlcihwcm92aWRlcklkOiBzdHJpbmcpOiBBdWRpdExvZ0VudHJ5W10ge1xuICAgIHJldHVybiB0aGlzLmVudHJpZXMuZmlsdGVyKChlKSA9PiBlLnByb3ZpZGVySWQgPT09IHByb3ZpZGVySWQpXG4gIH1cblxuICBnZXRGYWlsZWRFbnRyaWVzKCk6IEF1ZGl0TG9nRW50cnlbXSB7XG4gICAgcmV0dXJuIHRoaXMuZW50cmllcy5maWx0ZXIoKGUpID0+IGUuZXJyb3IgIT09IHVuZGVmaW5lZClcbiAgfVxufVxuXG4vKipcbiAqIEF1ZGl0IHdyYXBwZXIgY29uZmlndXJhdGlvblxuICovXG5leHBvcnQgaW50ZXJmYWNlIEF1ZGl0V3JhcHBlckNvbmZpZyB7XG4gIC8qKiBBdWRpdCBzaW5rIHRvIHJlY2VpdmUgbG9nIGVudHJpZXMgKi9cbiAgc2luazogQXVkaXRTaW5rXG4gIC8qKiBSZWRhY3RvciBmb3Igc2Vuc2l0aXZlIGRhdGEgKG9wdGlvbmFsKSAqL1xuICByZWRhY3Rvcj86IFJlZGFjdG9yXG4gIC8qKiBXaGV0aGVyIHRvIGxvZyBhcmd1bWVudHMgKi9cbiAgbG9nQXJncz86IGJvb2xlYW5cbiAgLyoqIFdoZXRoZXIgdG8gbG9nIHJlc3VsdHMgKi9cbiAgbG9nUmVzdWx0cz86IGJvb2xlYW5cbiAgLyoqIE1ldGhvZHMgdG8gZXhjbHVkZSBmcm9tIGxvZ2dpbmcgKi9cbiAgZXhjbHVkZU1ldGhvZHM/OiBzdHJpbmdbXVxuICAvKiogQWRkaXRpb25hbCBjb250ZXh0IHRvIGluY2x1ZGUgaW4gYWxsIGVudHJpZXMgKi9cbiAgY29udGV4dD86IFJlY29yZDxzdHJpbmcsIHVua25vd24+XG59XG5cbi8qKlxuICogUmVkYWN0IGEgdmFsdWUgZm9yIGxvZ2dpbmdcbiAqL1xuZnVuY3Rpb24gcmVkYWN0VmFsdWUodmFsdWU6IHVua25vd24sIHJlZGFjdG9yPzogUmVkYWN0b3IpOiB1bmtub3duIHtcbiAgaWYgKCFyZWRhY3Rvcikge1xuICAgIHJldHVybiB2YWx1ZVxuICB9XG5cbiAgaWYgKHZhbHVlID09PSBudWxsIHx8IHZhbHVlID09PSB1bmRlZmluZWQpIHtcbiAgICByZXR1cm4gdmFsdWVcbiAgfVxuXG4gIGlmICh0eXBlb2YgdmFsdWUgPT09ICdzdHJpbmcnKSB7XG4gICAgcmV0dXJuIHZhbHVlIC8vIFN0cmluZ3MgYXJlIGxvZ2dlZCBhcy1pczsgc3BlY2lmaWMgcmVkYWN0aW9uIGhhcHBlbnMgYXQgaGlnaGVyIGxldmVsXG4gIH1cblxuICBpZiAodmFsdWUgaW5zdGFuY2VvZiBVaW50OEFycmF5KSB7XG4gICAgcmV0dXJuIGA8VWludDhBcnJheSgke3ZhbHVlLmxlbmd0aH0pPmBcbiAgfVxuXG4gIGlmIChBcnJheS5pc0FycmF5KHZhbHVlKSkge1xuICAgIHJldHVybiB2YWx1ZS5tYXAoKHYpID0+IHJlZGFjdFZhbHVlKHYsIHJlZGFjdG9yKSlcbiAgfVxuXG4gIGlmICh0eXBlb2YgdmFsdWUgPT09ICdvYmplY3QnKSB7XG4gICAgY29uc3QgcmVzdWx0OiBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPiA9IHt9XG4gICAgZm9yIChjb25zdCBbaywgdl0gb2YgT2JqZWN0LmVudHJpZXModmFsdWUpKSB7XG4gICAgICAvLyBSZWRhY3QgY29tbW9uIHNlbnNpdGl2ZSBrZXlzXG4gICAgICBpZiAoL3Bhc3N3b3JkfHNlY3JldHxrZXl8dG9rZW58YXV0aC9pLnRlc3QoaykpIHtcbiAgICAgICAgcmVzdWx0W2tdID0gJ1tSRURBQ1RFRF0nXG4gICAgICB9IGVsc2Uge1xuICAgICAgICByZXN1bHRba10gPSByZWRhY3RWYWx1ZSh2LCByZWRhY3RvcilcbiAgICAgIH1cbiAgICB9XG4gICAgcmV0dXJuIHJlc3VsdFxuICB9XG5cbiAgcmV0dXJuIHZhbHVlXG59XG5cbi8qKlxuICogQ3JlYXRlIGFuIGF1ZGl0ZWQgdmVyc2lvbiBvZiBhIHByb3ZpZGVyXG4gKlxuICogV3JhcHMgYWxsIG1ldGhvZHMgdG8gbG9nIGNhbGxzLCBhcmd1bWVudHMsIHJlc3VsdHMsIGFuZCBkdXJhdGlvbnMuXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBjcmVhdGVBdWRpdFdyYXBwZXIoXG4gIHByb3ZpZGVyOiBQcm92aWRlcixcbiAgY29uZmlnOiBBdWRpdFdyYXBwZXJDb25maWdcbik6IFByb3ZpZGVyIHtcbiAgY29uc3Qge1xuICAgIHNpbmssXG4gICAgcmVkYWN0b3IsXG4gICAgbG9nQXJncyA9IHRydWUsXG4gICAgbG9nUmVzdWx0cyA9IGZhbHNlLFxuICAgIGV4Y2x1ZGVNZXRob2RzID0gW10sXG4gICAgY29udGV4dCA9IHt9LFxuICB9ID0gY29uZmlnXG5cbiAgY29uc3QgaW50ZXJmYWNlU3RyID0gZm9ybWF0SW50ZXJmYWNlU3RyaW5nKHByb3ZpZGVyLndpdEludGVyZmFjZSlcbiAgY29uc3QgZXhjbHVkZVNldCA9IG5ldyBTZXQoZXhjbHVkZU1ldGhvZHMpXG5cbiAgLy8gR2V0IHRoZSBvcmlnaW5hbCBpbXBvcnRzXG4gIGNvbnN0IG9yaWdpbmFsSW1wb3J0cyA9IHByb3ZpZGVyLmdldEltcG9ydHMoKVxuXG4gIC8vIFdyYXAgZWFjaCBtZXRob2RcbiAgY29uc3Qgd3JhcHBlZEltcG9ydHM6IFJlY29yZDxzdHJpbmcsIHVua25vd24+ID0ge31cblxuICBmb3IgKGNvbnN0IFttZXRob2ROYW1lLCBtZXRob2RdIG9mIE9iamVjdC5lbnRyaWVzKG9yaWdpbmFsSW1wb3J0cykpIHtcbiAgICBpZiAodHlwZW9mIG1ldGhvZCAhPT0gJ2Z1bmN0aW9uJykge1xuICAgICAgd3JhcHBlZEltcG9ydHNbbWV0aG9kTmFtZV0gPSBtZXRob2RcbiAgICAgIGNvbnRpbnVlXG4gICAgfVxuXG4gICAgaWYgKGV4Y2x1ZGVTZXQuaGFzKG1ldGhvZE5hbWUpKSB7XG4gICAgICB3cmFwcGVkSW1wb3J0c1ttZXRob2ROYW1lXSA9IG1ldGhvZFxuICAgICAgY29udGludWVcbiAgICB9XG5cbiAgICAvLyBDcmVhdGUgd3JhcHBlZCBtZXRob2RcbiAgICB3cmFwcGVkSW1wb3J0c1ttZXRob2ROYW1lXSA9ICguLi5hcmdzOiB1bmtub3duW10pID0+IHtcbiAgICAgIGNvbnN0IHN0YXJ0VGltZSA9IHBlcmZvcm1hbmNlLm5vdygpXG4gICAgICBjb25zdCB0aW1lc3RhbXAgPSBEYXRlLm5vdygpXG5cbiAgICAgIHRyeSB7XG4gICAgICAgIGNvbnN0IHJlc3VsdCA9IChtZXRob2QgYXMgKC4uLmFyZ3M6IHVua25vd25bXSkgPT4gdW5rbm93bikoLi4uYXJncylcblxuICAgICAgICAvLyBIYW5kbGUgYXN5bmMgcmVzdWx0c1xuICAgICAgICBpZiAocmVzdWx0IGluc3RhbmNlb2YgUHJvbWlzZSkge1xuICAgICAgICAgIHJldHVybiByZXN1bHRcbiAgICAgICAgICAgIC50aGVuKChhc3luY1Jlc3VsdCkgPT4ge1xuICAgICAgICAgICAgICBjb25zdCBkdXJhdGlvbk1zID0gcGVyZm9ybWFuY2Uubm93KCkgLSBzdGFydFRpbWVcblxuICAgICAgICAgICAgICBzaW5rLmxvZyh7XG4gICAgICAgICAgICAgICAgdGltZXN0YW1wLFxuICAgICAgICAgICAgICAgIHByb3ZpZGVySWQ6IHByb3ZpZGVyLmlkLFxuICAgICAgICAgICAgICAgIGludGVyZmFjZTogaW50ZXJmYWNlU3RyLFxuICAgICAgICAgICAgICAgIG1ldGhvZDogbWV0aG9kTmFtZSxcbiAgICAgICAgICAgICAgICBhcmdzOiBsb2dBcmdzID8gYXJncy5tYXAoKGEpID0+IHJlZGFjdFZhbHVlKGEsIHJlZGFjdG9yKSkgOiBbXSxcbiAgICAgICAgICAgICAgICByZXN1bHQ6IGxvZ1Jlc3VsdHMgPyByZWRhY3RWYWx1ZShhc3luY1Jlc3VsdCwgcmVkYWN0b3IpIDogdW5kZWZpbmVkLFxuICAgICAgICAgICAgICAgIGR1cmF0aW9uTXMsXG4gICAgICAgICAgICAgICAgY29udGV4dCxcbiAgICAgICAgICAgICAgfSlcblxuICAgICAgICAgICAgICByZXR1cm4gYXN5bmNSZXN1bHRcbiAgICAgICAgICAgIH0pXG4gICAgICAgICAgICAuY2F0Y2goKGVycm9yKSA9PiB7XG4gICAgICAgICAgICAgIGNvbnN0IGR1cmF0aW9uTXMgPSBwZXJmb3JtYW5jZS5ub3coKSAtIHN0YXJ0VGltZVxuXG4gICAgICAgICAgICAgIHNpbmsubG9nKHtcbiAgICAgICAgICAgICAgICB0aW1lc3RhbXAsXG4gICAgICAgICAgICAgICAgcHJvdmlkZXJJZDogcHJvdmlkZXIuaWQsXG4gICAgICAgICAgICAgICAgaW50ZXJmYWNlOiBpbnRlcmZhY2VTdHIsXG4gICAgICAgICAgICAgICAgbWV0aG9kOiBtZXRob2ROYW1lLFxuICAgICAgICAgICAgICAgIGFyZ3M6IGxvZ0FyZ3MgPyBhcmdzLm1hcCgoYSkgPT4gcmVkYWN0VmFsdWUoYSwgcmVkYWN0b3IpKSA6IFtdLFxuICAgICAgICAgICAgICAgIGVycm9yOiBlcnJvciBpbnN0YW5jZW9mIEVycm9yID8gZXJyb3IubWVzc2FnZSA6IFN0cmluZyhlcnJvciksXG4gICAgICAgICAgICAgICAgZHVyYXRpb25NcyxcbiAgICAgICAgICAgICAgICBjb250ZXh0LFxuICAgICAgICAgICAgICB9KVxuXG4gICAgICAgICAgICAgIHRocm93IGVycm9yXG4gICAgICAgICAgICB9KVxuICAgICAgICB9XG5cbiAgICAgICAgLy8gU3luYyByZXN1bHRcbiAgICAgICAgY29uc3QgZHVyYXRpb25NcyA9IHBlcmZvcm1hbmNlLm5vdygpIC0gc3RhcnRUaW1lXG5cbiAgICAgICAgc2luay5sb2coe1xuICAgICAgICAgIHRpbWVzdGFtcCxcbiAgICAgICAgICBwcm92aWRlcklkOiBwcm92aWRlci5pZCxcbiAgICAgICAgICBpbnRlcmZhY2U6IGludGVyZmFjZVN0cixcbiAgICAgICAgICBtZXRob2Q6IG1ldGhvZE5hbWUsXG4gICAgICAgICAgYXJnczogbG9nQXJncyA/IGFyZ3MubWFwKChhKSA9PiByZWRhY3RWYWx1ZShhLCByZWRhY3RvcikpIDogW10sXG4gICAgICAgICAgcmVzdWx0OiBsb2dSZXN1bHRzID8gcmVkYWN0VmFsdWUocmVzdWx0LCByZWRhY3RvcikgOiB1bmRlZmluZWQsXG4gICAgICAgICAgZHVyYXRpb25NcyxcbiAgICAgICAgICBjb250ZXh0LFxuICAgICAgICB9KVxuXG4gICAgICAgIHJldHVybiByZXN1bHRcbiAgICAgIH0gY2F0Y2ggKGVycm9yKSB7XG4gICAgICAgIGNvbnN0IGR1cmF0aW9uTXMgPSBwZXJmb3JtYW5jZS5ub3coKSAtIHN0YXJ0VGltZVxuXG4gICAgICAgIHNpbmsubG9nKHtcbiAgICAgICAgICB0aW1lc3RhbXAsXG4gICAgICAgICAgcHJvdmlkZXJJZDogcHJvdmlkZXIuaWQsXG4gICAgICAgICAgaW50ZXJmYWNlOiBpbnRlcmZhY2VTdHIsXG4gICAgICAgICAgbWV0aG9kOiBtZXRob2ROYW1lLFxuICAgICAgICAgIGFyZ3M6IGxvZ0FyZ3MgPyBhcmdzLm1hcCgoYSkgPT4gcmVkYWN0VmFsdWUoYSwgcmVkYWN0b3IpKSA6IFtdLFxuICAgICAgICAgIGVycm9yOiBlcnJvciBpbnN0YW5jZW9mIEVycm9yID8gZXJyb3IubWVzc2FnZSA6IFN0cmluZyhlcnJvciksXG4gICAgICAgICAgZHVyYXRpb25NcyxcbiAgICAgICAgICBjb250ZXh0LFxuICAgICAgICB9KVxuXG4gICAgICAgIHRocm93IGVycm9yXG4gICAgICB9XG4gICAgfVxuICB9XG5cbiAgLy8gUmV0dXJuIHdyYXBwZWQgcHJvdmlkZXJcbiAgcmV0dXJuIHtcbiAgICBpZDogcHJvdmlkZXIuaWQsXG4gICAgd2l0SW50ZXJmYWNlOiBwcm92aWRlci53aXRJbnRlcmZhY2UsXG4gICAgc3RhdGU6IHByb3ZpZGVyLnN0YXRlLFxuICAgIGNhcGFiaWxpdGllczogKCkgPT4gcHJvdmlkZXIuY2FwYWJpbGl0aWVzKCksXG4gICAgaW5pdDogKGN0eDogUHJvdmlkZXJDb250ZXh0KSA9PiBwcm92aWRlci5pbml0KGN0eCksXG4gICAgZ2V0SW1wb3J0czogKCkgPT4gd3JhcHBlZEltcG9ydHMsXG4gICAgY2xvc2U6ICgpID0+IHByb3ZpZGVyLmNsb3NlKCksXG4gIH1cbn1cblxuLyoqXG4gKiBXcmFwIGEgcHJvdmlkZXIgd2l0aCBhdWRpdCBsb2dnaW5nXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiB3aXRoQXVkaXQoXG4gIHByb3ZpZGVyOiBQcm92aWRlcixcbiAgc2luazogQXVkaXRTaW5rLFxuICBvcHRpb25zPzogUGFydGlhbDxPbWl0PEF1ZGl0V3JhcHBlckNvbmZpZywgJ3NpbmsnPj5cbik6IFByb3ZpZGVyIHtcbiAgcmV0dXJuIGNyZWF0ZUF1ZGl0V3JhcHBlcihwcm92aWRlciwgeyBzaW5rLCAuLi5vcHRpb25zIH0pXG59XG4iLCAiLyoqXG4gKiBNZXRyaWNzIHdyYXBwZXIgZm9yIHByb3ZpZGVyc1xuICpcbiAqIENvbGxlY3RzIGNvdW50ZXJzLCBoaXN0b2dyYW1zLCBhbmQgdGltaW5nIG1ldHJpY3MgZm9yIGFsbCBtZXRob2QgY2FsbHMuXG4gKi9cblxuaW1wb3J0IHR5cGUge1xuICBQcm92aWRlcixcbiAgUHJvdmlkZXJDb250ZXh0LFxufSBmcm9tICcuLi9wcm92aWRlci5qcydcbmltcG9ydCB7IGZvcm1hdEludGVyZmFjZVN0cmluZyB9IGZyb20gJy4uLy4uL2NvcmUvdHlwZXMuanMnXG5cbi8qKlxuICogQ291bnRlciBtZXRyaWNcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBDb3VudGVyIHtcbiAgLyoqIEN1cnJlbnQgdmFsdWUgKi9cbiAgdmFsdWU6IG51bWJlclxuICAvKiogSW5jcmVtZW50IHRoZSBjb3VudGVyICovXG4gIGluYyhhbW91bnQ/OiBudW1iZXIpOiB2b2lkXG4gIC8qKiBSZXNldCB0byB6ZXJvICovXG4gIHJlc2V0KCk6IHZvaWRcbn1cblxuLyoqXG4gKiBHYXVnZSBtZXRyaWNcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBHYXVnZSB7XG4gIC8qKiBDdXJyZW50IHZhbHVlICovXG4gIHZhbHVlOiBudW1iZXJcbiAgLyoqIFNldCB0aGUgdmFsdWUgKi9cbiAgc2V0KHZhbHVlOiBudW1iZXIpOiB2b2lkXG4gIC8qKiBJbmNyZW1lbnQgKi9cbiAgaW5jKGFtb3VudD86IG51bWJlcik6IHZvaWRcbiAgLyoqIERlY3JlbWVudCAqL1xuICBkZWMoYW1vdW50PzogbnVtYmVyKTogdm9pZFxufVxuXG4vKipcbiAqIEhpc3RvZ3JhbSBidWNrZXRcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBIaXN0b2dyYW1CdWNrZXQge1xuICBsZTogbnVtYmVyIC8vIGxlc3MgdGhhbiBvciBlcXVhbFxuICBjb3VudDogbnVtYmVyXG59XG5cbi8qKlxuICogSGlzdG9ncmFtIG1ldHJpY1xuICovXG5leHBvcnQgaW50ZXJmYWNlIEhpc3RvZ3JhbSB7XG4gIC8qKiBPYnNlcnZlIGEgdmFsdWUgKi9cbiAgb2JzZXJ2ZSh2YWx1ZTogbnVtYmVyKTogdm9pZFxuICAvKiogR2V0IGNvdW50IG9mIG9ic2VydmF0aW9ucyAqL1xuICBjb3VudDogbnVtYmVyXG4gIC8qKiBHZXQgc3VtIG9mIGFsbCBvYnNlcnZhdGlvbnMgKi9cbiAgc3VtOiBudW1iZXJcbiAgLyoqIEdldCBidWNrZXRzICovXG4gIGJ1Y2tldHM6IEhpc3RvZ3JhbUJ1Y2tldFtdXG4gIC8qKiBHZXQgcGVyY2VudGlsZSB2YWx1ZSAqL1xuICBwZXJjZW50aWxlKHA6IG51bWJlcik6IG51bWJlclxuICAvKiogUmVzZXQgdGhlIGhpc3RvZ3JhbSAqL1xuICByZXNldCgpOiB2b2lkXG59XG5cbi8qKlxuICogTWV0cmljcyBjb2xsZWN0b3IgaW50ZXJmYWNlXG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgTWV0cmljc0NvbGxlY3RvciB7XG4gIC8qKiBHZXQgb3IgY3JlYXRlIGEgY291bnRlciAqL1xuICBjb3VudGVyKG5hbWU6IHN0cmluZywgbGFiZWxzPzogUmVjb3JkPHN0cmluZywgc3RyaW5nPik6IENvdW50ZXJcbiAgLyoqIEdldCBvciBjcmVhdGUgYSBnYXVnZSAqL1xuICBnYXVnZShuYW1lOiBzdHJpbmcsIGxhYmVscz86IFJlY29yZDxzdHJpbmcsIHN0cmluZz4pOiBHYXVnZVxuICAvKiogR2V0IG9yIGNyZWF0ZSBhIGhpc3RvZ3JhbSAqL1xuICBoaXN0b2dyYW0obmFtZTogc3RyaW5nLCBidWNrZXRzPzogbnVtYmVyW10sIGxhYmVscz86IFJlY29yZDxzdHJpbmcsIHN0cmluZz4pOiBIaXN0b2dyYW1cbiAgLyoqIEdldCBhIHNuYXBzaG90IG9mIGFsbCBtZXRyaWNzICovXG4gIHNuYXBzaG90KCk6IE1ldHJpY3NTbmFwc2hvdFxuICAvKiogUmVzZXQgYWxsIG1ldHJpY3MgKi9cbiAgcmVzZXQoKTogdm9pZFxufVxuXG4vKipcbiAqIE1ldHJpYyBzbmFwc2hvdCBlbnRyeVxuICovXG5leHBvcnQgaW50ZXJmYWNlIE1ldHJpY0VudHJ5IHtcbiAgbmFtZTogc3RyaW5nXG4gIHR5cGU6ICdjb3VudGVyJyB8ICdnYXVnZScgfCAnaGlzdG9ncmFtJ1xuICBsYWJlbHM6IFJlY29yZDxzdHJpbmcsIHN0cmluZz5cbiAgdmFsdWU/OiBudW1iZXJcbiAgY291bnQ/OiBudW1iZXJcbiAgc3VtPzogbnVtYmVyXG4gIGJ1Y2tldHM/OiBIaXN0b2dyYW1CdWNrZXRbXVxufVxuXG4vKipcbiAqIFNuYXBzaG90IG9mIGFsbCBtZXRyaWNzXG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgTWV0cmljc1NuYXBzaG90IHtcbiAgdGltZXN0YW1wOiBudW1iZXJcbiAgbWV0cmljczogTWV0cmljRW50cnlbXVxufVxuXG4vKipcbiAqIERlZmF1bHQgaGlzdG9ncmFtIGJ1Y2tldHMgKGxhdGVuY3kgaW4gbXMpXG4gKi9cbmV4cG9ydCBjb25zdCBERUZBVUxUX0xBVEVOQ1lfQlVDS0VUUyA9IFswLjEsIDAuNSwgMSwgMi41LCA1LCAxMCwgMjUsIDUwLCAxMDAsIDI1MCwgNTAwLCAxMDAwLCAyNTAwLCA1MDAwLCAxMDAwMF1cblxuLyoqXG4gKiBEZWZhdWx0IHNpemUgYnVja2V0cyAoYnl0ZXMpXG4gKi9cbmV4cG9ydCBjb25zdCBERUZBVUxUX1NJWkVfQlVDS0VUUyA9IFs2NCwgMjU2LCAxMDI0LCA0MDk2LCAxNjM4NCwgNjU1MzYsIDI2MjE0NCwgMTA0ODU3NiwgNDE5NDMwNCwgMTY3NzcyMTZdXG5cbi8qKlxuICogU2ltcGxlIGNvdW50ZXIgaW1wbGVtZW50YXRpb25cbiAqL1xuY2xhc3MgU2ltcGxlQ291bnRlciBpbXBsZW1lbnRzIENvdW50ZXIge1xuICB2YWx1ZTogbnVtYmVyID0gMFxuXG4gIGluYyhhbW91bnQ6IG51bWJlciA9IDEpOiB2b2lkIHtcbiAgICB0aGlzLnZhbHVlICs9IGFtb3VudFxuICB9XG5cbiAgcmVzZXQoKTogdm9pZCB7XG4gICAgdGhpcy52YWx1ZSA9IDBcbiAgfVxufVxuXG4vKipcbiAqIFNpbXBsZSBnYXVnZSBpbXBsZW1lbnRhdGlvblxuICovXG5jbGFzcyBTaW1wbGVHYXVnZSBpbXBsZW1lbnRzIEdhdWdlIHtcbiAgdmFsdWU6IG51bWJlciA9IDBcblxuICBzZXQodmFsdWU6IG51bWJlcik6IHZvaWQge1xuICAgIHRoaXMudmFsdWUgPSB2YWx1ZVxuICB9XG5cbiAgaW5jKGFtb3VudDogbnVtYmVyID0gMSk6IHZvaWQge1xuICAgIHRoaXMudmFsdWUgKz0gYW1vdW50XG4gIH1cblxuICBkZWMoYW1vdW50OiBudW1iZXIgPSAxKTogdm9pZCB7XG4gICAgdGhpcy52YWx1ZSAtPSBhbW91bnRcbiAgfVxufVxuXG4vKipcbiAqIFNpbXBsZSBoaXN0b2dyYW0gaW1wbGVtZW50YXRpb25cbiAqL1xuY2xhc3MgU2ltcGxlSGlzdG9ncmFtIGltcGxlbWVudHMgSGlzdG9ncmFtIHtcbiAgY291bnQ6IG51bWJlciA9IDBcbiAgc3VtOiBudW1iZXIgPSAwXG4gIGJ1Y2tldHM6IEhpc3RvZ3JhbUJ1Y2tldFtdXG4gIHByaXZhdGUgdmFsdWVzOiBudW1iZXJbXSA9IFtdXG4gIHByaXZhdGUgcmVhZG9ubHkgbWF4VmFsdWVzOiBudW1iZXIgPSAxMDAwMFxuXG4gIGNvbnN0cnVjdG9yKGJ1Y2tldEJvdW5kYXJpZXM6IG51bWJlcltdID0gREVGQVVMVF9MQVRFTkNZX0JVQ0tFVFMpIHtcbiAgICB0aGlzLmJ1Y2tldHMgPSBidWNrZXRCb3VuZGFyaWVzLm1hcCgobGUpID0+ICh7IGxlLCBjb3VudDogMCB9KSlcbiAgICAvLyBBZGQgK0luZiBidWNrZXRcbiAgICB0aGlzLmJ1Y2tldHMucHVzaCh7IGxlOiBJbmZpbml0eSwgY291bnQ6IDAgfSlcbiAgfVxuXG4gIG9ic2VydmUodmFsdWU6IG51bWJlcik6IHZvaWQge1xuICAgIHRoaXMuY291bnQrK1xuICAgIHRoaXMuc3VtICs9IHZhbHVlXG5cbiAgICAvLyBVcGRhdGUgYnVja2V0c1xuICAgIGZvciAoY29uc3QgYnVja2V0IG9mIHRoaXMuYnVja2V0cykge1xuICAgICAgaWYgKHZhbHVlIDw9IGJ1Y2tldC5sZSkge1xuICAgICAgICBidWNrZXQuY291bnQrK1xuICAgICAgfVxuICAgIH1cblxuICAgIC8vIFN0b3JlIHZhbHVlIGZvciBwZXJjZW50aWxlIGNhbGN1bGF0aW9uXG4gICAgdGhpcy52YWx1ZXMucHVzaCh2YWx1ZSlcbiAgICBpZiAodGhpcy52YWx1ZXMubGVuZ3RoID4gdGhpcy5tYXhWYWx1ZXMpIHtcbiAgICAgIHRoaXMudmFsdWVzLnNoaWZ0KClcbiAgICB9XG4gIH1cblxuICBwZXJjZW50aWxlKHA6IG51bWJlcik6IG51bWJlciB7XG4gICAgaWYgKHRoaXMudmFsdWVzLmxlbmd0aCA9PT0gMCkgcmV0dXJuIDBcbiAgICBjb25zdCBmaXJzdCA9IHRoaXMudmFsdWVzWzBdXG4gICAgY29uc3QgbGFzdCA9IHRoaXMudmFsdWVzW3RoaXMudmFsdWVzLmxlbmd0aCAtIDFdXG4gICAgaWYgKGZpcnN0ID09PSB1bmRlZmluZWQgfHwgbGFzdCA9PT0gdW5kZWZpbmVkKSByZXR1cm4gMFxuICAgIGlmIChwIDw9IDApIHJldHVybiBmaXJzdFxuICAgIGlmIChwID49IDEwMCkgcmV0dXJuIGxhc3RcblxuICAgIGNvbnN0IHNvcnRlZCA9IFsuLi50aGlzLnZhbHVlc10uc29ydCgoYSwgYikgPT4gYSAtIGIpXG4gICAgY29uc3QgaW5kZXggPSBNYXRoLmNlaWwoKHAgLyAxMDApICogc29ydGVkLmxlbmd0aCkgLSAxXG4gICAgcmV0dXJuIHNvcnRlZFtNYXRoLm1heCgwLCBpbmRleCldID8/IDBcbiAgfVxuXG4gIHJlc2V0KCk6IHZvaWQge1xuICAgIHRoaXMuY291bnQgPSAwXG4gICAgdGhpcy5zdW0gPSAwXG4gICAgdGhpcy52YWx1ZXMgPSBbXVxuICAgIGZvciAoY29uc3QgYnVja2V0IG9mIHRoaXMuYnVja2V0cykge1xuICAgICAgYnVja2V0LmNvdW50ID0gMFxuICAgIH1cbiAgfVxufVxuXG4vKipcbiAqIFNpbXBsZSBpbi1tZW1vcnkgbWV0cmljcyBjb2xsZWN0b3JcbiAqL1xuZXhwb3J0IGNsYXNzIEluTWVtb3J5TWV0cmljc0NvbGxlY3RvciBpbXBsZW1lbnRzIE1ldHJpY3NDb2xsZWN0b3Ige1xuICBwcml2YXRlIGNvdW50ZXJzOiBNYXA8c3RyaW5nLCBDb3VudGVyPiA9IG5ldyBNYXAoKVxuICBwcml2YXRlIGdhdWdlczogTWFwPHN0cmluZywgR2F1Z2U+ID0gbmV3IE1hcCgpXG4gIHByaXZhdGUgaGlzdG9ncmFtczogTWFwPHN0cmluZywgSGlzdG9ncmFtPiA9IG5ldyBNYXAoKVxuXG4gIHByaXZhdGUgbWFrZUtleShuYW1lOiBzdHJpbmcsIGxhYmVscz86IFJlY29yZDxzdHJpbmcsIHN0cmluZz4pOiBzdHJpbmcge1xuICAgIGlmICghbGFiZWxzIHx8IE9iamVjdC5rZXlzKGxhYmVscykubGVuZ3RoID09PSAwKSB7XG4gICAgICByZXR1cm4gbmFtZVxuICAgIH1cbiAgICBjb25zdCBsYWJlbFN0ciA9IE9iamVjdC5lbnRyaWVzKGxhYmVscylcbiAgICAgIC5zb3J0KChbYV0sIFtiXSkgPT4gYS5sb2NhbGVDb21wYXJlKGIpKVxuICAgICAgLm1hcCgoW2ssIHZdKSA9PiBgJHtrfT1cIiR7dn1cImApXG4gICAgICAuam9pbignLCcpXG4gICAgcmV0dXJuIGAke25hbWV9eyR7bGFiZWxTdHJ9fWBcbiAgfVxuXG4gIGNvdW50ZXIobmFtZTogc3RyaW5nLCBsYWJlbHM/OiBSZWNvcmQ8c3RyaW5nLCBzdHJpbmc+KTogQ291bnRlciB7XG4gICAgY29uc3Qga2V5ID0gdGhpcy5tYWtlS2V5KG5hbWUsIGxhYmVscylcbiAgICBsZXQgY291bnRlciA9IHRoaXMuY291bnRlcnMuZ2V0KGtleSlcbiAgICBpZiAoIWNvdW50ZXIpIHtcbiAgICAgIGNvdW50ZXIgPSBuZXcgU2ltcGxlQ291bnRlcigpXG4gICAgICB0aGlzLmNvdW50ZXJzLnNldChrZXksIGNvdW50ZXIpXG4gICAgfVxuICAgIHJldHVybiBjb3VudGVyXG4gIH1cblxuICBnYXVnZShuYW1lOiBzdHJpbmcsIGxhYmVscz86IFJlY29yZDxzdHJpbmcsIHN0cmluZz4pOiBHYXVnZSB7XG4gICAgY29uc3Qga2V5ID0gdGhpcy5tYWtlS2V5KG5hbWUsIGxhYmVscylcbiAgICBsZXQgZ2F1Z2UgPSB0aGlzLmdhdWdlcy5nZXQoa2V5KVxuICAgIGlmICghZ2F1Z2UpIHtcbiAgICAgIGdhdWdlID0gbmV3IFNpbXBsZUdhdWdlKClcbiAgICAgIHRoaXMuZ2F1Z2VzLnNldChrZXksIGdhdWdlKVxuICAgIH1cbiAgICByZXR1cm4gZ2F1Z2VcbiAgfVxuXG4gIGhpc3RvZ3JhbShuYW1lOiBzdHJpbmcsIGJ1Y2tldHM/OiBudW1iZXJbXSwgbGFiZWxzPzogUmVjb3JkPHN0cmluZywgc3RyaW5nPik6IEhpc3RvZ3JhbSB7XG4gICAgY29uc3Qga2V5ID0gdGhpcy5tYWtlS2V5KG5hbWUsIGxhYmVscylcbiAgICBsZXQgaGlzdG9ncmFtID0gdGhpcy5oaXN0b2dyYW1zLmdldChrZXkpXG4gICAgaWYgKCFoaXN0b2dyYW0pIHtcbiAgICAgIGhpc3RvZ3JhbSA9IG5ldyBTaW1wbGVIaXN0b2dyYW0oYnVja2V0cylcbiAgICAgIHRoaXMuaGlzdG9ncmFtcy5zZXQoa2V5LCBoaXN0b2dyYW0pXG4gICAgfVxuICAgIHJldHVybiBoaXN0b2dyYW1cbiAgfVxuXG4gIHNuYXBzaG90KCk6IE1ldHJpY3NTbmFwc2hvdCB7XG4gICAgY29uc3QgbWV0cmljczogTWV0cmljRW50cnlbXSA9IFtdXG5cbiAgICBmb3IgKGNvbnN0IFtrZXksIGNvdW50ZXJdIG9mIHRoaXMuY291bnRlcnMpIHtcbiAgICAgIGNvbnN0IHsgbmFtZSwgbGFiZWxzIH0gPSB0aGlzLnBhcnNlS2V5KGtleSlcbiAgICAgIG1ldHJpY3MucHVzaCh7XG4gICAgICAgIG5hbWUsXG4gICAgICAgIHR5cGU6ICdjb3VudGVyJyxcbiAgICAgICAgbGFiZWxzLFxuICAgICAgICB2YWx1ZTogY291bnRlci52YWx1ZSxcbiAgICAgIH0pXG4gICAgfVxuXG4gICAgZm9yIChjb25zdCBba2V5LCBnYXVnZV0gb2YgdGhpcy5nYXVnZXMpIHtcbiAgICAgIGNvbnN0IHsgbmFtZSwgbGFiZWxzIH0gPSB0aGlzLnBhcnNlS2V5KGtleSlcbiAgICAgIG1ldHJpY3MucHVzaCh7XG4gICAgICAgIG5hbWUsXG4gICAgICAgIHR5cGU6ICdnYXVnZScsXG4gICAgICAgIGxhYmVscyxcbiAgICAgICAgdmFsdWU6IGdhdWdlLnZhbHVlLFxuICAgICAgfSlcbiAgICB9XG5cbiAgICBmb3IgKGNvbnN0IFtrZXksIGhpc3RvZ3JhbV0gb2YgdGhpcy5oaXN0b2dyYW1zKSB7XG4gICAgICBjb25zdCB7IG5hbWUsIGxhYmVscyB9ID0gdGhpcy5wYXJzZUtleShrZXkpXG4gICAgICBtZXRyaWNzLnB1c2goe1xuICAgICAgICBuYW1lLFxuICAgICAgICB0eXBlOiAnaGlzdG9ncmFtJyxcbiAgICAgICAgbGFiZWxzLFxuICAgICAgICBjb3VudDogaGlzdG9ncmFtLmNvdW50LFxuICAgICAgICBzdW06IGhpc3RvZ3JhbS5zdW0sXG4gICAgICAgIGJ1Y2tldHM6IGhpc3RvZ3JhbS5idWNrZXRzLFxuICAgICAgfSlcbiAgICB9XG5cbiAgICByZXR1cm4ge1xuICAgICAgdGltZXN0YW1wOiBEYXRlLm5vdygpLFxuICAgICAgbWV0cmljcyxcbiAgICB9XG4gIH1cblxuICByZXNldCgpOiB2b2lkIHtcbiAgICBmb3IgKGNvbnN0IGNvdW50ZXIgb2YgdGhpcy5jb3VudGVycy52YWx1ZXMoKSkge1xuICAgICAgY291bnRlci5yZXNldCgpXG4gICAgfVxuICAgIGZvciAoY29uc3QgZ2F1Z2Ugb2YgdGhpcy5nYXVnZXMudmFsdWVzKCkpIHtcbiAgICAgIGdhdWdlLnNldCgwKVxuICAgIH1cbiAgICBmb3IgKGNvbnN0IGhpc3RvZ3JhbSBvZiB0aGlzLmhpc3RvZ3JhbXMudmFsdWVzKCkpIHtcbiAgICAgIGhpc3RvZ3JhbS5yZXNldCgpXG4gICAgfVxuICB9XG5cbiAgcHJpdmF0ZSBwYXJzZUtleShrZXk6IHN0cmluZyk6IHsgbmFtZTogc3RyaW5nOyBsYWJlbHM6IFJlY29yZDxzdHJpbmcsIHN0cmluZz4gfSB7XG4gICAgY29uc3QgbWF0Y2ggPSBrZXkubWF0Y2goL14oW157XSspKD86XFx7KC4rKVxcfSk/JC8pXG4gICAgaWYgKCFtYXRjaCkge1xuICAgICAgcmV0dXJuIHsgbmFtZToga2V5LCBsYWJlbHM6IHt9IH1cbiAgICB9XG5cbiAgICBjb25zdCBuYW1lID0gbWF0Y2hbMV0gPz8ga2V5XG4gICAgY29uc3QgbGFiZWxzOiBSZWNvcmQ8c3RyaW5nLCBzdHJpbmc+ID0ge31cblxuICAgIGlmIChtYXRjaFsyXSkge1xuICAgICAgY29uc3QgbGFiZWxQYWlycyA9IG1hdGNoWzJdLnNwbGl0KCcsJylcbiAgICAgIGZvciAoY29uc3QgcGFpciBvZiBsYWJlbFBhaXJzKSB7XG4gICAgICAgIGNvbnN0IFtrLCB2XSA9IHBhaXIuc3BsaXQoJz0nKVxuICAgICAgICBpZiAoayAmJiB2KSB7XG4gICAgICAgICAgbGFiZWxzW2tdID0gdi5yZXBsYWNlKC9cIi9nLCAnJylcbiAgICAgICAgfVxuICAgICAgfVxuICAgIH1cblxuICAgIHJldHVybiB7IG5hbWUsIGxhYmVscyB9XG4gIH1cbn1cblxuLyoqXG4gKiBNZXRyaWNzIHdyYXBwZXIgY29uZmlndXJhdGlvblxuICovXG5leHBvcnQgaW50ZXJmYWNlIE1ldHJpY3NXcmFwcGVyQ29uZmlnIHtcbiAgLyoqIE1ldHJpY3MgY29sbGVjdG9yICovXG4gIGNvbGxlY3RvcjogTWV0cmljc0NvbGxlY3RvclxuICAvKiogUHJlZml4IGZvciBtZXRyaWMgbmFtZXMgKi9cbiAgcHJlZml4Pzogc3RyaW5nXG4gIC8qKiBDdXN0b20gbGF0ZW5jeSBidWNrZXRzICovXG4gIGxhdGVuY3lCdWNrZXRzPzogbnVtYmVyW11cbiAgLyoqIE1ldGhvZHMgdG8gZXhjbHVkZSBmcm9tIG1ldHJpY3MgKi9cbiAgZXhjbHVkZU1ldGhvZHM/OiBzdHJpbmdbXVxuICAvKiogV2hldGhlciB0byB0cmFjayBhcmd1bWVudCBzaXplcyAqL1xuICB0cmFja0FyZ1NpemVzPzogYm9vbGVhblxuICAvKiogV2hldGhlciB0byB0cmFjayByZXN1bHQgc2l6ZXMgKi9cbiAgdHJhY2tSZXN1bHRTaXplcz86IGJvb2xlYW5cbn1cblxuLyoqXG4gKiBFc3RpbWF0ZSB0aGUgc2l6ZSBvZiBhIHZhbHVlIGluIGJ5dGVzXG4gKi9cbmZ1bmN0aW9uIGVzdGltYXRlU2l6ZSh2YWx1ZTogdW5rbm93bik6IG51bWJlciB7XG4gIGlmICh2YWx1ZSA9PT0gbnVsbCB8fCB2YWx1ZSA9PT0gdW5kZWZpbmVkKSB7XG4gICAgcmV0dXJuIDBcbiAgfVxuXG4gIGlmICh2YWx1ZSBpbnN0YW5jZW9mIFVpbnQ4QXJyYXkpIHtcbiAgICByZXR1cm4gdmFsdWUubGVuZ3RoXG4gIH1cblxuICBpZiAodHlwZW9mIHZhbHVlID09PSAnc3RyaW5nJykge1xuICAgIHJldHVybiB2YWx1ZS5sZW5ndGggKiAyIC8vIFVURi0xNlxuICB9XG5cbiAgaWYgKHR5cGVvZiB2YWx1ZSA9PT0gJ251bWJlcicpIHtcbiAgICByZXR1cm4gOFxuICB9XG5cbiAgaWYgKHR5cGVvZiB2YWx1ZSA9PT0gJ2Jvb2xlYW4nKSB7XG4gICAgcmV0dXJuIDFcbiAgfVxuXG4gIGlmIChBcnJheS5pc0FycmF5KHZhbHVlKSkge1xuICAgIHJldHVybiB2YWx1ZS5yZWR1Y2UoKHN1bSwgdikgPT4gc3VtICsgZXN0aW1hdGVTaXplKHYpLCAwKVxuICB9XG5cbiAgaWYgKHR5cGVvZiB2YWx1ZSA9PT0gJ29iamVjdCcpIHtcbiAgICByZXR1cm4gT2JqZWN0LnZhbHVlcyh2YWx1ZSkucmVkdWNlKChzdW06IG51bWJlciwgdikgPT4gc3VtICsgZXN0aW1hdGVTaXplKHYpLCAwKVxuICB9XG5cbiAgcmV0dXJuIDBcbn1cblxuLyoqXG4gKiBDcmVhdGUgYSBtZXRyaWNzLXdyYXBwZWQgdmVyc2lvbiBvZiBhIHByb3ZpZGVyXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBjcmVhdGVNZXRyaWNzV3JhcHBlcihcbiAgcHJvdmlkZXI6IFByb3ZpZGVyLFxuICBjb25maWc6IE1ldHJpY3NXcmFwcGVyQ29uZmlnXG4pOiBQcm92aWRlciB7XG4gIGNvbnN0IHtcbiAgICBjb2xsZWN0b3IsXG4gICAgcHJlZml4ID0gJ3dhc2knLFxuICAgIGxhdGVuY3lCdWNrZXRzID0gREVGQVVMVF9MQVRFTkNZX0JVQ0tFVFMsXG4gICAgZXhjbHVkZU1ldGhvZHMgPSBbXSxcbiAgICB0cmFja0FyZ1NpemVzID0gZmFsc2UsXG4gICAgdHJhY2tSZXN1bHRTaXplcyA9IGZhbHNlLFxuICB9ID0gY29uZmlnXG5cbiAgY29uc3QgaW50ZXJmYWNlU3RyID0gZm9ybWF0SW50ZXJmYWNlU3RyaW5nKHByb3ZpZGVyLndpdEludGVyZmFjZSlcbiAgY29uc3QgZXhjbHVkZVNldCA9IG5ldyBTZXQoZXhjbHVkZU1ldGhvZHMpXG5cbiAgLy8gQ3JlYXRlIG1ldHJpY3NcbiAgY29uc3QgbGFiZWxzID0geyBwcm92aWRlcjogcHJvdmlkZXIuaWQsIGludGVyZmFjZTogaW50ZXJmYWNlU3RyIH1cblxuICAvLyBHZXQgdGhlIG9yaWdpbmFsIGltcG9ydHNcbiAgY29uc3Qgb3JpZ2luYWxJbXBvcnRzID0gcHJvdmlkZXIuZ2V0SW1wb3J0cygpXG5cbiAgLy8gV3JhcCBlYWNoIG1ldGhvZFxuICBjb25zdCB3cmFwcGVkSW1wb3J0czogUmVjb3JkPHN0cmluZywgdW5rbm93bj4gPSB7fVxuXG4gIGZvciAoY29uc3QgW21ldGhvZE5hbWUsIG1ldGhvZF0gb2YgT2JqZWN0LmVudHJpZXMob3JpZ2luYWxJbXBvcnRzKSkge1xuICAgIGlmICh0eXBlb2YgbWV0aG9kICE9PSAnZnVuY3Rpb24nKSB7XG4gICAgICB3cmFwcGVkSW1wb3J0c1ttZXRob2ROYW1lXSA9IG1ldGhvZFxuICAgICAgY29udGludWVcbiAgICB9XG5cbiAgICBpZiAoZXhjbHVkZVNldC5oYXMobWV0aG9kTmFtZSkpIHtcbiAgICAgIHdyYXBwZWRJbXBvcnRzW21ldGhvZE5hbWVdID0gbWV0aG9kXG4gICAgICBjb250aW51ZVxuICAgIH1cblxuICAgIGNvbnN0IG1ldGhvZExhYmVscyA9IHsgLi4ubGFiZWxzLCBtZXRob2Q6IG1ldGhvZE5hbWUgfVxuXG4gICAgLy8gQ3JlYXRlIG1ldGhvZC1zcGVjaWZpYyBtZXRyaWNzXG4gICAgY29uc3QgY2FsbHNUb3RhbCA9IGNvbGxlY3Rvci5jb3VudGVyKGAke3ByZWZpeH1fY2FsbHNfdG90YWxgLCBtZXRob2RMYWJlbHMpXG4gICAgY29uc3QgZXJyb3JzVG90YWwgPSBjb2xsZWN0b3IuY291bnRlcihgJHtwcmVmaXh9X2Vycm9yc190b3RhbGAsIG1ldGhvZExhYmVscylcbiAgICBjb25zdCBsYXRlbmN5SGlzdG9ncmFtID0gY29sbGVjdG9yLmhpc3RvZ3JhbShgJHtwcmVmaXh9X2NhbGxfZHVyYXRpb25fbXNgLCBsYXRlbmN5QnVja2V0cywgbWV0aG9kTGFiZWxzKVxuICAgIGNvbnN0IGluRmxpZ2h0R2F1Z2UgPSBjb2xsZWN0b3IuZ2F1Z2UoYCR7cHJlZml4fV9pbl9mbGlnaHRgLCBtZXRob2RMYWJlbHMpXG5cbiAgICBsZXQgYXJnU2l6ZUhpc3RvZ3JhbTogSGlzdG9ncmFtIHwgdW5kZWZpbmVkXG4gICAgbGV0IHJlc3VsdFNpemVIaXN0b2dyYW06IEhpc3RvZ3JhbSB8IHVuZGVmaW5lZFxuXG4gICAgaWYgKHRyYWNrQXJnU2l6ZXMpIHtcbiAgICAgIGFyZ1NpemVIaXN0b2dyYW0gPSBjb2xsZWN0b3IuaGlzdG9ncmFtKGAke3ByZWZpeH1fYXJnX3NpemVfYnl0ZXNgLCBERUZBVUxUX1NJWkVfQlVDS0VUUywgbWV0aG9kTGFiZWxzKVxuICAgIH1cbiAgICBpZiAodHJhY2tSZXN1bHRTaXplcykge1xuICAgICAgcmVzdWx0U2l6ZUhpc3RvZ3JhbSA9IGNvbGxlY3Rvci5oaXN0b2dyYW0oYCR7cHJlZml4fV9yZXN1bHRfc2l6ZV9ieXRlc2AsIERFRkFVTFRfU0laRV9CVUNLRVRTLCBtZXRob2RMYWJlbHMpXG4gICAgfVxuXG4gICAgLy8gQ3JlYXRlIHdyYXBwZWQgbWV0aG9kXG4gICAgd3JhcHBlZEltcG9ydHNbbWV0aG9kTmFtZV0gPSAoLi4uYXJnczogdW5rbm93bltdKSA9PiB7XG4gICAgICBjb25zdCBzdGFydFRpbWUgPSBwZXJmb3JtYW5jZS5ub3coKVxuXG4gICAgICBjYWxsc1RvdGFsLmluYygpXG4gICAgICBpbkZsaWdodEdhdWdlLmluYygpXG5cbiAgICAgIGlmIChhcmdTaXplSGlzdG9ncmFtKSB7XG4gICAgICAgIGNvbnN0IGFyZ1NpemUgPSBhcmdzLnJlZHVjZTxudW1iZXI+KChzdW0sIGFyZykgPT4gc3VtICsgZXN0aW1hdGVTaXplKGFyZyksIDApXG4gICAgICAgIGFyZ1NpemVIaXN0b2dyYW0ub2JzZXJ2ZShhcmdTaXplKVxuICAgICAgfVxuXG4gICAgICBjb25zdCByZWNvcmRDb21wbGV0aW9uID0gKHJlc3VsdDogdW5rbm93biwgZXJyb3I/OiB1bmtub3duKSA9PiB7XG4gICAgICAgIGNvbnN0IGR1cmF0aW9uTXMgPSBwZXJmb3JtYW5jZS5ub3coKSAtIHN0YXJ0VGltZVxuICAgICAgICBsYXRlbmN5SGlzdG9ncmFtLm9ic2VydmUoZHVyYXRpb25NcylcbiAgICAgICAgaW5GbGlnaHRHYXVnZS5kZWMoKVxuXG4gICAgICAgIGlmIChlcnJvcikge1xuICAgICAgICAgIGVycm9yc1RvdGFsLmluYygpXG4gICAgICAgIH1cblxuICAgICAgICBpZiAocmVzdWx0U2l6ZUhpc3RvZ3JhbSAmJiByZXN1bHQgIT09IHVuZGVmaW5lZCkge1xuICAgICAgICAgIHJlc3VsdFNpemVIaXN0b2dyYW0ub2JzZXJ2ZShlc3RpbWF0ZVNpemUocmVzdWx0KSlcbiAgICAgICAgfVxuICAgICAgfVxuXG4gICAgICB0cnkge1xuICAgICAgICBjb25zdCByZXN1bHQgPSAobWV0aG9kIGFzICguLi5hcmdzOiB1bmtub3duW10pID0+IHVua25vd24pKC4uLmFyZ3MpXG5cbiAgICAgICAgLy8gSGFuZGxlIGFzeW5jIHJlc3VsdHNcbiAgICAgICAgaWYgKHJlc3VsdCBpbnN0YW5jZW9mIFByb21pc2UpIHtcbiAgICAgICAgICByZXR1cm4gcmVzdWx0XG4gICAgICAgICAgICAudGhlbigoYXN5bmNSZXN1bHQpID0+IHtcbiAgICAgICAgICAgICAgcmVjb3JkQ29tcGxldGlvbihhc3luY1Jlc3VsdClcbiAgICAgICAgICAgICAgcmV0dXJuIGFzeW5jUmVzdWx0XG4gICAgICAgICAgICB9KVxuICAgICAgICAgICAgLmNhdGNoKChlcnJvcikgPT4ge1xuICAgICAgICAgICAgICByZWNvcmRDb21wbGV0aW9uKHVuZGVmaW5lZCwgZXJyb3IpXG4gICAgICAgICAgICAgIHRocm93IGVycm9yXG4gICAgICAgICAgICB9KVxuICAgICAgICB9XG5cbiAgICAgICAgLy8gU3luYyByZXN1bHRcbiAgICAgICAgcmVjb3JkQ29tcGxldGlvbihyZXN1bHQpXG4gICAgICAgIHJldHVybiByZXN1bHRcbiAgICAgIH0gY2F0Y2ggKGVycm9yKSB7XG4gICAgICAgIHJlY29yZENvbXBsZXRpb24odW5kZWZpbmVkLCBlcnJvcilcbiAgICAgICAgdGhyb3cgZXJyb3JcbiAgICAgIH1cbiAgICB9XG4gIH1cblxuICAvLyBSZXR1cm4gd3JhcHBlZCBwcm92aWRlclxuICByZXR1cm4ge1xuICAgIGlkOiBwcm92aWRlci5pZCxcbiAgICB3aXRJbnRlcmZhY2U6IHByb3ZpZGVyLndpdEludGVyZmFjZSxcbiAgICBzdGF0ZTogcHJvdmlkZXIuc3RhdGUsXG4gICAgY2FwYWJpbGl0aWVzOiAoKSA9PiBwcm92aWRlci5jYXBhYmlsaXRpZXMoKSxcbiAgICBpbml0OiAoY3R4OiBQcm92aWRlckNvbnRleHQpID0+IHByb3ZpZGVyLmluaXQoY3R4KSxcbiAgICBnZXRJbXBvcnRzOiAoKSA9PiB3cmFwcGVkSW1wb3J0cyxcbiAgICBjbG9zZTogKCkgPT4gcHJvdmlkZXIuY2xvc2UoKSxcbiAgfVxufVxuXG4vKipcbiAqIFdyYXAgYSBwcm92aWRlciB3aXRoIG1ldHJpY3MgY29sbGVjdGlvblxuICovXG5leHBvcnQgZnVuY3Rpb24gd2l0aE1ldHJpY3MoXG4gIHByb3ZpZGVyOiBQcm92aWRlcixcbiAgY29sbGVjdG9yOiBNZXRyaWNzQ29sbGVjdG9yLFxuICBvcHRpb25zPzogUGFydGlhbDxPbWl0PE1ldHJpY3NXcmFwcGVyQ29uZmlnLCAnY29sbGVjdG9yJz4+XG4pOiBQcm92aWRlciB7XG4gIHJldHVybiBjcmVhdGVNZXRyaWNzV3JhcHBlcihwcm92aWRlciwgeyBjb2xsZWN0b3IsIC4uLm9wdGlvbnMgfSlcbn1cblxuLyoqXG4gKiBDcmVhdGUgYSBnbG9iYWwgbWV0cmljcyBjb2xsZWN0b3JcbiAqL1xuZXhwb3J0IGNvbnN0IGdsb2JhbE1ldHJpY3NDb2xsZWN0b3IgPSBuZXcgSW5NZW1vcnlNZXRyaWNzQ29sbGVjdG9yKClcbiIsICIvKipcbiAqIFJlcGxheS9SZWNvcmQgZnJhbWV3b3JrIGZvciBkZXRlcm1pbmlzdGljIHRlc3RpbmdcbiAqXG4gKiBQcm92aWRlcyB0aGUgYWJpbGl0eSB0byByZWNvcmQgcHJvdmlkZXIgY2FsbHMgYW5kIHJlcGxheSB0aGVtXG4gKiBmb3IgcmVwcm9kdWNpYmxlIHRlc3RzLlxuICovXG5cbmltcG9ydCB0eXBlIHtcbiAgUHJvdmlkZXIsXG4gIFByb3ZpZGVyQ29udGV4dCxcbn0gZnJvbSAnLi4vcHJvdmlkZXIuanMnXG5pbXBvcnQgeyBmb3JtYXRJbnRlcmZhY2VTdHJpbmcgfSBmcm9tICcuLi8uLi9jb3JlL3R5cGVzLmpzJ1xuXG4vKipcbiAqIENhc3NldHRlIGZvcm1hdCB2ZXJzaW9uXG4gKi9cbmV4cG9ydCBjb25zdCBDQVNTRVRURV9WRVJTSU9OID0gMVxuXG4vKipcbiAqIFJlY29yZGVkIGNhbGwgZW50cnlcbiAqL1xuZXhwb3J0IGludGVyZmFjZSBSZWNvcmRlZENhbGwge1xuICAvKiogU2VxdWVuY2UgbnVtYmVyICovXG4gIHNlcTogbnVtYmVyXG4gIC8qKiBUaW1lc3RhbXAgb2YgdGhlIGNhbGwgKi9cbiAgdGltZXN0YW1wOiBudW1iZXJcbiAgLyoqIFByb3ZpZGVyIElEICovXG4gIHByb3ZpZGVySWQ6IHN0cmluZ1xuICAvKiogSW50ZXJmYWNlICovXG4gIGludGVyZmFjZTogc3RyaW5nXG4gIC8qKiBNZXRob2QgbmFtZSAqL1xuICBtZXRob2Q6IHN0cmluZ1xuICAvKiogU2VyaWFsaXplZCBhcmd1bWVudHMgKi9cbiAgYXJnczogU2VyaWFsaXplZFZhbHVlW11cbiAgLyoqIFNlcmlhbGl6ZWQgcmVzdWx0ICh1bmRlZmluZWQgaWYgZXJyb3IpICovXG4gIHJlc3VsdD86IFNlcmlhbGl6ZWRWYWx1ZVxuICAvKiogRXJyb3IgbWVzc2FnZSBpZiBjYWxsIGZhaWxlZCAqL1xuICBlcnJvcj86IHN0cmluZ1xuICAvKiogRHVyYXRpb24gaW4gbWlsbGlzZWNvbmRzICovXG4gIGR1cmF0aW9uTXM6IG51bWJlclxufVxuXG4vKipcbiAqIFNlcmlhbGl6ZWQgdmFsdWUgZm9yIHN0b3JhZ2VcbiAqL1xuZXhwb3J0IHR5cGUgU2VyaWFsaXplZFZhbHVlID1cbiAgfCB7IHR5cGU6ICdudWxsJyB9XG4gIHwgeyB0eXBlOiAndW5kZWZpbmVkJyB9XG4gIHwgeyB0eXBlOiAnYm9vbGVhbic7IHZhbHVlOiBib29sZWFuIH1cbiAgfCB7IHR5cGU6ICdudW1iZXInOyB2YWx1ZTogbnVtYmVyIH1cbiAgfCB7IHR5cGU6ICdiaWdpbnQnOyB2YWx1ZTogc3RyaW5nIH1cbiAgfCB7IHR5cGU6ICdzdHJpbmcnOyB2YWx1ZTogc3RyaW5nIH1cbiAgfCB7IHR5cGU6ICdieXRlcyc7IHZhbHVlOiBzdHJpbmcgfSAvLyBiYXNlNjQgZW5jb2RlZFxuICB8IHsgdHlwZTogJ2FycmF5JzsgdmFsdWU6IFNlcmlhbGl6ZWRWYWx1ZVtdIH1cbiAgfCB7IHR5cGU6ICdvYmplY3QnOyB2YWx1ZTogUmVjb3JkPHN0cmluZywgU2VyaWFsaXplZFZhbHVlPiB9XG4gIHwgeyB0eXBlOiAnZXJyb3InOyBtZXNzYWdlOiBzdHJpbmcgfVxuXG4vKipcbiAqIENhc3NldHRlIChyZWNvcmRlZCBzZXNzaW9uKVxuICovXG5leHBvcnQgaW50ZXJmYWNlIENhc3NldHRlIHtcbiAgLyoqIEZvcm1hdCB2ZXJzaW9uICovXG4gIHZlcnNpb246IG51bWJlclxuICAvKiogV2hlbiByZWNvcmRpbmcgc3RhcnRlZCAqL1xuICBzdGFydFRpbWU6IG51bWJlclxuICAvKiogV2hlbiByZWNvcmRpbmcgZW5kZWQgKi9cbiAgZW5kVGltZT86IG51bWJlclxuICAvKiogUmVjb3JkZWQgY2FsbHMgKi9cbiAgY2FsbHM6IFJlY29yZGVkQ2FsbFtdXG4gIC8qKiBNZXRhZGF0YSAqL1xuICBtZXRhZGF0YT86IFJlY29yZDxzdHJpbmcsIHVua25vd24+XG59XG5cbi8qKlxuICogU2VyaWFsaXplIGEgdmFsdWUgZm9yIHN0b3JhZ2VcbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIHNlcmlhbGl6ZVZhbHVlKHZhbHVlOiB1bmtub3duKTogU2VyaWFsaXplZFZhbHVlIHtcbiAgaWYgKHZhbHVlID09PSBudWxsKSB7XG4gICAgcmV0dXJuIHsgdHlwZTogJ251bGwnIH1cbiAgfVxuXG4gIGlmICh2YWx1ZSA9PT0gdW5kZWZpbmVkKSB7XG4gICAgcmV0dXJuIHsgdHlwZTogJ3VuZGVmaW5lZCcgfVxuICB9XG5cbiAgaWYgKHR5cGVvZiB2YWx1ZSA9PT0gJ2Jvb2xlYW4nKSB7XG4gICAgcmV0dXJuIHsgdHlwZTogJ2Jvb2xlYW4nLCB2YWx1ZSB9XG4gIH1cblxuICBpZiAodHlwZW9mIHZhbHVlID09PSAnbnVtYmVyJykge1xuICAgIHJldHVybiB7IHR5cGU6ICdudW1iZXInLCB2YWx1ZSB9XG4gIH1cblxuICBpZiAodHlwZW9mIHZhbHVlID09PSAnYmlnaW50Jykge1xuICAgIHJldHVybiB7IHR5cGU6ICdiaWdpbnQnLCB2YWx1ZTogdmFsdWUudG9TdHJpbmcoKSB9XG4gIH1cblxuICBpZiAodHlwZW9mIHZhbHVlID09PSAnc3RyaW5nJykge1xuICAgIHJldHVybiB7IHR5cGU6ICdzdHJpbmcnLCB2YWx1ZSB9XG4gIH1cblxuICBpZiAodmFsdWUgaW5zdGFuY2VvZiBVaW50OEFycmF5KSB7XG4gICAgcmV0dXJuIHsgdHlwZTogJ2J5dGVzJywgdmFsdWU6IGJ5dGVzVG9CYXNlNjQodmFsdWUpIH1cbiAgfVxuXG4gIGlmICh2YWx1ZSBpbnN0YW5jZW9mIEVycm9yKSB7XG4gICAgcmV0dXJuIHsgdHlwZTogJ2Vycm9yJywgbWVzc2FnZTogdmFsdWUubWVzc2FnZSB9XG4gIH1cblxuICBpZiAoQXJyYXkuaXNBcnJheSh2YWx1ZSkpIHtcbiAgICByZXR1cm4geyB0eXBlOiAnYXJyYXknLCB2YWx1ZTogdmFsdWUubWFwKHNlcmlhbGl6ZVZhbHVlKSB9XG4gIH1cblxuICBpZiAodHlwZW9mIHZhbHVlID09PSAnb2JqZWN0Jykge1xuICAgIGNvbnN0IHNlcmlhbGl6ZWQ6IFJlY29yZDxzdHJpbmcsIFNlcmlhbGl6ZWRWYWx1ZT4gPSB7fVxuICAgIGZvciAoY29uc3QgW2ssIHZdIG9mIE9iamVjdC5lbnRyaWVzKHZhbHVlKSkge1xuICAgICAgc2VyaWFsaXplZFtrXSA9IHNlcmlhbGl6ZVZhbHVlKHYpXG4gICAgfVxuICAgIHJldHVybiB7IHR5cGU6ICdvYmplY3QnLCB2YWx1ZTogc2VyaWFsaXplZCB9XG4gIH1cblxuICAvLyBGYWxsYmFjazogY29udmVydCB0byBzdHJpbmdcbiAgcmV0dXJuIHsgdHlwZTogJ3N0cmluZycsIHZhbHVlOiBTdHJpbmcodmFsdWUpIH1cbn1cblxuLyoqXG4gKiBEZXNlcmlhbGl6ZSBhIHZhbHVlIGZyb20gc3RvcmFnZVxuICovXG5leHBvcnQgZnVuY3Rpb24gZGVzZXJpYWxpemVWYWx1ZShzZXJpYWxpemVkOiBTZXJpYWxpemVkVmFsdWUpOiB1bmtub3duIHtcbiAgc3dpdGNoIChzZXJpYWxpemVkLnR5cGUpIHtcbiAgICBjYXNlICdudWxsJzpcbiAgICAgIHJldHVybiBudWxsXG4gICAgY2FzZSAndW5kZWZpbmVkJzpcbiAgICAgIHJldHVybiB1bmRlZmluZWRcbiAgICBjYXNlICdib29sZWFuJzpcbiAgICAgIHJldHVybiBzZXJpYWxpemVkLnZhbHVlXG4gICAgY2FzZSAnbnVtYmVyJzpcbiAgICAgIHJldHVybiBzZXJpYWxpemVkLnZhbHVlXG4gICAgY2FzZSAnYmlnaW50JzpcbiAgICAgIHJldHVybiBCaWdJbnQoc2VyaWFsaXplZC52YWx1ZSlcbiAgICBjYXNlICdzdHJpbmcnOlxuICAgICAgcmV0dXJuIHNlcmlhbGl6ZWQudmFsdWVcbiAgICBjYXNlICdieXRlcyc6XG4gICAgICByZXR1cm4gYmFzZTY0VG9CeXRlcyhzZXJpYWxpemVkLnZhbHVlKVxuICAgIGNhc2UgJ2FycmF5JzpcbiAgICAgIHJldHVybiBzZXJpYWxpemVkLnZhbHVlLm1hcChkZXNlcmlhbGl6ZVZhbHVlKVxuICAgIGNhc2UgJ29iamVjdCc6IHtcbiAgICAgIGNvbnN0IHJlc3VsdDogUmVjb3JkPHN0cmluZywgdW5rbm93bj4gPSB7fVxuICAgICAgZm9yIChjb25zdCBbaywgdl0gb2YgT2JqZWN0LmVudHJpZXMoc2VyaWFsaXplZC52YWx1ZSkpIHtcbiAgICAgICAgcmVzdWx0W2tdID0gZGVzZXJpYWxpemVWYWx1ZSh2KVxuICAgICAgfVxuICAgICAgcmV0dXJuIHJlc3VsdFxuICAgIH1cbiAgICBjYXNlICdlcnJvcic6XG4gICAgICByZXR1cm4gbmV3IEVycm9yKHNlcmlhbGl6ZWQubWVzc2FnZSlcbiAgICBkZWZhdWx0OlxuICAgICAgcmV0dXJuIHVuZGVmaW5lZFxuICB9XG59XG5cbi8qKlxuICogQ29udmVydCBieXRlcyB0byBiYXNlNjRcbiAqL1xuZnVuY3Rpb24gYnl0ZXNUb0Jhc2U2NChieXRlczogVWludDhBcnJheSk6IHN0cmluZyB7XG4gIGlmICh0eXBlb2YgQnVmZmVyICE9PSAndW5kZWZpbmVkJykge1xuICAgIHJldHVybiBCdWZmZXIuZnJvbShieXRlcykudG9TdHJpbmcoJ2Jhc2U2NCcpXG4gIH1cbiAgLy8gQnJvd3NlciBmYWxsYmFja1xuICBsZXQgYmluYXJ5ID0gJydcbiAgZm9yIChsZXQgaSA9IDA7IGkgPCBieXRlcy5sZW5ndGg7IGkrKykge1xuICAgIGNvbnN0IGJ5dGUgPSBieXRlc1tpXVxuICAgIGlmIChieXRlICE9PSB1bmRlZmluZWQpIHtcbiAgICAgIGJpbmFyeSArPSBTdHJpbmcuZnJvbUNoYXJDb2RlKGJ5dGUpXG4gICAgfVxuICB9XG4gIHJldHVybiBidG9hKGJpbmFyeSlcbn1cblxuLyoqXG4gKiBDb252ZXJ0IGJhc2U2NCB0byBieXRlc1xuICovXG5mdW5jdGlvbiBiYXNlNjRUb0J5dGVzKGJhc2U2NDogc3RyaW5nKTogVWludDhBcnJheSB7XG4gIGlmICh0eXBlb2YgQnVmZmVyICE9PSAndW5kZWZpbmVkJykge1xuICAgIHJldHVybiBuZXcgVWludDhBcnJheShCdWZmZXIuZnJvbShiYXNlNjQsICdiYXNlNjQnKSlcbiAgfVxuICAvLyBCcm93c2VyIGZhbGxiYWNrXG4gIGNvbnN0IGJpbmFyeSA9IGF0b2IoYmFzZTY0KVxuICBjb25zdCBieXRlcyA9IG5ldyBVaW50OEFycmF5KGJpbmFyeS5sZW5ndGgpXG4gIGZvciAobGV0IGkgPSAwOyBpIDwgYmluYXJ5Lmxlbmd0aDsgaSsrKSB7XG4gICAgYnl0ZXNbaV0gPSBiaW5hcnkuY2hhckNvZGVBdChpKVxuICB9XG4gIHJldHVybiBieXRlc1xufVxuXG4vKipcbiAqIENhc3NldHRlIHJlY29yZGVyXG4gKi9cbmV4cG9ydCBjbGFzcyBDYXNzZXR0ZVJlY29yZGVyIHtcbiAgcHJpdmF0ZSBjYXNzZXR0ZTogQ2Fzc2V0dGVcbiAgcHJpdmF0ZSBzZXE6IG51bWJlciA9IDBcblxuICBjb25zdHJ1Y3RvcihtZXRhZGF0YT86IFJlY29yZDxzdHJpbmcsIHVua25vd24+KSB7XG4gICAgdGhpcy5jYXNzZXR0ZSA9IHtcbiAgICAgIHZlcnNpb246IENBU1NFVFRFX1ZFUlNJT04sXG4gICAgICBzdGFydFRpbWU6IERhdGUubm93KCksXG4gICAgICBjYWxsczogW10sXG4gICAgfVxuICAgIGlmIChtZXRhZGF0YSAhPT0gdW5kZWZpbmVkKSB7XG4gICAgICB0aGlzLmNhc3NldHRlLm1ldGFkYXRhID0gbWV0YWRhdGFcbiAgICB9XG4gIH1cblxuICAvKipcbiAgICogUmVjb3JkIGEgY2FsbFxuICAgKi9cbiAgcmVjb3JkKFxuICAgIHByb3ZpZGVySWQ6IHN0cmluZyxcbiAgICBpbnRlcmZhY2VTdHI6IHN0cmluZyxcbiAgICBtZXRob2Q6IHN0cmluZyxcbiAgICBhcmdzOiB1bmtub3duW10sXG4gICAgcmVzdWx0OiB1bmtub3duIHwgdW5kZWZpbmVkLFxuICAgIGVycm9yOiBFcnJvciB8IHVuZGVmaW5lZCxcbiAgICBkdXJhdGlvbk1zOiBudW1iZXJcbiAgKTogdm9pZCB7XG4gICAgY29uc3QgY2FsbDogUmVjb3JkZWRDYWxsID0ge1xuICAgICAgc2VxOiB0aGlzLnNlcSsrLFxuICAgICAgdGltZXN0YW1wOiBEYXRlLm5vdygpLFxuICAgICAgcHJvdmlkZXJJZCxcbiAgICAgIGludGVyZmFjZTogaW50ZXJmYWNlU3RyLFxuICAgICAgbWV0aG9kLFxuICAgICAgYXJnczogYXJncy5tYXAoc2VyaWFsaXplVmFsdWUpLFxuICAgICAgZHVyYXRpb25NcyxcbiAgICB9XG4gICAgaWYgKHJlc3VsdCAhPT0gdW5kZWZpbmVkKSB7XG4gICAgICBjYWxsLnJlc3VsdCA9IHNlcmlhbGl6ZVZhbHVlKHJlc3VsdClcbiAgICB9XG4gICAgaWYgKGVycm9yICE9PSB1bmRlZmluZWQpIHtcbiAgICAgIGNhbGwuZXJyb3IgPSBlcnJvci5tZXNzYWdlXG4gICAgfVxuICAgIHRoaXMuY2Fzc2V0dGUuY2FsbHMucHVzaChjYWxsKVxuICB9XG5cbiAgLyoqXG4gICAqIEZpbmlzaCByZWNvcmRpbmcgYW5kIHJldHVybiB0aGUgY2Fzc2V0dGVcbiAgICovXG4gIGZpbmlzaCgpOiBDYXNzZXR0ZSB7XG4gICAgdGhpcy5jYXNzZXR0ZS5lbmRUaW1lID0gRGF0ZS5ub3coKVxuICAgIHJldHVybiB0aGlzLmNhc3NldHRlXG4gIH1cblxuICAvKipcbiAgICogR2V0IGN1cnJlbnQgY2Fzc2V0dGUgKHdpdGhvdXQgZmluaXNoaW5nKVxuICAgKi9cbiAgZ2V0Q2Fzc2V0dGUoKTogQ2Fzc2V0dGUge1xuICAgIHJldHVybiB7IC4uLnRoaXMuY2Fzc2V0dGUsIGNhbGxzOiBbLi4udGhpcy5jYXNzZXR0ZS5jYWxsc10gfVxuICB9XG5cbiAgLyoqXG4gICAqIEV4cG9ydCBjYXNzZXR0ZSBhcyBKU09OXG4gICAqL1xuICB0b0pTT04oKTogc3RyaW5nIHtcbiAgICByZXR1cm4gSlNPTi5zdHJpbmdpZnkodGhpcy5maW5pc2goKSwgbnVsbCwgMilcbiAgfVxuXG4gIC8qKlxuICAgKiBFeHBvcnQgY2Fzc2V0dGUgYXMgTkRKU09OIChvbmUgY2FsbCBwZXIgbGluZSlcbiAgICovXG4gIHRvTkRKU09OKCk6IHN0cmluZyB7XG4gICAgY29uc3QgbGluZXM6IHN0cmluZ1tdID0gW1xuICAgICAgSlNPTi5zdHJpbmdpZnkoe1xuICAgICAgICB2ZXJzaW9uOiB0aGlzLmNhc3NldHRlLnZlcnNpb24sXG4gICAgICAgIHN0YXJ0VGltZTogdGhpcy5jYXNzZXR0ZS5zdGFydFRpbWUsXG4gICAgICAgIG1ldGFkYXRhOiB0aGlzLmNhc3NldHRlLm1ldGFkYXRhLFxuICAgICAgfSksXG4gICAgXVxuXG4gICAgZm9yIChjb25zdCBjYWxsIG9mIHRoaXMuY2Fzc2V0dGUuY2FsbHMpIHtcbiAgICAgIGxpbmVzLnB1c2goSlNPTi5zdHJpbmdpZnkoY2FsbCkpXG4gICAgfVxuXG4gICAgbGluZXMucHVzaChKU09OLnN0cmluZ2lmeSh7IGVuZFRpbWU6IERhdGUubm93KCkgfSkpXG5cbiAgICByZXR1cm4gbGluZXMuam9pbignXFxuJylcbiAgfVxufVxuXG4vKipcbiAqIENhc3NldHRlIHBsYXllciBmb3IgcmVwbGF5XG4gKi9cbmV4cG9ydCBjbGFzcyBDYXNzZXR0ZVBsYXllciB7XG4gIHByaXZhdGUgY2Fzc2V0dGU6IENhc3NldHRlXG4gIHByaXZhdGUgcG9zaXRpb246IE1hcDxzdHJpbmcsIG51bWJlcj4gPSBuZXcgTWFwKClcbiAgcmVhZG9ubHkgc3RyaWN0OiBib29sZWFuXG5cbiAgY29uc3RydWN0b3IoY2Fzc2V0dGU6IENhc3NldHRlLCBzdHJpY3Q6IGJvb2xlYW4gPSB0cnVlKSB7XG4gICAgdGhpcy5jYXNzZXR0ZSA9IGNhc3NldHRlXG4gICAgdGhpcy5zdHJpY3QgPSBzdHJpY3RcbiAgfVxuXG4gIC8qKlxuICAgKiBMb2FkIGNhc3NldHRlIGZyb20gSlNPTlxuICAgKi9cbiAgc3RhdGljIGZyb21KU09OKGpzb246IHN0cmluZyk6IENhc3NldHRlUGxheWVyIHtcbiAgICByZXR1cm4gbmV3IENhc3NldHRlUGxheWVyKEpTT04ucGFyc2UoanNvbikgYXMgQ2Fzc2V0dGUpXG4gIH1cblxuICAvKipcbiAgICogTG9hZCBjYXNzZXR0ZSBmcm9tIE5ESlNPTlxuICAgKi9cbiAgc3RhdGljIGZyb21OREpTT04obmRqc29uOiBzdHJpbmcpOiBDYXNzZXR0ZVBsYXllciB7XG4gICAgY29uc3QgbGluZXMgPSBuZGpzb24udHJpbSgpLnNwbGl0KCdcXG4nKVxuICAgIGNvbnN0IGZpcnN0TGluZSA9IGxpbmVzWzBdXG4gICAgY29uc3QgbGFzdExpbmUgPSBsaW5lc1tsaW5lcy5sZW5ndGggLSAxXVxuICAgIGlmICghZmlyc3RMaW5lIHx8ICFsYXN0TGluZSkge1xuICAgICAgdGhyb3cgbmV3IEVycm9yKCdJbnZhbGlkIE5ESlNPTjogbWlzc2luZyBoZWFkZXIgb3IgZm9vdGVyJylcbiAgICB9XG4gICAgY29uc3QgaGVhZGVyID0gSlNPTi5wYXJzZShmaXJzdExpbmUpIGFzIHsgdmVyc2lvbjogbnVtYmVyOyBzdGFydFRpbWU6IG51bWJlcjsgbWV0YWRhdGE/OiBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPiB9XG4gICAgY29uc3QgZm9vdGVyID0gSlNPTi5wYXJzZShsYXN0TGluZSkgYXMgeyBlbmRUaW1lOiBudW1iZXIgfVxuICAgIGNvbnN0IGNhbGxzOiBSZWNvcmRlZENhbGxbXSA9IFtdXG5cbiAgICBmb3IgKGxldCBpID0gMTsgaSA8IGxpbmVzLmxlbmd0aCAtIDE7IGkrKykge1xuICAgICAgY29uc3QgbGluZSA9IGxpbmVzW2ldXG4gICAgICBpZiAobGluZSkge1xuICAgICAgICBjYWxscy5wdXNoKEpTT04ucGFyc2UobGluZSkgYXMgUmVjb3JkZWRDYWxsKVxuICAgICAgfVxuICAgIH1cblxuICAgIGNvbnN0IGNhc3NldHRlOiBDYXNzZXR0ZSA9IHtcbiAgICAgIHZlcnNpb246IGhlYWRlci52ZXJzaW9uLFxuICAgICAgc3RhcnRUaW1lOiBoZWFkZXIuc3RhcnRUaW1lLFxuICAgICAgZW5kVGltZTogZm9vdGVyLmVuZFRpbWUsXG4gICAgICBjYWxscyxcbiAgICB9XG4gICAgaWYgKGhlYWRlci5tZXRhZGF0YSAhPT0gdW5kZWZpbmVkKSB7XG4gICAgICBjYXNzZXR0ZS5tZXRhZGF0YSA9IGhlYWRlci5tZXRhZGF0YVxuICAgIH1cbiAgICByZXR1cm4gbmV3IENhc3NldHRlUGxheWVyKGNhc3NldHRlKVxuICB9XG5cbiAgLyoqXG4gICAqIEdldCB0aGUgbmV4dCByZWNvcmRlZCBjYWxsIGZvciBhIG1ldGhvZFxuICAgKi9cbiAgbmV4dChwcm92aWRlcklkOiBzdHJpbmcsIG1ldGhvZDogc3RyaW5nKTogUmVjb3JkZWRDYWxsIHwgdW5kZWZpbmVkIHtcbiAgICBjb25zdCBrZXkgPSBgJHtwcm92aWRlcklkfToke21ldGhvZH1gXG4gICAgY29uc3QgcG9zID0gdGhpcy5wb3NpdGlvbi5nZXQoa2V5KSA/PyAwXG5cbiAgICAvLyBGaW5kIHRoZSBuZXh0IG1hdGNoaW5nIGNhbGxcbiAgICBmb3IgKGxldCBpID0gcG9zOyBpIDwgdGhpcy5jYXNzZXR0ZS5jYWxscy5sZW5ndGg7IGkrKykge1xuICAgICAgY29uc3QgY2FsbCA9IHRoaXMuY2Fzc2V0dGUuY2FsbHNbaV1cbiAgICAgIGlmIChjYWxsICE9PSB1bmRlZmluZWQgJiYgY2FsbC5wcm92aWRlcklkID09PSBwcm92aWRlcklkICYmIGNhbGwubWV0aG9kID09PSBtZXRob2QpIHtcbiAgICAgICAgdGhpcy5wb3NpdGlvbi5zZXQoa2V5LCBpICsgMSlcbiAgICAgICAgcmV0dXJuIGNhbGxcbiAgICAgIH1cbiAgICB9XG5cbiAgICByZXR1cm4gdW5kZWZpbmVkXG4gIH1cblxuICAvKipcbiAgICogUmVwbGF5IGEgcmVjb3JkZWQgY2FsbFxuICAgKi9cbiAgcmVwbGF5KGNhbGw6IFJlY29yZGVkQ2FsbCk6IHVua25vd24ge1xuICAgIGlmIChjYWxsLmVycm9yKSB7XG4gICAgICB0aHJvdyBuZXcgRXJyb3IoY2FsbC5lcnJvcilcbiAgICB9XG5cbiAgICBpZiAoY2FsbC5yZXN1bHQgPT09IHVuZGVmaW5lZCkge1xuICAgICAgcmV0dXJuIHVuZGVmaW5lZFxuICAgIH1cblxuICAgIHJldHVybiBkZXNlcmlhbGl6ZVZhbHVlKGNhbGwucmVzdWx0KVxuICB9XG5cbiAgLyoqXG4gICAqIENoZWNrIGlmIGFsbCBjYWxscyBoYXZlIGJlZW4gcmVwbGF5ZWRcbiAgICovXG4gIGlzQ29tcGxldGUoKTogYm9vbGVhbiB7XG4gICAgLy8gQ2hlY2sgaWYgd2UndmUgY29uc3VtZWQgYWxsIGNhbGxzXG4gICAgbGV0IGNvbnN1bWVkID0gMFxuICAgIGZvciAoY29uc3QgcG9zIG9mIHRoaXMucG9zaXRpb24udmFsdWVzKCkpIHtcbiAgICAgIGNvbnN1bWVkID0gTWF0aC5tYXgoY29uc3VtZWQsIHBvcylcbiAgICB9XG4gICAgcmV0dXJuIGNvbnN1bWVkID49IHRoaXMuY2Fzc2V0dGUuY2FsbHMubGVuZ3RoXG4gIH1cblxuICAvKipcbiAgICogR2V0IHJlbWFpbmluZyBjYWxsc1xuICAgKi9cbiAgcmVtYWluaW5nKCk6IFJlY29yZGVkQ2FsbFtdIHtcbiAgICBsZXQgbWF4UG9zID0gMFxuICAgIGZvciAoY29uc3QgcG9zIG9mIHRoaXMucG9zaXRpb24udmFsdWVzKCkpIHtcbiAgICAgIG1heFBvcyA9IE1hdGgubWF4KG1heFBvcywgcG9zKVxuICAgIH1cbiAgICByZXR1cm4gdGhpcy5jYXNzZXR0ZS5jYWxscy5zbGljZShtYXhQb3MpXG4gIH1cblxuICAvKipcbiAgICogUmVzZXQgcGxheWJhY2sgcG9zaXRpb25cbiAgICovXG4gIHJlc2V0KCk6IHZvaWQge1xuICAgIHRoaXMucG9zaXRpb24uY2xlYXIoKVxuICB9XG5cbiAgLyoqXG4gICAqIEdldCBjYXNzZXR0ZSBtZXRhZGF0YVxuICAgKi9cbiAgZ2V0TWV0YWRhdGEoKTogUmVjb3JkPHN0cmluZywgdW5rbm93bj4gfCB1bmRlZmluZWQge1xuICAgIHJldHVybiB0aGlzLmNhc3NldHRlLm1ldGFkYXRhXG4gIH1cbn1cblxuLyoqXG4gKiBSZWNvcmRpbmcgd3JhcHBlciBjb25maWd1cmF0aW9uXG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgUmVjb3JkaW5nV3JhcHBlckNvbmZpZyB7XG4gIC8qKiBSZWNvcmRlciB0byB1c2UgKi9cbiAgcmVjb3JkZXI6IENhc3NldHRlUmVjb3JkZXJcbiAgLyoqIE1ldGhvZHMgdG8gZXhjbHVkZSBmcm9tIHJlY29yZGluZyAqL1xuICBleGNsdWRlTWV0aG9kcz86IHN0cmluZ1tdXG59XG5cbi8qKlxuICogQ3JlYXRlIGEgcmVjb3JkaW5nIHdyYXBwZXIgZm9yIGEgcHJvdmlkZXJcbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIGNyZWF0ZVJlY29yZGluZ1dyYXBwZXIoXG4gIHByb3ZpZGVyOiBQcm92aWRlcixcbiAgY29uZmlnOiBSZWNvcmRpbmdXcmFwcGVyQ29uZmlnXG4pOiBQcm92aWRlciB7XG4gIGNvbnN0IHsgcmVjb3JkZXIsIGV4Y2x1ZGVNZXRob2RzID0gW10gfSA9IGNvbmZpZ1xuXG4gIGNvbnN0IGludGVyZmFjZVN0ciA9IGZvcm1hdEludGVyZmFjZVN0cmluZyhwcm92aWRlci53aXRJbnRlcmZhY2UpXG4gIGNvbnN0IGV4Y2x1ZGVTZXQgPSBuZXcgU2V0KGV4Y2x1ZGVNZXRob2RzKVxuXG4gIC8vIEdldCB0aGUgb3JpZ2luYWwgaW1wb3J0c1xuICBjb25zdCBvcmlnaW5hbEltcG9ydHMgPSBwcm92aWRlci5nZXRJbXBvcnRzKClcblxuICAvLyBXcmFwIGVhY2ggbWV0aG9kXG4gIGNvbnN0IHdyYXBwZWRJbXBvcnRzOiBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPiA9IHt9XG5cbiAgZm9yIChjb25zdCBbbWV0aG9kTmFtZSwgbWV0aG9kXSBvZiBPYmplY3QuZW50cmllcyhvcmlnaW5hbEltcG9ydHMpKSB7XG4gICAgaWYgKHR5cGVvZiBtZXRob2QgIT09ICdmdW5jdGlvbicpIHtcbiAgICAgIHdyYXBwZWRJbXBvcnRzW21ldGhvZE5hbWVdID0gbWV0aG9kXG4gICAgICBjb250aW51ZVxuICAgIH1cblxuICAgIGlmIChleGNsdWRlU2V0LmhhcyhtZXRob2ROYW1lKSkge1xuICAgICAgd3JhcHBlZEltcG9ydHNbbWV0aG9kTmFtZV0gPSBtZXRob2RcbiAgICAgIGNvbnRpbnVlXG4gICAgfVxuXG4gICAgLy8gQ3JlYXRlIHdyYXBwZWQgbWV0aG9kXG4gICAgd3JhcHBlZEltcG9ydHNbbWV0aG9kTmFtZV0gPSAoLi4uYXJnczogdW5rbm93bltdKSA9PiB7XG4gICAgICBjb25zdCBzdGFydFRpbWUgPSBwZXJmb3JtYW5jZS5ub3coKVxuXG4gICAgICB0cnkge1xuICAgICAgICBjb25zdCByZXN1bHQgPSAobWV0aG9kIGFzICguLi5hcmdzOiB1bmtub3duW10pID0+IHVua25vd24pKC4uLmFyZ3MpXG5cbiAgICAgICAgLy8gSGFuZGxlIGFzeW5jIHJlc3VsdHNcbiAgICAgICAgaWYgKHJlc3VsdCBpbnN0YW5jZW9mIFByb21pc2UpIHtcbiAgICAgICAgICByZXR1cm4gcmVzdWx0XG4gICAgICAgICAgICAudGhlbigoYXN5bmNSZXN1bHQpID0+IHtcbiAgICAgICAgICAgICAgY29uc3QgZHVyYXRpb25NcyA9IHBlcmZvcm1hbmNlLm5vdygpIC0gc3RhcnRUaW1lXG4gICAgICAgICAgICAgIHJlY29yZGVyLnJlY29yZChcbiAgICAgICAgICAgICAgICBwcm92aWRlci5pZCxcbiAgICAgICAgICAgICAgICBpbnRlcmZhY2VTdHIsXG4gICAgICAgICAgICAgICAgbWV0aG9kTmFtZSxcbiAgICAgICAgICAgICAgICBhcmdzLFxuICAgICAgICAgICAgICAgIGFzeW5jUmVzdWx0LFxuICAgICAgICAgICAgICAgIHVuZGVmaW5lZCxcbiAgICAgICAgICAgICAgICBkdXJhdGlvbk1zXG4gICAgICAgICAgICAgIClcbiAgICAgICAgICAgICAgcmV0dXJuIGFzeW5jUmVzdWx0XG4gICAgICAgICAgICB9KVxuICAgICAgICAgICAgLmNhdGNoKChlcnJvcikgPT4ge1xuICAgICAgICAgICAgICBjb25zdCBkdXJhdGlvbk1zID0gcGVyZm9ybWFuY2Uubm93KCkgLSBzdGFydFRpbWVcbiAgICAgICAgICAgICAgcmVjb3JkZXIucmVjb3JkKFxuICAgICAgICAgICAgICAgIHByb3ZpZGVyLmlkLFxuICAgICAgICAgICAgICAgIGludGVyZmFjZVN0cixcbiAgICAgICAgICAgICAgICBtZXRob2ROYW1lLFxuICAgICAgICAgICAgICAgIGFyZ3MsXG4gICAgICAgICAgICAgICAgdW5kZWZpbmVkLFxuICAgICAgICAgICAgICAgIGVycm9yIGluc3RhbmNlb2YgRXJyb3IgPyBlcnJvciA6IG5ldyBFcnJvcihTdHJpbmcoZXJyb3IpKSxcbiAgICAgICAgICAgICAgICBkdXJhdGlvbk1zXG4gICAgICAgICAgICAgIClcbiAgICAgICAgICAgICAgdGhyb3cgZXJyb3JcbiAgICAgICAgICAgIH0pXG4gICAgICAgIH1cblxuICAgICAgICAvLyBTeW5jIHJlc3VsdFxuICAgICAgICBjb25zdCBkdXJhdGlvbk1zID0gcGVyZm9ybWFuY2Uubm93KCkgLSBzdGFydFRpbWVcbiAgICAgICAgcmVjb3JkZXIucmVjb3JkKFxuICAgICAgICAgIHByb3ZpZGVyLmlkLFxuICAgICAgICAgIGludGVyZmFjZVN0cixcbiAgICAgICAgICBtZXRob2ROYW1lLFxuICAgICAgICAgIGFyZ3MsXG4gICAgICAgICAgcmVzdWx0LFxuICAgICAgICAgIHVuZGVmaW5lZCxcbiAgICAgICAgICBkdXJhdGlvbk1zXG4gICAgICAgIClcblxuICAgICAgICByZXR1cm4gcmVzdWx0XG4gICAgICB9IGNhdGNoIChlcnJvcikge1xuICAgICAgICBjb25zdCBkdXJhdGlvbk1zID0gcGVyZm9ybWFuY2Uubm93KCkgLSBzdGFydFRpbWVcbiAgICAgICAgcmVjb3JkZXIucmVjb3JkKFxuICAgICAgICAgIHByb3ZpZGVyLmlkLFxuICAgICAgICAgIGludGVyZmFjZVN0cixcbiAgICAgICAgICBtZXRob2ROYW1lLFxuICAgICAgICAgIGFyZ3MsXG4gICAgICAgICAgdW5kZWZpbmVkLFxuICAgICAgICAgIGVycm9yIGluc3RhbmNlb2YgRXJyb3IgPyBlcnJvciA6IG5ldyBFcnJvcihTdHJpbmcoZXJyb3IpKSxcbiAgICAgICAgICBkdXJhdGlvbk1zXG4gICAgICAgIClcbiAgICAgICAgdGhyb3cgZXJyb3JcbiAgICAgIH1cbiAgICB9XG4gIH1cblxuICAvLyBSZXR1cm4gd3JhcHBlZCBwcm92aWRlclxuICByZXR1cm4ge1xuICAgIGlkOiBwcm92aWRlci5pZCxcbiAgICB3aXRJbnRlcmZhY2U6IHByb3ZpZGVyLndpdEludGVyZmFjZSxcbiAgICBzdGF0ZTogcHJvdmlkZXIuc3RhdGUsXG4gICAgY2FwYWJpbGl0aWVzOiAoKSA9PiBwcm92aWRlci5jYXBhYmlsaXRpZXMoKSxcbiAgICBpbml0OiAoY3R4OiBQcm92aWRlckNvbnRleHQpID0+IHByb3ZpZGVyLmluaXQoY3R4KSxcbiAgICBnZXRJbXBvcnRzOiAoKSA9PiB3cmFwcGVkSW1wb3J0cyxcbiAgICBjbG9zZTogKCkgPT4gcHJvdmlkZXIuY2xvc2UoKSxcbiAgfVxufVxuXG4vKipcbiAqIFJlcGxheSB3cmFwcGVyIGNvbmZpZ3VyYXRpb25cbiAqL1xuZXhwb3J0IGludGVyZmFjZSBSZXBsYXlXcmFwcGVyQ29uZmlnIHtcbiAgLyoqIFBsYXllciB0byB1c2UgKi9cbiAgcGxheWVyOiBDYXNzZXR0ZVBsYXllclxuICAvKiogTWV0aG9kcyB0byBleGNsdWRlIGZyb20gcmVwbGF5ICh3aWxsIGNhbGwgcmVhbCBpbXBsZW1lbnRhdGlvbikgKi9cbiAgZXhjbHVkZU1ldGhvZHM/OiBzdHJpbmdbXVxuICAvKiogV2hldGhlciB0byB0aHJvdyBvbiBtaXNzaW5nIHJlY29yZGluZ3MgKi9cbiAgc3RyaWN0PzogYm9vbGVhblxufVxuXG4vKipcbiAqIENyZWF0ZSBhIHJlcGxheSB3cmFwcGVyIGZvciBhIHByb3ZpZGVyXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBjcmVhdGVSZXBsYXlXcmFwcGVyKFxuICBwcm92aWRlcjogUHJvdmlkZXIsXG4gIGNvbmZpZzogUmVwbGF5V3JhcHBlckNvbmZpZ1xuKTogUHJvdmlkZXIge1xuICBjb25zdCB7IHBsYXllciwgZXhjbHVkZU1ldGhvZHMgPSBbXSwgc3RyaWN0ID0gdHJ1ZSB9ID0gY29uZmlnXG5cbiAgY29uc3QgZXhjbHVkZVNldCA9IG5ldyBTZXQoZXhjbHVkZU1ldGhvZHMpXG5cbiAgLy8gR2V0IHRoZSBvcmlnaW5hbCBpbXBvcnRzXG4gIGNvbnN0IG9yaWdpbmFsSW1wb3J0cyA9IHByb3ZpZGVyLmdldEltcG9ydHMoKVxuXG4gIC8vIFdyYXAgZWFjaCBtZXRob2RcbiAgY29uc3Qgd3JhcHBlZEltcG9ydHM6IFJlY29yZDxzdHJpbmcsIHVua25vd24+ID0ge31cblxuICBmb3IgKGNvbnN0IFttZXRob2ROYW1lLCBtZXRob2RdIG9mIE9iamVjdC5lbnRyaWVzKG9yaWdpbmFsSW1wb3J0cykpIHtcbiAgICBpZiAodHlwZW9mIG1ldGhvZCAhPT0gJ2Z1bmN0aW9uJykge1xuICAgICAgd3JhcHBlZEltcG9ydHNbbWV0aG9kTmFtZV0gPSBtZXRob2RcbiAgICAgIGNvbnRpbnVlXG4gICAgfVxuXG4gICAgaWYgKGV4Y2x1ZGVTZXQuaGFzKG1ldGhvZE5hbWUpKSB7XG4gICAgICB3cmFwcGVkSW1wb3J0c1ttZXRob2ROYW1lXSA9IG1ldGhvZFxuICAgICAgY29udGludWVcbiAgICB9XG5cbiAgICAvLyBDcmVhdGUgd3JhcHBlZCBtZXRob2QgdGhhdCByZXBsYXlzIGZyb20gY2Fzc2V0dGVcbiAgICB3cmFwcGVkSW1wb3J0c1ttZXRob2ROYW1lXSA9ICguLi5hcmdzOiB1bmtub3duW10pID0+IHtcbiAgICAgIGNvbnN0IHJlY29yZGVkID0gcGxheWVyLm5leHQocHJvdmlkZXIuaWQsIG1ldGhvZE5hbWUpXG5cbiAgICAgIGlmICghcmVjb3JkZWQpIHtcbiAgICAgICAgaWYgKHN0cmljdCkge1xuICAgICAgICAgIHRocm93IG5ldyBFcnJvcihcbiAgICAgICAgICAgIGBObyByZWNvcmRlZCBjYWxsIGZvciAke3Byb3ZpZGVyLmlkfS4ke21ldGhvZE5hbWV9LiBgICtcbiAgICAgICAgICAgIGBSZW1haW5pbmcgY2FsbHM6ICR7cGxheWVyLnJlbWFpbmluZygpLmxlbmd0aH1gXG4gICAgICAgICAgKVxuICAgICAgICB9XG4gICAgICAgIC8vIEZhbGwgYmFjayB0byByZWFsIGltcGxlbWVudGF0aW9uXG4gICAgICAgIHJldHVybiAobWV0aG9kIGFzICguLi5hcmdzOiB1bmtub3duW10pID0+IHVua25vd24pKC4uLmFyZ3MpXG4gICAgICB9XG5cbiAgICAgIC8vIFJlcGxheSB0aGUgcmVjb3JkZWQgcmVzdWx0XG4gICAgICByZXR1cm4gcGxheWVyLnJlcGxheShyZWNvcmRlZClcbiAgICB9XG4gIH1cblxuICAvLyBSZXR1cm4gd3JhcHBlZCBwcm92aWRlclxuICByZXR1cm4ge1xuICAgIGlkOiBwcm92aWRlci5pZCxcbiAgICB3aXRJbnRlcmZhY2U6IHByb3ZpZGVyLndpdEludGVyZmFjZSxcbiAgICBzdGF0ZTogcHJvdmlkZXIuc3RhdGUsXG4gICAgY2FwYWJpbGl0aWVzOiAoKSA9PiBwcm92aWRlci5jYXBhYmlsaXRpZXMoKSxcbiAgICBpbml0OiAoY3R4OiBQcm92aWRlckNvbnRleHQpID0+IHByb3ZpZGVyLmluaXQoY3R4KSxcbiAgICBnZXRJbXBvcnRzOiAoKSA9PiB3cmFwcGVkSW1wb3J0cyxcbiAgICBjbG9zZTogKCkgPT4gcHJvdmlkZXIuY2xvc2UoKSxcbiAgfVxufVxuXG4vKipcbiAqIFdyYXAgYSBwcm92aWRlciBmb3IgcmVjb3JkaW5nXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiB3aXRoUmVjb3JkaW5nKFxuICBwcm92aWRlcjogUHJvdmlkZXIsXG4gIHJlY29yZGVyOiBDYXNzZXR0ZVJlY29yZGVyLFxuICBvcHRpb25zPzogUGFydGlhbDxPbWl0PFJlY29yZGluZ1dyYXBwZXJDb25maWcsICdyZWNvcmRlcic+PlxuKTogUHJvdmlkZXIge1xuICByZXR1cm4gY3JlYXRlUmVjb3JkaW5nV3JhcHBlcihwcm92aWRlciwgeyByZWNvcmRlciwgLi4ub3B0aW9ucyB9KVxufVxuXG4vKipcbiAqIFdyYXAgYSBwcm92aWRlciBmb3IgcmVwbGF5XG4gKi9cbmV4cG9ydCBmdW5jdGlvbiB3aXRoUmVwbGF5KFxuICBwcm92aWRlcjogUHJvdmlkZXIsXG4gIHBsYXllcjogQ2Fzc2V0dGVQbGF5ZXIsXG4gIG9wdGlvbnM/OiBQYXJ0aWFsPE9taXQ8UmVwbGF5V3JhcHBlckNvbmZpZywgJ3BsYXllcic+PlxuKTogUHJvdmlkZXIge1xuICByZXR1cm4gY3JlYXRlUmVwbGF5V3JhcHBlcihwcm92aWRlciwgeyBwbGF5ZXIsIC4uLm9wdGlvbnMgfSlcbn1cbiIsICJleHBvcnQgeyByZWdpc3RlckNvcmVQbHVnaW5zIH0gZnJvbSAnLi4vY2h1bmstWFZOVFg3QzMuanMnO1xuZXhwb3J0IHsgQ29tcG9uZW50TG9hZGVyLCBSdW50aW1lQmluZGdlbiwgY3JlYXRlQ29tcG9uZW50TG9hZGVyLCBjcmVhdGVSdW50aW1lQmluZGdlbiwgcGFyc2VDb21wb25lbnRJbXBvcnRzIH0gZnJvbSAnLi4vY2h1bmstRjI1TkVCSDcuanMnO1xuZXhwb3J0IHsgQWxsb3dBbGxQb2xpY3ksIENvbmZpZ3VyYWJsZVBvbGljeSwgRGVueUFsbFBvbGljeSwgUG9seWZpbGwsIGNyZWF0ZUNsaVBvbGljeSwgY3JlYXRlRGV2UG9seWZpbGwsIGNyZWF0ZUpjb1BvbHlmaWxsLCBjcmVhdGVNYW5pZmVzdCwgY3JlYXRlUG9saWN5LCBjcmVhdGVQb2x5ZmlsbCwgY3JlYXRlU2FmZVBvbGljeSwgbG9hZE1hbmlmZXN0LCBsb2FkTWFuaWZlc3RGb3JDb21wb25lbnQsIG1lcmdlUG9saWNpZXMsIHBhcnNlTWFuaWZlc3QsIHNlcmlhbGl6ZU1hbmlmZXN0LCB2YWxpZGF0ZUV4cG9ydHMsIHZhbGlkYXRlTWFuaWZlc3QsIHZlcmlmeUNvbXBvbmVudEhhc2ggfSBmcm9tICcuLi9jaHVuay1XNENDNUtHVy5qcyc7XG5leHBvcnQgeyBQbHVnaW5SZWdpc3RyeSwgZ2xvYmFsUmVnaXN0cnksIHJlZ2lzdGVyTGF6eVBsdWdpbiwgcmVnaXN0ZXJQbHVnaW4gfSBmcm9tICcuLi9jaHVuay01TzNaRVJZQy5qcyc7XG5leHBvcnQgeyBSZXNvdXJjZUNvbnRleHQsIGNvbnRleHRGcm9tQ29uZmlnLCBnbG9iYWxSZXNvdXJjZUNvbnRleHQgfSBmcm9tICcuLi9jaHVuay1OQkoyUjdBQS5qcyc7XG5pbXBvcnQgJy4uL2NodW5rLVRWMzZPTUJYLmpzJztcbmV4cG9ydCB7IGZvcm1hdEludGVyZmFjZVN0cmluZywgaW50ZXJmYWNlTWF0Y2hlcywgcGFyc2VJbnRlcmZhY2VTdHJpbmcgfSBmcm9tICcuLi9jaHVuay00UVZMT0FPSS5qcyc7XG5leHBvcnQgeyBJbXBsZW1lbnRhdGlvbk5vdEZvdW5kRXJyb3IsIE1hbmlmZXN0RXJyb3IsIFBsdWdpbk5vdEZvdW5kRXJyb3IsIFBvbGljeURlbmllZEVycm9yLCBXYXNpRXJyb3IsIFdhc2lFcnJvckNvZGUgfSBmcm9tICcuLi9jaHVuay1WTk9GQ09HRy5qcyc7XG5pbXBvcnQgJy4uL2NodW5rLVBaNUFZMzJDLmpzJztcbi8vIyBzb3VyY2VNYXBwaW5nVVJMPWluZGV4LmpzLm1hcFxuLy8jIHNvdXJjZU1hcHBpbmdVUkw9aW5kZXguanMubWFwIiwgIi8qKlxuICogQ2FwLW5hbWUg4oaSIGltcG9ydC1idW5kbGUgbWFwcGluZy5cbiAqXG4gKiBUaGUgYWRhcHRlci1qcyBndWVzdCBjYWxscyBgZ3JhbnQtY2FwKG5hbWUsIHNjb3BlKWAgdG8gYXR0YWNoXG4gKiBpbXBvcnRzIHRvIGEgY29tcG9uZW50LWxpbmtlci4gVGhpcyBtb2R1bGUgdHJhbnNsYXRlcyBlYWNoIG5hbWVcbiAqIGZyb20gd2FzbW9zJ3MgY2Fub25pY2FsIGNhcCB2b2NhYnVsYXJ5IGludG8gdGhlIEpTIGltcG9ydCBidW5kbGVcbiAqIGEgbmVzdGVkIGNvbXBvbmVudCBhY3R1YWxseSBjb25zdW1lcyBhdCBgV2ViQXNzZW1ibHkuaW5zdGFudGlhdGVgXG4gKiB0aW1lLlxuICpcbiAqIEtlZXAgaW4gc3luYyB3aXRoOlxuICogIC0gd2FzbW9zL3NyYy9saWIucnMgOjogYXBwbHlfbmFtZWRfY2FwXG4gKiAgLSB3YXNtb3Mvd2l0L2RlcHMvaG9zdC1qcy9jb21wb25lbnQud2l0IDo6IGdyYW50LWNhcCBkb2NzdHJpbmdcbiAqXG4gKiBUaGUgTVZQIGJyb3dzZXIvV29ya2VyIGJhY2tlbmRzIG9ubHkgYWNjZXB0IHRoZSBXQVNJIGFsaWFzZXMg4oCUXG4gKiBldmVyeSBvdGhlciBuYW1lIGluIHRoZSB3YXNtb3MgcmVnaXN0cnkgcmVmZXJzIHRvIGEgd2FzbXRpbWUtXG4gKiBpbnRlcm5hbCBzdWItc3VyZmFjZSB3aXRoIG5vIEpTIGFuYWxvZ3VlLlxuICovXG5cbmltcG9ydCB7IGNyZWF0ZVBvbHlmaWxsLCBjcmVhdGVTYWZlUG9saWN5IH0gZnJvbSAnQHRlZ21lbnR1bS93YXNpLXBvbHlmaWxsL3dhc2lwMidcbmltcG9ydCB7IHJhbmRvbVBsdWdpbiB9IGZyb20gJ0B0ZWdtZW50dW0vd2FzaS1wb2x5ZmlsbC93YXNpcDIvcGx1Z2lucy9yYW5kb20nXG5pbXBvcnQge1xuICBtb25vdG9uaWNDbG9ja1BsdWdpbixcbiAgd2FsbENsb2NrUGx1Z2luLFxufSBmcm9tICdAdGVnbWVudHVtL3dhc2ktcG9seWZpbGwvd2FzaXAyL3BsdWdpbnMvY2xvY2tzJ1xuaW1wb3J0IHsgcG9sbFBsdWdpbiwgc3RyZWFtc1BsdWdpbiwgZXJyb3JQbHVnaW4gfSBmcm9tICdAdGVnbWVudHVtL3dhc2ktcG9seWZpbGwvd2FzaXAyL3BsdWdpbnMvaW8nXG5cbmV4cG9ydCB0eXBlIENhcE5hbWUgPVxuICB8ICd3YXNpJ1xuICB8ICd3YXNpLXAyJ1xuICB8ICd3YXNpLXAyLXB1cmUnXG4gIHwgJ3dvcmtlcnM6a3YnXG4gIHwgJ2Jyb3dzZXI6Y29uc29sZSdcbiAgfCAnYnJvd3NlcjpmZXRjaCdcbiAgfCAnYnJvd3NlcjpzdG9yYWdlJ1xuXG5leHBvcnQgaW50ZXJmYWNlIENhcEdyYW50IHtcbiAgcmVhZG9ubHkgbmFtZTogQ2FwTmFtZVxuICByZWFkb25seSBzY29wZT86IHN0cmluZ1xufVxuXG4vKipcbiAqIEtub3duLWdvb2QgY2FwcyBmb3IgdGhlIHNoYXJlZCBKUyBob3N0LiBOYW1lcyBvdXRzaWRlIHRoaXMgc2V0IGFyZVxuICogcmVqZWN0ZWQgYXQgYGdyYW50Q2FwYCB0aW1lLlxuICpcbiAqIFRoZSB1bmlvbiBjb3ZlcnMgZXZlcnkgSlMtc2lkZSBjYXAgZWl0aGVyIGJhY2tlbmQgcmVjb2duaXplcy5cbiAqIENyb3NzLWJhY2tlbmQgY2FwcyBzdGF5IGluIHRoZSBzaGFyZWQgbGlzdCBzbyBhIHNpbmdsZSBwb3J0YWJsZVxuICogY29udHJvbCBwbGFuZSdzIG1hbmlmZXN0IHBhc3NlcyBuYW1lIHZhbGlkYXRpb24gb24gYm90aDpcbiAqXG4gKiAgLSBgd29ya2VyczprdmAg4oCUIFdvcmtlcnMtb25seS4gd2FzbXdvcmtlcnMgZGlzcGF0Y2hlcyB0byBhIENGIEtWXG4gKiAgICBiaW5kaW5nOyB3YXNtYnJvd3NlcnMgcmVqZWN0cyBpdCB2aWFcbiAqICAgIGBIb3N0SnNPcHRpb25zLmRlbmllZENhcFByZWZpeGVzID0gWyd3b3JrZXJzOiddYC5cbiAqICAtIGBicm93c2VyOntjb25zb2xlLGZldGNoLHN0b3JhZ2V9YCDigJQgYnJvd3Nlci1vbmx5LiB3YXNtYnJvd3NlcnNcbiAqICAgIHdpcmVzIHdhc2ktcG9seWZpbGwncyBicm93c2VyIGltcG9ydCBidW5kbGVzOyB3YXNtd29ya2Vyc1xuICogICAgcmVqZWN0cyB2aWEgYEhvc3RKc09wdGlvbnMuZGVuaWVkQ2FwUHJlZml4ZXMgPSBbJ2Jyb3dzZXI6J11gLlxuICpcbiAqIFNlZSBgQ29tcG9uZW50TGlua2VyLmdyYW50Q2FwYCBpbiBob3N0LWpzLnRzIGZvciB0aGUgdHdvLXN0YWdlXG4gKiBjaGVjay5cbiAqL1xuZXhwb3J0IGNvbnN0IEFDQ0VQVEVEX0NBUFM6IHJlYWRvbmx5IENhcE5hbWVbXSA9IFtcbiAgJ3dhc2knLFxuICAnd2FzaS1wMicsXG4gICd3YXNpLXAyLXB1cmUnLFxuICAnd29ya2VyczprdicsXG4gICdicm93c2VyOmNvbnNvbGUnLFxuICAnYnJvd3NlcjpmZXRjaCcsXG4gICdicm93c2VyOnN0b3JhZ2UnLFxuXVxuXG5leHBvcnQgZnVuY3Rpb24gaXNBY2NlcHRlZENhcChuYW1lOiBzdHJpbmcpOiBuYW1lIGlzIENhcE5hbWUge1xuICByZXR1cm4gKEFDQ0VQVEVEX0NBUFMgYXMgcmVhZG9ubHkgc3RyaW5nW10pLmluY2x1ZGVzKG5hbWUpXG59XG5cbi8qKlxuICogQnVpbGQgdGhlIGltcG9ydCBvYmplY3QgYSBuZXN0ZWQgY29tcG9uZW50IG5lZWRzLCBnaXZlbiB0aGUgbGlzdFxuICogb2YgZ3JhbnRzIGF0dGFjaGVkIHRvIGl0cyBsaW5rZXIuXG4gKlxuICogYHdhc2ktcDJgIGFuZCBgd2FzaWAgYm90aCByZXNvbHZlIHRvIHRoZSBmdWxsIFdBU0kgMC4yIGJhc2VsaW5lLlxuICogYHdhc2ktcDItcHVyZWAgbmFycm93cyB0byB0aGUgZGV0ZXJtaW5pc3RpYyBzdWJzZXQgKHJhbmRvbSxcbiAqIGNsb2NrcywgaW8pIOKAlCBubyBmaWxlc3lzdGVtLCBzb2NrZXRzLCBodHRwLCBvciBDTEkuXG4gKlxuICogTXVsdGlwbGUgZ3JhbnRzIG1lcmdlOyBsYXRlciBncmFudHMgb3ZlcnJpZGUgZWFybGllciBvbmVzIG9uIGtleVxuICogY29sbGlzaW9uLiBVbmtub3duIGdyYW50cyB0aHJvdyDigJQgdGhlIGFkYXB0ZXIgcmVqZWN0cyB0aGVtXG4gKiB1cHN0cmVhbSBzbyB0aGlzIGlzIGEgc2FmZXR5IG5ldCBmb3IgZGlyZWN0IEpTIGNhbGxlcnMuXG4gKi9cbmV4cG9ydCBhc3luYyBmdW5jdGlvbiBidWlsZEltcG9ydHNGcm9tQ2FwcyhcbiAgZ3JhbnRzOiByZWFkb25seSBDYXBHcmFudFtdLFxuICBpbnRlcmZhY2VzOiByZWFkb25seSBzdHJpbmdbXSxcbik6IFByb21pc2U8UmVjb3JkPHN0cmluZywgUmVjb3JkPHN0cmluZywgdW5rbm93bj4+PiB7XG4gIGNvbnN0IHBvbHlmaWxsID0gY3JlYXRlUG9seWZpbGwoeyBwb2xpY3k6IGNyZWF0ZVNhZmVQb2xpY3koKSB9KVxuXG4gIC8vIEJhc2VsaW5lIHBsdWdpbnMgZXZlcnkgZ3JhbnQgYWN0aXZhdGVzLiB3YXNpLXBvbHlmaWxsJ3MgcG9saWN5XG4gIC8vIGdhdGVzIHdoaWNoIG9mIHRoZXNlIGFjdHVhbGx5IGZsb3cgdGhyb3VnaCB0byB0aGUgZ3Vlc3QuXG4gIHBvbHlmaWxsLnJlZ2lzdGVyUGx1Z2luKHJhbmRvbVBsdWdpbilcbiAgcG9seWZpbGwucmVnaXN0ZXJQbHVnaW4obW9ub3RvbmljQ2xvY2tQbHVnaW4pXG4gIHBvbHlmaWxsLnJlZ2lzdGVyUGx1Z2luKHdhbGxDbG9ja1BsdWdpbilcbiAgcG9seWZpbGwucmVnaXN0ZXJQbHVnaW4oZXJyb3JQbHVnaW4pXG4gIHBvbHlmaWxsLnJlZ2lzdGVyUGx1Z2luKHBvbGxQbHVnaW4pXG4gIHBvbHlmaWxsLnJlZ2lzdGVyUGx1Z2luKHN0cmVhbXNQbHVnaW4pXG5cbiAgY29uc3QgYWxsb3dGdWxsID0gZ3JhbnRzLnNvbWUoKGcpID0+IGcubmFtZSA9PT0gJ3dhc2knIHx8IGcubmFtZSA9PT0gJ3dhc2ktcDInKVxuICBjb25zdCBhbGxvd1B1cmUgPSBncmFudHMuc29tZSgoZykgPT4gZy5uYW1lID09PSAnd2FzaS1wMi1wdXJlJylcblxuICBpZiAoIWFsbG93RnVsbCAmJiAhYWxsb3dQdXJlKSB7XG4gICAgLy8gTm8gV0FTSSBncmFudHMg4oCUIHJldHVybiBhbiBlbXB0eSBpbXBvcnQgYnVuZGxlLiBOZXN0ZWRcbiAgICAvLyBjb21wb25lbnRzIHdpdGhvdXQgV0FTSSBpbXBvcnRzIHN0aWxsIHdvcmsuXG4gICAgcmV0dXJuIHt9XG4gIH1cblxuICAvLyBUT0RPKHBoYXNlLTIpOiB3aGVuIGFsbG93RnVsbCwgYWRkIGZpbGVzeXN0ZW0vc29ja2V0cy9odHRwL2NsaVxuICAvLyBwbHVnaW5zIGZyb20gd2FzaS1wb2x5ZmlsbC4gTVZQIG9ubHkgd2lyZXMgdGhlIHB1cmUgc3Vic2V0IHNpbmNlXG4gIC8vIHRoYXQncyB3aGF0IGd1ZXN0LWRlbW8tcG9ydGFibGUgZXhlcmNpc2VzIChub3RoaW5nKS5cblxuICBjb25zdCB7IGltcG9ydHMgfSA9IGF3YWl0IHBvbHlmaWxsLmZvckludGVyZmFjZXMoWy4uLmludGVyZmFjZXNdKVxuICByZXR1cm4gaW1wb3J0cyBhcyBSZWNvcmQ8c3RyaW5nLCBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPj5cbn1cbiIsICIvKipcbiAqIENvbXBvbmVudC12YWwg4oaUIEpTIHZhbHVlIG1hcnNoYWxpbmcgZm9yIG5lc3RlZC1jb21wb25lbnQgaW52b2NhdGlvbi5cbiAqXG4gKiBob3N0OmpzL2NvbXBvbmVudCBkZWZpbmVzIHRoZSBgY29tcG9uZW50LXZhbGAgdmFyaWFudCB3aXRoIGFuXG4gKiBhcmVuYS1iYXNlZCBlbmNvZGluZyBmb3IgY29udGFpbmVyIHR5cGVzIChyZWNvcmQgLyB2YXJpYW50IC8gbGlzdCAvXG4gKiBvcHRpb24gLyByZXN1bHQgLyB0dXBsZSAvIGVudW0gLyBmbGFncykuIENvbnRhaW5lciBjYXNlcyBzdG9yZSBgdTMyYFxuICogaW5kaWNlcyBpbnRvIGEgc2VwYXJhdGVseS1wYXNzZWQgZmxhdCBhcnJheSBvZiBub2Rlczsgb25seSB0aGUgZmlyc3RcbiAqIE4gZW50cmllcyBpbiB0aGUgYXJlbmEgYXJlIFwicm9vdHNcIiAoZnVuY3Rpb24gcGFyYW1zIC8gcmVzdWx0cykuXG4gKlxuICogIyMgU3ltbWV0cnkgbm90ZVxuICpcbiAqIGB1bndyYXBBcmdzYCAoYXJlbmEg4oaSIEpTKSBpcyB3ZWxsLWRlZmluZWQ6IHRoZSBXSVQgc2lnbmF0dXJlIHRlbGxzXG4gKiBqY28ncyB0cmFuc3BpbGVkIGV4cG9ydCBleGFjdGx5IHdoaWNoIEpTIHNoYXBlIHRvIGV4cGVjdCBmb3IgZWFjaFxuICoga2luZCBvZiBjb250YWluZXIuIFJlY29yZHMgYmVjb21lIHBsYWluIG9iamVjdHMgd2l0aCB0aGUgZmllbGRcbiAqIG5hbWVzIGFzIGtleXM7IHZhcmlhbnRzIGJlY29tZSBgeyB0YWcsIHZhbD8gfWA7IHJlc3VsdHMgYmVjb21lXG4gKiBgeyB0YWc6ICdvaycgfCAnZXJyJywgdmFsPyB9YDsgZXRjLlxuICpcbiAqIGB3cmFwUmVzdWx0c2AgKEpTIOKGkiBhcmVuYSkgaXMgYmVzdC1lZmZvcnQuIFdlIGRvbid0IGhhdmUgdGhlIFdJVFxuICogc2lnbmF0dXJlIGF0IGhhbmQsIHNvIHdlIGluZmVyIGZyb20gdGhlIEpTIHR5cGU6XG4gKiAgIC0gcHJpbWl0aXZlcyDihpIgdGhlaXIgb2J2aW91cyBjdi0qIHRhZ1xuICogICAtIFVpbnQ4QXJyYXkg4oaSIGN2LWxpc3QtdThcbiAqICAgLSBvdGhlciB0eXBlZCBhcnJheXMg4oaSIGN2LWxpc3QtczMyIC8gdTMyIC8gczY0IC8gdTY0XG4gKiAgIC0gc3RyaW5nW10g4oaSIGN2LWxpc3Qtc3RyaW5nXG4gKiAgIC0gQXJyYXk8b3RoZXI+IOKGkiBjdi1saXN0IChhcmVuYS1yZWZlcmVuY2VkKVxuICogICAtIG9iamVjdCDihpIgY3YtcmVjb3JkIChvd24gZW51bWVyYWJsZSBrZXlzIGFzIGZpZWxkIG5hbWVzKVxuICogICAtIHVuZGVmaW5lZC9udWxsIOKGkiBjdi1vcHRpb24gbm9uZVxuICogICAtIGB7IHRhZzogJ29rJyB8ICdlcnInLCAuLi4gfWAgYW5kIGB7IHRhZzogc3RyaW5nLCB2YWw/OiAuLi4gfWBcbiAqICAgICDihpIgdmFyaWFudCAvIHJlc3VsdCAoaGV1cmlzdGljIOKAlCBzZWUgY29tbWVudHMpXG4gKlxuICogVGhlIHRyYWRlb2ZmOiBhIEpTIGZ1bmN0aW9uIHJldHVybmluZyBge3RhZzogJ29rJywgdmFsOiA0Mn1gIGlzXG4gKiBhbWJpZ3VvdXMg4oCUIGNvdWxkIGJlIGEgYHJlc3VsdDxzMzIsIFg+YCBvciBhIHBsYWluIHJlY29yZC4gV2VcbiAqIHByZWZlciB0aGUgdmFyaWFudC9yZXN1bHQgaW50ZXJwcmV0YXRpb24gYmVjYXVzZSBpdCdzIHdoYXQgamNvJ3NcbiAqIGV4cG9ydGVkIHdyYXBwZXJzIGFjdHVhbGx5IHByb2R1Y2UgZm9yIHRob3NlIFdJVCB0eXBlcy5cbiAqL1xuXG5pbXBvcnQgdHlwZSB7IENvbXBvbmVudFZhbCB9IGZyb20gJy4vaG9zdC1qcy5qcydcblxuLyoqXG4gKiBSZWlmeSB0aGUgZmlyc3QgYHBhcmFtQ291bnRgIGVudHJpZXMgaW4gYW4gYXJlbmEgYXMgSlMgdmFsdWVzLlxuICogQ29udGFpbmVyIGNhc2VzIGZvbGxvdyBhcmVuYS1pbmRleCByZWZlcmVuY2VzIHJlY3Vyc2l2ZWx5LlxuICovXG5leHBvcnQgZnVuY3Rpb24gdW53cmFwQXJncyhcbiAgZW50cmllczogcmVhZG9ubHkgQ29tcG9uZW50VmFsW10sXG4gIHBhcmFtQ291bnQ6IG51bWJlcixcbik6IHVua25vd25bXSB7XG4gIGNvbnN0IHJvb3RzID0gZW50cmllcy5zbGljZSgwLCBwYXJhbUNvdW50KVxuICByZXR1cm4gcm9vdHMubWFwKChyb290KSA9PiB1bndyYXBOb2RlKHJvb3QsIGVudHJpZXMpKVxufVxuXG4vKipcbiAqIEVuY29kZSBhIGxpc3Qgb2YgSlMgcmV0dXJuIHZhbHVlcyBhcyBhbiBhcmVuYS4gVGhlIGZpcnN0XG4gKiBgcmVzdWx0cy5sZW5ndGhgIHNsb3RzIGFyZSB0aGUgcm9vdHM7IGNvbnRhaW5lci10eXBlZCByb290cyBwdXNoXG4gKiB0aGVpciBjaGlsZCBub2RlcyBvbnRvIHRoZSBhcmVuYSBhbmQgcmVmZXJlbmNlIHRoZW0gYnkgaW5kZXguXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiB3cmFwUmVzdWx0cyhyZXN1bHRzOiByZWFkb25seSB1bmtub3duW10pOiBDb21wb25lbnRWYWxbXSB7XG4gIC8vIFJlc2VydmUgdGhlIHJvb3Qgc2xvdHMgdXAtZnJvbnQgc28gcm9vdC1yZWZlcmVuY2VkIGFyZW5hIGluZGljZXNcbiAgLy8gc3RheSBzdGFibGUgd2hpbGUgd2Ugd2FsayBlYWNoIHJvb3QncyB0cmVlLlxuICBjb25zdCBhcmVuYTogKENvbXBvbmVudFZhbCB8IHVuZGVmaW5lZClbXSA9IG5ldyBBcnJheShyZXN1bHRzLmxlbmd0aCkuZmlsbCh1bmRlZmluZWQpXG4gIHJlc3VsdHMuZm9yRWFjaCgodiwgaSkgPT4ge1xuICAgIGFyZW5hW2ldID0gd3JhcE5vZGUodiwgYXJlbmEpXG4gIH0pXG4gIC8vIEZpbGwgYW55IGFjY2lkZW50YWwgaG9sZXMgKGRlZmVuc2l2ZSDigJQgc2hvdWxkbid0IGhhcHBlbikuXG4gIHJldHVybiBhcmVuYS5tYXAoKHYsIGkpID0+IHtcbiAgICBpZiAodiA9PT0gdW5kZWZpbmVkKSB0aHJvdyBuZXcgRXJyb3IoYHdyYXA6IGFyZW5hIGhvbGUgYXQgaW5kZXggJHtpfWApXG4gICAgcmV0dXJuIHZcbiAgfSlcbn1cblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIFVud3JhcFxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuZnVuY3Rpb24gdW53cmFwTm9kZShub2RlOiBDb21wb25lbnRWYWwsIGFyZW5hOiByZWFkb25seSBDb21wb25lbnRWYWxbXSk6IHVua25vd24ge1xuICBzd2l0Y2ggKG5vZGUudGFnKSB7XG4gICAgLy8gUHJpbWl0aXZlcyDigJQgc2VsZi1jb250YWluZWQuXG4gICAgY2FzZSAnY3YtYm9vbCc6XG4gICAgY2FzZSAnY3YtczgnOlxuICAgIGNhc2UgJ2N2LXMxNic6XG4gICAgY2FzZSAnY3YtczMyJzpcbiAgICBjYXNlICdjdi11OCc6XG4gICAgY2FzZSAnY3YtdTE2JzpcbiAgICBjYXNlICdjdi11MzInOlxuICAgIGNhc2UgJ2N2LXM2NCc6XG4gICAgY2FzZSAnY3YtdTY0JzpcbiAgICBjYXNlICdjdi1mMzInOlxuICAgIGNhc2UgJ2N2LWY2NCc6XG4gICAgY2FzZSAnY3YtY2hhcic6XG4gICAgY2FzZSAnY3Ytc3RyaW5nJzpcbiAgICAgIHJldHVybiBub2RlLnZhbFxuXG4gICAgLy8gVHlwZWQtcHJpbWl0aXZlIGxpc3QgZmFzdCBwYXRocyDigJQgcGFzcyB0aGUgcGF5bG9hZCB0aHJvdWdoLlxuICAgIGNhc2UgJ2N2LWxpc3QtdTgnOlxuICAgIGNhc2UgJ2N2LWxpc3QtczMyJzpcbiAgICBjYXNlICdjdi1saXN0LXUzMic6XG4gICAgY2FzZSAnY3YtbGlzdC1zNjQnOlxuICAgIGNhc2UgJ2N2LWxpc3QtdTY0JzpcbiAgICBjYXNlICdjdi1saXN0LXN0cmluZyc6XG4gICAgICByZXR1cm4gbm9kZS52YWxcblxuICAgIGNhc2UgJ2N2LWt2LXN0cmluZ3MnOiB7XG4gICAgICAvLyBsaXN0PHR1cGxlPHN0cmluZywgc3RyaW5nPj4gZW5jb2RlZCBhcyBhIGZsYXQgYWx0ZXJuYXRpbmcgYXJyYXkuXG4gICAgICBjb25zdCBmbGF0ID0gbm9kZS52YWwgYXMgc3RyaW5nW11cbiAgICAgIGlmIChmbGF0Lmxlbmd0aCAlIDIgIT09IDApIHtcbiAgICAgICAgdGhyb3cgbmV3IEVycm9yKGBjdi1rdi1zdHJpbmdzOiBwYXlsb2FkIGxlbmd0aCAke2ZsYXQubGVuZ3RofSBpcyBub3QgZXZlbmApXG4gICAgICB9XG4gICAgICBjb25zdCBvdXQ6IFtzdHJpbmcsIHN0cmluZ11bXSA9IFtdXG4gICAgICBmb3IgKGxldCBpID0gMDsgaSA8IGZsYXQubGVuZ3RoOyBpICs9IDIpIG91dC5wdXNoKFtmbGF0W2ldISwgZmxhdFtpICsgMV0hXSlcbiAgICAgIHJldHVybiBvdXRcbiAgICB9XG5cbiAgICAvLyBDb250YWluZXIgY2FzZXMg4oCUIHJlY3Vyc2UgdGhyb3VnaCB0aGUgYXJlbmEuXG4gICAgY2FzZSAnY3YtbGlzdCc6XG4gICAgY2FzZSAnY3YtdHVwbGUnOiB7XG4gICAgICBjb25zdCBpbmRpY2VzID0gbm9kZS52YWwgYXMgbnVtYmVyW11cbiAgICAgIHJldHVybiBpbmRpY2VzLm1hcCgoaSkgPT4gZm9sbG93UmVmKGksIGFyZW5hKSlcbiAgICB9XG5cbiAgICBjYXNlICdjdi1yZWNvcmQnOiB7XG4gICAgICBjb25zdCBmaWVsZHMgPSBub2RlLnZhbCBhcyB7IG5hbWU6IHN0cmluZzsgdmFsdWU6IG51bWJlciB9W11cbiAgICAgIGNvbnN0IG9iajogUmVjb3JkPHN0cmluZywgdW5rbm93bj4gPSB7fVxuICAgICAgZm9yIChjb25zdCBmIG9mIGZpZWxkcykgb2JqW2YubmFtZV0gPSBmb2xsb3dSZWYoZi52YWx1ZSwgYXJlbmEpXG4gICAgICByZXR1cm4gb2JqXG4gICAgfVxuXG4gICAgY2FzZSAnY3YtdmFyaWFudCc6IHtcbiAgICAgIGNvbnN0IHYgPSBub2RlLnZhbCBhcyB7IGNhc2U6IHN0cmluZzsgcGF5bG9hZDogbnVtYmVyIHwgdW5kZWZpbmVkIH1cbiAgICAgIHJldHVybiB2LnBheWxvYWQgPT09IHVuZGVmaW5lZFxuICAgICAgICA/IHsgdGFnOiB2LmNhc2UgfVxuICAgICAgICA6IHsgdGFnOiB2LmNhc2UsIHZhbDogZm9sbG93UmVmKHYucGF5bG9hZCwgYXJlbmEpIH1cbiAgICB9XG5cbiAgICBjYXNlICdjdi1vcHRpb24nOiB7XG4gICAgICBjb25zdCBpZHggPSBub2RlLnZhbCBhcyBudW1iZXIgfCB1bmRlZmluZWRcbiAgICAgIHJldHVybiBpZHggPT09IHVuZGVmaW5lZCA/IHVuZGVmaW5lZCA6IGZvbGxvd1JlZihpZHgsIGFyZW5hKVxuICAgIH1cblxuICAgIGNhc2UgJ2N2LXJlc3VsdC1vayc6IHtcbiAgICAgIGNvbnN0IGlkeCA9IG5vZGUudmFsIGFzIG51bWJlciB8IHVuZGVmaW5lZFxuICAgICAgcmV0dXJuIGlkeCA9PT0gdW5kZWZpbmVkID8geyB0YWc6ICdvaycgfSA6IHsgdGFnOiAnb2snLCB2YWw6IGZvbGxvd1JlZihpZHgsIGFyZW5hKSB9XG4gICAgfVxuXG4gICAgY2FzZSAnY3YtcmVzdWx0LWVycic6IHtcbiAgICAgIGNvbnN0IGlkeCA9IG5vZGUudmFsIGFzIG51bWJlciB8IHVuZGVmaW5lZFxuICAgICAgcmV0dXJuIGlkeCA9PT0gdW5kZWZpbmVkID8geyB0YWc6ICdlcnInIH0gOiB7IHRhZzogJ2VycicsIHZhbDogZm9sbG93UmVmKGlkeCwgYXJlbmEpIH1cbiAgICB9XG5cbiAgICBjYXNlICdjdi1lbnVtJzpcbiAgICAgIHJldHVybiBub2RlLnZhbFxuXG4gICAgY2FzZSAnY3YtZmxhZ3MnOlxuICAgICAgcmV0dXJuIG5vZGUudmFsXG5cbiAgICBkZWZhdWx0OlxuICAgICAgdGhyb3cgbmV3IEVycm9yKGB1bndyYXA6IHVua25vd24gY29tcG9uZW50LXZhbCB0YWcgJHtKU09OLnN0cmluZ2lmeShub2RlLnRhZyl9YClcbiAgfVxufVxuXG5mdW5jdGlvbiBmb2xsb3dSZWYoaWR4OiBudW1iZXIsIGFyZW5hOiByZWFkb25seSBDb21wb25lbnRWYWxbXSk6IHVua25vd24ge1xuICBjb25zdCBlbnRyeSA9IGFyZW5hW2lkeF1cbiAgaWYgKGVudHJ5ID09PSB1bmRlZmluZWQpIHtcbiAgICB0aHJvdyBuZXcgRXJyb3IoYHVud3JhcDogYXJlbmEgaW5kZXggJHtpZHh9IG91dCBvZiByYW5nZSAoYXJlbmEgc2l6ZSAke2FyZW5hLmxlbmd0aH0pYClcbiAgfVxuICByZXR1cm4gdW53cmFwTm9kZShlbnRyeSwgYXJlbmEpXG59XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBXcmFwXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG4vKiogUmVzdWx0IC8gdmFyaWFudCB0YWcgaGV1cmlzdGljIOKAlCBtYXRjaGVzIHdoYXQgamNvJ3MgZXhwb3J0ZWQgd3JhcHBlcnMgZW1pdC4gKi9cbmZ1bmN0aW9uIGxvb2tzTGlrZVJlc3VsdCh2OiBvYmplY3QpOiB2IGlzIHsgdGFnOiAnb2snIHwgJ2Vycic7IHZhbD86IHVua25vd24gfSB7XG4gIGNvbnN0IHQgPSAodiBhcyB7IHRhZz86IHVua25vd24gfSkudGFnXG4gIHJldHVybiB0ID09PSAnb2snIHx8IHQgPT09ICdlcnInXG59XG5cbmZ1bmN0aW9uIGxvb2tzTGlrZVZhcmlhbnQodjogb2JqZWN0KTogdiBpcyB7IHRhZzogc3RyaW5nOyB2YWw/OiB1bmtub3duIH0ge1xuICBjb25zdCB0ID0gKHYgYXMgeyB0YWc/OiB1bmtub3duIH0pLnRhZ1xuICByZXR1cm4gdHlwZW9mIHQgPT09ICdzdHJpbmcnXG59XG5cbmZ1bmN0aW9uIHdyYXBOb2RlKHY6IHVua25vd24sIGFyZW5hOiAoQ29tcG9uZW50VmFsIHwgdW5kZWZpbmVkKVtdKTogQ29tcG9uZW50VmFsIHtcbiAgaWYgKHYgPT09IHVuZGVmaW5lZCB8fCB2ID09PSBudWxsKSByZXR1cm4geyB0YWc6ICdjdi1vcHRpb24nLCB2YWw6IHVuZGVmaW5lZCB9XG4gIGlmICh0eXBlb2YgdiA9PT0gJ2Jvb2xlYW4nKSByZXR1cm4geyB0YWc6ICdjdi1ib29sJywgdmFsOiB2IH1cbiAgaWYgKHR5cGVvZiB2ID09PSAnbnVtYmVyJykge1xuICAgIHJldHVybiBOdW1iZXIuaXNJbnRlZ2VyKHYpICYmIHYgPj0gLTIxNDc0ODM2NDggJiYgdiA8PSAyMTQ3NDgzNjQ3XG4gICAgICA/IHsgdGFnOiAnY3YtczMyJywgdmFsOiB2IH1cbiAgICAgIDogeyB0YWc6ICdjdi1mNjQnLCB2YWw6IHYgfVxuICB9XG4gIGlmICh0eXBlb2YgdiA9PT0gJ2JpZ2ludCcpIHJldHVybiB7IHRhZzogJ2N2LXM2NCcsIHZhbDogdiB9XG4gIGlmICh0eXBlb2YgdiA9PT0gJ3N0cmluZycpIHJldHVybiB7IHRhZzogJ2N2LXN0cmluZycsIHZhbDogdiB9XG5cbiAgaWYgKHYgaW5zdGFuY2VvZiBVaW50OEFycmF5KSByZXR1cm4geyB0YWc6ICdjdi1saXN0LXU4JywgdmFsOiB2IH1cbiAgaWYgKHYgaW5zdGFuY2VvZiBJbnQzMkFycmF5KSB7XG4gICAgcmV0dXJuIHsgdGFnOiAnY3YtbGlzdC1zMzInLCB2YWw6IEFycmF5LmZyb20odikgfVxuICB9XG4gIGlmICh2IGluc3RhbmNlb2YgVWludDMyQXJyYXkpIHtcbiAgICByZXR1cm4geyB0YWc6ICdjdi1saXN0LXUzMicsIHZhbDogQXJyYXkuZnJvbSh2KSB9XG4gIH1cbiAgaWYgKHYgaW5zdGFuY2VvZiBCaWdJbnQ2NEFycmF5KSB7XG4gICAgcmV0dXJuIHsgdGFnOiAnY3YtbGlzdC1zNjQnLCB2YWw6IEFycmF5LmZyb20odikgfVxuICB9XG4gIGlmICh2IGluc3RhbmNlb2YgQmlnVWludDY0QXJyYXkpIHtcbiAgICByZXR1cm4geyB0YWc6ICdjdi1saXN0LXU2NCcsIHZhbDogQXJyYXkuZnJvbSh2KSB9XG4gIH1cblxuICBpZiAoQXJyYXkuaXNBcnJheSh2KSkge1xuICAgIC8vIEZhc3QgcGF0aCDigJQgaG9tb2dlbmVvdXMgc3RyaW5nIGFycmF5cyBnZXQgdGhlIGxpc3Qtc3RyaW5nIHRhZy5cbiAgICBpZiAodi5ldmVyeSgoaXRlbSkgPT4gdHlwZW9mIGl0ZW0gPT09ICdzdHJpbmcnKSkge1xuICAgICAgcmV0dXJuIHsgdGFnOiAnY3YtbGlzdC1zdHJpbmcnLCB2YWw6IHYgYXMgc3RyaW5nW10gfVxuICAgIH1cbiAgICBjb25zdCBpbmRpY2VzID0gdi5tYXAoKGl0ZW0pID0+IHB1c2hBcmVuYSh3cmFwTm9kZShpdGVtLCBhcmVuYSksIGFyZW5hKSlcbiAgICByZXR1cm4geyB0YWc6ICdjdi1saXN0JywgdmFsOiBpbmRpY2VzIH1cbiAgfVxuXG4gIGlmICh0eXBlb2YgdiA9PT0gJ29iamVjdCcpIHtcbiAgICAvLyBSZXN1bHQgYmVmb3JlIHZhcmlhbnQg4oCUIGEgcGxhaW4gb2JqZWN0IHdpdGggdGFnICdvaycvJ2VycicgaXNcbiAgICAvLyBhbWJpZ3VvdXMsIGJ1dCBqY28ncyB0cmFuc3BpbGVkIGV4cG9ydHMgcHJvZHVjZSB0aGlzIGV4YWN0XG4gICAgLy8gc2hhcGUgZm9yIFdJVCByZXN1bHRzLCBzbyB0aGUgaGV1cmlzdGljIGlzIHNhZmUgaW4gcHJhY3RpY2UuXG4gICAgaWYgKGxvb2tzTGlrZVJlc3VsdCh2KSkge1xuICAgICAgY29uc3QgcGF5bG9hZCA9XG4gICAgICAgICd2YWwnIGluIHYgJiYgdi52YWwgIT09IHVuZGVmaW5lZCA/IHB1c2hBcmVuYSh3cmFwTm9kZSh2LnZhbCwgYXJlbmEpLCBhcmVuYSkgOiB1bmRlZmluZWRcbiAgICAgIHJldHVybiB2LnRhZyA9PT0gJ29rJ1xuICAgICAgICA/IHsgdGFnOiAnY3YtcmVzdWx0LW9rJywgdmFsOiBwYXlsb2FkIH1cbiAgICAgICAgOiB7IHRhZzogJ2N2LXJlc3VsdC1lcnInLCB2YWw6IHBheWxvYWQgfVxuICAgIH1cbiAgICBpZiAobG9va3NMaWtlVmFyaWFudCh2KSkge1xuICAgICAgY29uc3QgcGF5bG9hZCA9XG4gICAgICAgICd2YWwnIGluIHYgJiYgdi52YWwgIT09IHVuZGVmaW5lZCA/IHB1c2hBcmVuYSh3cmFwTm9kZSh2LnZhbCwgYXJlbmEpLCBhcmVuYSkgOiB1bmRlZmluZWRcbiAgICAgIHJldHVybiB7IHRhZzogJ2N2LXZhcmlhbnQnLCB2YWw6IHsgY2FzZTogdi50YWcsIHBheWxvYWQgfSB9XG4gICAgfVxuICAgIC8vIFBsYWluIG9iamVjdCDihpIgcmVjb3JkLiBGaWVsZCBvcmRlcmluZyBpcyBpbnNlcnRpb24gb3JkZXIgcGVyXG4gICAgLy8gRVMyMDE1OyBqY28ncyBleHBvcnRlZCB3cmFwcGVycyBvbiB0aGUgd2FzbSBzaWRlIGRvbid0IGNhcmVcbiAgICAvLyBhYm91dCBmaWVsZCBvcmRlcmluZywgb25seSBuYW1lcywgc28gdGhpcyBpcyBmaW5lLlxuICAgIGNvbnN0IGZpZWxkczogeyBuYW1lOiBzdHJpbmc7IHZhbHVlOiBudW1iZXIgfVtdID0gW11cbiAgICBmb3IgKGNvbnN0IFtuYW1lLCB2YWxdIG9mIE9iamVjdC5lbnRyaWVzKHYgYXMgUmVjb3JkPHN0cmluZywgdW5rbm93bj4pKSB7XG4gICAgICBmaWVsZHMucHVzaCh7IG5hbWUsIHZhbHVlOiBwdXNoQXJlbmEod3JhcE5vZGUodmFsLCBhcmVuYSksIGFyZW5hKSB9KVxuICAgIH1cbiAgICByZXR1cm4geyB0YWc6ICdjdi1yZWNvcmQnLCB2YWw6IGZpZWxkcyB9XG4gIH1cblxuICB0aHJvdyBuZXcgRXJyb3IoYHdyYXA6IGNhbm5vdCBtYXJzaGFsIEpTIHZhbHVlIG9mIHR5cGUgJHt0eXBlb2Ygdn0gaW50byBjb21wb25lbnQtdmFsYClcbn1cblxuZnVuY3Rpb24gcHVzaEFyZW5hKG5vZGU6IENvbXBvbmVudFZhbCwgYXJlbmE6IChDb21wb25lbnRWYWwgfCB1bmRlZmluZWQpW10pOiBudW1iZXIge1xuICBhcmVuYS5wdXNoKG5vZGUpXG4gIHJldHVybiBhcmVuYS5sZW5ndGggLSAxXG59XG4iLCAiLyoqXG4gKiBSdW50aW1lLWFnbm9zdGljIGluLW1lbW9yeSBpbXBsZW1lbnRhdGlvbiBvZiB0aGUgYHdhc21vczpob3N0L2t2YFxuICogTGF5ZXItMSBwcmltaXRpdmUuXG4gKlxuICogTWlycm9ycyB0aGUgcmVmZXJlbmNlIFJ1c3QgaW1wbGVtZW50YXRpb24gaW5cbiAqIGB3YXNtLWNvbnRpbnVpdHkvY3JhdGVzL3dhc20tY29udGludWl0eS1rdi1iYWNrZW5kL3NyYy9saWIucnNgXG4gKiBmZWF0dXJlLWZvci1mZWF0dXJlOlxuICpcbiAqICAgLSBwZXItbmFtZXNwYWNlIGBNYXA8c3RyaW5nLCBVaW50OEFycmF5PmAgZGF0YSBtYXAsXG4gKiAgIC0gcGVyLXN0b3JlIGpvdXJuYWwga2V5ZWQgYnkgb3BlcmF0aW9uLWlkIHByZXNlcnZpbmcgdGhlIGZpcnN0XG4gKiAgICAgcmVjb3JkZWQgb3V0Y29tZSAocmVwbGF5cyByZXR1cm4gaXQgdmVyYmF0aW0gd2l0aG91dCB0b3VjaGluZ1xuICogICAgIHRoZSBzdG9yZSksXG4gKiAgIC0gaW5zZXJ0aW9uLW9yZGVyIG9wIGxlZGdlciBzbyBhIHNuYXBzaG90IHJvdW5kLXRyaXAgcHJlc2VydmVzXG4gKiAgICAgcmVwbGF5LW9yZGVyLFxuICogICAtIEpTT04gc25hcHNob3QgLyByZXN0b3JlIG9mIGJvdGggZGF0YSBhbmQgam91cm5hbCBzbyBhXG4gKiAgICAgZGVzdGluYXRpb24gY2FuIGFuc3dlciBgbG9va3VwT3BgIGZvciBwcmUtc25hcHNob3Qgb3BzLlxuICpcbiAqICMjIFN5bmMgc2VtYW50aWNzXG4gKlxuICogRXZlcnkgbWV0aG9kIGlzIGZ1bGx5IHN5bmNocm9ub3VzLiBUaGUgYHdhc21vczpob3N0L2t2YCBpbnRlcmZhY2VcbiAqIGlzIGRlY2xhcmVkIG5vbi1hc3luYyBpbiBXSVQgYW5kIHRoZSBKUyBob3N0IGJpbmRpbmcgbXVzdCBzYXRpc2Z5XG4gKiB0aGF0IHNoYXBlIHdpdGhvdXQgSlNQSSdzIGFzeW5jIGVzY2FwZSBoYXRjaC4gVGhlIHVuZGVybHlpbmdcbiAqIHN0b3JlIGlzIGEgcHVyZSBpbi1tZW1vcnkgTWFwPD4gc28gbm8gSS9PIHNpdHMgYmVoaW5kIHRoZXNlIGNhbGxzXG4gKiBvbiBhbnkgcnVudGltZSDigJQgdGhlIHNhbWUgY2xhc3Mgd29ya3MgdmVyYmF0aW0gaW4gdGhlIGJyb3dzZXIsXG4gKiBOb2RlLCBhbmQgd29ya2VyZC4gTm8gU2hhcmVkQXJyYXlCdWZmZXIgcHJveHkgaXMgbmVlZGVkIChjb250cmFzdFxuICogYGh0dHAtcHJvdG9jb2wudHNgLCB3aG9zZSBzeW5jLWZldGNoIGJyaWRnZSBleGlzdHMgc29sZWx5IGJlY2F1c2VcbiAqIGBmZXRjaCgpYCBpcyBhc3luYykuXG4gKlxuICogIyMgUnVudGltZS1hZ25vc3RpY1xuICpcbiAqIFRoaXMgbW9kdWxlIGhhcyB6ZXJvIHBsYXRmb3JtIGltcG9ydHMg4oCUIG5vIGBub2RlOmAgYnVpbHRpbnMsIG5vXG4gKiBET00gZ2xvYmFscy4gVGhlIHBlci1lbnZpcm9ubWVudCBmYWN0b3J5IG1vZHVsZXNcbiAqIChga3YtYnJvd3Nlci50c2AsIGBrdi1ub2RlLnRzYCwgYGt2LWpzcGkudHNgKSBhbGwgcmVkdWNlIHRvIGFcbiAqIHJlLWV4cG9ydCBvZiBgbWFrZUt2SW1wb3J0c2AgaGVyZSBiZWNhdXNlIHRoZXJlIGlzIG5vdGhpbmdcbiAqIHBlci1lbnZpcm9ubWVudCB0byBkbzogdGhlIGluLW1lbW9yeSBzdG9yZSdzIGJlaGF2aW9yIGlzXG4gKiBydW50aW1lLWluZGVwZW5kZW50LiBTaWJsaW5nIGBodHRwLSpgIG1vZHVsZXMgdGhhdCBETyBkaWZmZXJcbiAqIHBlciBlbnZpcm9ubWVudCAoU0FCIHZzLiBKU1BJIHZzLiBXb3JrZXJzIHN0dWIpIG1vdGl2YXRlZCB0aGVcbiAqIGZhbi1vdXQ7IGtlcHQgdGhlIGZhbi1vdXQgaGVyZSBmb3IgdGhlIGZpbGUtbGF5b3V0IHBhcml0eSB0aGVcbiAqIHByb2plY3QncyBwaGFzZS1wbGFuIGNhbGxzIG91dCBldmVuIHRob3VnaCB0aGUgcGVyLWVudiBtb2R1bGVzXG4gKiBhcmUgdGhpbi5cbiAqXG4gKiAjIyBWYXJpYW50IG1hcnNoYWxpbmdcbiAqXG4gKiBBbGwgdmFyaWFudHMgKGBrdi1vcC1vdXRjb21lYCwgYGt2LWVycm9yYCkgc3VyZmFjZSBhc1xuICogYHsgdGFnLCB2YWw/IH1gIHBlciBgbWFyc2hhbC50c2AgLyBqY28gY29udmVudGlvbi4gYHJlc3VsdDxULCBFPmBcbiAqIHN1cmZhY2VzIGFzIGB7IHRhZzogJ29rJywgdmFsOiBUIH0gfCB7IHRhZzogJ2VycicsIHZhbDogRSB9YC4gVGhlXG4gKiBpbXBvcnQgYnVuZGxlIGV4cG9ydGVkIGJ5IGBtYWtlS3ZJbXBvcnRzYCBjYWxscyB0aGUgY2xhc3MgbWV0aG9kc1xuICogZGlyZWN0bHksIHNvIHdpdC1qcy1iaW5kZ2VuIC8gamNvIGVtaXQtYWRhcHRlcnMgc2VlIHRoZSBleGFjdFxuICogc2hhcGVzIHRoZWlyIGdlbmVyYXRlZCBjb25zdW1lcnMgZXhwZWN0LlxuICovXG5cbmltcG9ydCB0eXBlIHtcbiAgS3ZFcnJvcixcbiAgS3ZPcE91dGNvbWUsXG4gIEt2UmVzdWx0LFxuICBLdlNuYXBzaG90Sm91cm5hbE91dGNvbWUsXG4gIEt2U25hcHNob3RQYXlsb2FkLFxuICBLdlVuaXRSZXN1bHQsXG59IGZyb20gJy4va3YtdHlwZXMuanMnXG5cbmV4cG9ydCB0eXBlIHtcbiAgS3ZDb21taXR0ZWRPdXRjb21lLFxuICBLdkVycm9yLFxuICBLdk9wT3V0Y29tZSxcbiAgS3ZSZWplY3RlZE91dGNvbWUsXG4gIEt2UmVzdWx0LFxuICBLdlNuYXBzaG90Sm91cm5hbE91dGNvbWUsXG4gIEt2U25hcHNob3RQYXlsb2FkLFxuICBLdlVuaXRSZXN1bHQsXG59IGZyb20gJy4va3YtdHlwZXMuanMnXG5cbmNvbnN0IF9lbmMgPSBuZXcgVGV4dEVuY29kZXIoKVxuY29uc3QgX2RlYyA9IG5ldyBUZXh0RGVjb2RlcigpXG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBIZWxwZXJzIGZvciBidWlsZGluZyB0YWdnZWQgdmFsdWVzIGVyZ29ub21pY2FsbHkuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG4vKiogQ29tbWl0dGVkLW91dGNvbWUgYnVpbGRlciDigJQgamNvIHZhcmlhbnQgc2hhcGUuICovXG5leHBvcnQgZnVuY3Rpb24gY29tbWl0dGVkKHByZXZpb3VzOiBVaW50OEFycmF5IHwgdW5kZWZpbmVkKTogS3ZPcE91dGNvbWUge1xuICByZXR1cm4geyB0YWc6ICdjb21taXR0ZWQnLCB2YWw6IHsgcHJldmlvdXMgfSB9XG59XG5cbi8qKiBSZWplY3RlZC1vdXRjb21lIGJ1aWxkZXIg4oCUIGpjbyB2YXJpYW50IHNoYXBlLiBSZXNlcnZlZCBmb3IgcG9saWN5IHBhdGhzLiAqL1xuZXhwb3J0IGZ1bmN0aW9uIHJlamVjdGVkKHJlYXNvbjogc3RyaW5nKTogS3ZPcE91dGNvbWUge1xuICByZXR1cm4geyB0YWc6ICdyZWplY3RlZCcsIHZhbDogeyByZWFzb24gfSB9XG59XG5cbi8qKiBVbmNlcnRhaW4tb3V0Y29tZSBzZW50aW5lbCDigJQgdGhlIGBJbmRldGVybWluYXRlYCBlZmZlY3Qtc3RhdHVzIHByb2R1Y2VyLiAqL1xuZXhwb3J0IGNvbnN0IHVuY2VydGFpbjogS3ZPcE91dGNvbWUgPSB7IHRhZzogJ3VuY2VydGFpbicgfVxuXG4vKiogdW5rbm93bi1uYW1lc3BhY2UgZXJyb3IgYnVpbGRlci4gKi9cbmV4cG9ydCBmdW5jdGlvbiB1bmtub3duTmFtZXNwYWNlRXJyb3IobmFtZTogc3RyaW5nKTogS3ZFcnJvciB7XG4gIHJldHVybiB7IHRhZzogJ3Vua25vd24tbmFtZXNwYWNlJywgdmFsOiBuYW1lIH1cbn1cblxuLyoqIGludGVybmFsLWVycm9yIGJ1aWxkZXIg4oCUIGZyZWUtZm9ybSBkaWFnbm9zdGljLiAqL1xuZXhwb3J0IGZ1bmN0aW9uIGludGVybmFsRXJyb3IobWVzc2FnZTogc3RyaW5nKTogS3ZFcnJvciB7XG4gIHJldHVybiB7IHRhZzogJ2ludGVybmFsJywgdmFsOiBtZXNzYWdlIH1cbn1cblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIEt2UHJvdG9jb2wg4oCUIHRoZSBpbi1tZW1vcnkgaW1wbGVtZW50YXRpb24uIEluc3RhbnRpYXRlIG9uY2UgcGVyXG4vLyBob3N0LCB3aXJlIHZpYSBgbWFrZUt2SW1wb3J0cyhzdG9yZSlgIGludG8gdGhlIGltcG9ydHMgYnVuZGxlLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuLyoqXG4gKiBXaGVyZSBpbiB0aGUgYXBwbHkgcGF0aCBhbiBpbmplY3RlZCBmYWlsdXJlIHNob3VsZCBmaXJlLiBQcm92aWRlZFxuICogc28gdGVzdHMgKGFuZCBkZW1vcyBleGVyY2lzaW5nIHRoZSBcIkluZGV0ZXJtaW5hdGVcIiByZWNvbmNpbGlhdGlvblxuICogcGF0aCkgY2FuIHNpbXVsYXRlIHRoZSB0d28gc3Vic3RyYXRlIGNvbmRpdGlvbnMgdGhlIHBhcmVudCBkZXNpZ25cbiAqIGRpc3Rpbmd1aXNoZXM6XG4gKlxuICogLSBgYmVmb3JlLWNvbW1pdGAg4oCUIHRoZSBzdG9yZSBpcyB1bnRvdWNoZWQsIHRoZSBjYWxsZXIgc2VlcyBhXG4gKiAgIHRocm93biBgS3ZFcnJvcmA7IGVxdWl2YWxlbnQgdG8gYSBoYXJkLWZhaWx1cmUgdGhhdCB0aGUgY2FsbGVyXG4gKiAgIGNhbiBzYWZlbHkgdHJlYXQgYXMgXCJkaWQgbm90IGhhcHBlblwiLlxuICogLSBgYWZ0ZXItY29tbWl0LWJlZm9yZS1hY2tgIOKAlCB0aGUgc3RvcmUgSVMgbXV0YXRlZCBhbmQgam91cm5hbGxlZCxcbiAqICAgYnV0IHRoZSBjYWxsZXIgb25seSBsZWFybnMgYEt2T3BPdXRjb21lOjp1bmNlcnRhaW5gOyB0aGVcbiAqICAgc3Vic3RyYXRlIGNvbmRpdGlvbiB0aGF0IG1ha2VzIHRoZSBgSW5kZXRlcm1pbmF0ZWAgZWZmZWN0LXN0YXR1c1xuICogICBuZWNlc3NhcnkuXG4gKlxuICogQXJtaW5nIGlzIGNvbnN1bWVkIGJ5IGEgc2luZ2xlIGBhcHBseWA7IHJlcGxheXMgdGhhdCBoaXQgdGhlXG4gKiBqb3VybmFsIGRvIE5PVCBjb25zdW1lIGl0LiBNYXRjaGVzIHRoZSBSdXN0IHJlZmVyZW5jZSBpbXBsLlxuICovXG5leHBvcnQgdHlwZSBLdkZhaWx1cmVQb2ludCA9ICdiZWZvcmUtY29tbWl0JyB8ICdhZnRlci1jb21taXQtYmVmb3JlLWFjaydcblxuLyoqXG4gKiBJbi1tZW1vcnkgYHdhc21vczpob3N0L2t2YCBpbXBsZW1lbnRhdGlvbi4gT25lIGluc3RhbmNlIHBlciBob3N0O1xuICogZXZlcnkgY2FwYWJpbGl0eS9jb21wb25lbnQgZ3JhbnQgYWdhaW5zdCBLViBzaGFyZXMgdGhlIHNhbWVcbiAqIG5hbWVzcGFjZSAvIGpvdXJuYWwgc3RhdGUgKHBlciB0aGUgV0lUOiB0aGUgc3RvcmUgaXMgYSBzaGFyZWRcbiAqIHBsYXRmb3JtIHByaW1pdGl2ZSwgbm90IHBlci1ndWVzdCkuXG4gKlxuICogQWxsIG1ldGhvZHMgYXJlIHN5bmNocm9ub3VzLiBJbnN0YW5jZXMgYXJlIHNhZmUgdG8gY29uc3RydWN0XG4gKiBlYWdlcmx5IGF0IG91dGVyIGxvYWQgdGltZSDigJQgbm8gSS9PIG9yIGdsb2JhbHMgYXJlIHRvdWNoZWQgYnkgdGhlXG4gKiBjb25zdHJ1Y3Rvci5cbiAqL1xuZXhwb3J0IGNsYXNzIEt2UHJvdG9jb2wge1xuICBwcml2YXRlIHJlYWRvbmx5IG5hbWVzcGFjZXMgPSBuZXcgTWFwPHN0cmluZywgTWFwPHN0cmluZywgVWludDhBcnJheT4+KClcbiAgcHJpdmF0ZSByZWFkb25seSBqb3VybmFsID0gbmV3IE1hcDxzdHJpbmcsIEt2T3BPdXRjb21lPigpXG4gIHByaXZhdGUgcmVhZG9ubHkgb3BPcmRlcjogc3RyaW5nW10gPSBbXVxuICBwcml2YXRlIGFybWVkRmFpbHVyZTogS3ZGYWlsdXJlUG9pbnQgfCB1bmRlZmluZWRcblxuICAvKipcbiAgICogRGVjbGFyZSBhIG5hbWVzcGFjZS4gSWRlbXBvdGVudCDigJQgcmVkZWNsYXJpbmcgaXMgYSBuby1vcFxuICAgKiAobWF0Y2hlcyB0aGUgV0lUIGNvbnRyYWN0KS5cbiAgICovXG4gIGNyZWF0ZU5hbWVzcGFjZShuYW1lc3BhY2U6IHN0cmluZyk6IEt2VW5pdFJlc3VsdCB7XG4gICAgaWYgKCF0aGlzLm5hbWVzcGFjZXMuaGFzKG5hbWVzcGFjZSkpIHtcbiAgICAgIHRoaXMubmFtZXNwYWNlcy5zZXQobmFtZXNwYWNlLCBuZXcgTWFwPHN0cmluZywgVWludDhBcnJheT4oKSlcbiAgICB9XG4gICAgcmV0dXJuIHsgdGFnOiAnb2snIH1cbiAgfVxuXG4gIC8qKlxuICAgKiBSZWFkIGBrZXlgIGZyb20gYG5hbWVzcGFjZWAuIFRoZSBgb3BlcmF0aW9uSWRgIGlzIGpvdXJuYWxsZWQgc29cbiAgICogYSByZXBsYXkgcmV0dXJucyB0aGUgc2FtZSByZWNvcmRlZCBvdXRjb21lOyByZWFkcyBhcmUgam91cm5hbGxlZFxuICAgKiBzbyBhIGNhbGxlciBjYW4gcmVjb25jaWxlIGEgYGdldGAgd2hvc2UgcmVzcG9uc2Ugd2FzIGxvc3QuXG4gICAqIGBpZGVtcG90ZW5jeUtleWAgaXMgb3BhcXVlIG1ldGFkYXRhIGVjaG9lZCBpbnRvIHRoZSBqb3VybmFsIGZvclxuICAgKiBwcm9maWxlLWxheWVyIGJvb2trZWVwaW5nIChjdXJyZW50bHkgdW51c2VkIGJ5IHRoZSBwcmltaXRpdmUpLlxuICAgKi9cbiAgZ2V0KFxuICAgIG5hbWVzcGFjZTogc3RyaW5nLFxuICAgIGtleTogc3RyaW5nLFxuICAgIG9wZXJhdGlvbklkOiBzdHJpbmcsXG4gICAgaWRlbXBvdGVuY3lLZXk/OiBzdHJpbmcsXG4gICk6IEt2UmVzdWx0PEt2T3BPdXRjb21lPiB7XG4gICAgdm9pZCBpZGVtcG90ZW5jeUtleVxuICAgIHJldHVybiB0aGlzLmFwcGx5TXV0YXRpb24obmFtZXNwYWNlLCBvcGVyYXRpb25JZCwgKCkgPT4ge1xuICAgICAgY29uc3QgYnVja2V0ID0gdGhpcy5uYW1lc3BhY2VzLmdldChuYW1lc3BhY2UpXG4gICAgICAvLyBOYW1lc3BhY2UgZXhpc3RlbmNlIGNoZWNrZWQgaW4gYXBwbHlNdXRhdGlvbjsgYnVja2V0IG11c3QgZXhpc3QuXG4gICAgICBjb25zdCB2YWx1ZSA9IGJ1Y2tldCEuZ2V0KGtleSlcbiAgICAgIC8vIFJldHVybiBhIGRlZmVuc2l2ZSBjb3B5IHNvIGNhbGxlcnMgY2FuJ3QgbXV0YXRlIHRoZSBzdG9yZWQgYnl0ZXMuXG4gICAgICByZXR1cm4gY29tbWl0dGVkKHZhbHVlID09PSB1bmRlZmluZWQgPyB1bmRlZmluZWQgOiBjb3B5Qnl0ZXModmFsdWUpKVxuICAgIH0pXG4gIH1cblxuICAvKipcbiAgICogV3JpdGUgYHZhbHVlYCBhdCBga2V5YCBpbiBgbmFtZXNwYWNlYC4gUmV0dXJucyB0aGUgcHJldmlvdXNcbiAgICogdmFsdWUgdW5kZXIgYGNvbW1pdHRlZC5wcmV2aW91c2AgKG9yIGB1bmRlZmluZWRgIGlmIHRoZSBrZXkgd2FzXG4gICAqIHVuc2V0KS4gVmFsdWUgYnl0ZXMgYXJlIGNvcGllZCBvbiBpbmdyZXNzIHNvIHRoZSBjYWxsZXIgY2FuXG4gICAqIHJldXNlIC8gbXV0YXRlIHRoZWlyIGJ1ZmZlciBmcmVlbHkuXG4gICAqL1xuICBwdXQoXG4gICAgbmFtZXNwYWNlOiBzdHJpbmcsXG4gICAga2V5OiBzdHJpbmcsXG4gICAgdmFsdWU6IFVpbnQ4QXJyYXksXG4gICAgb3BlcmF0aW9uSWQ6IHN0cmluZyxcbiAgICBpZGVtcG90ZW5jeUtleT86IHN0cmluZyxcbiAgKTogS3ZSZXN1bHQ8S3ZPcE91dGNvbWU+IHtcbiAgICB2b2lkIGlkZW1wb3RlbmN5S2V5XG4gICAgcmV0dXJuIHRoaXMuYXBwbHlNdXRhdGlvbihuYW1lc3BhY2UsIG9wZXJhdGlvbklkLCAoKSA9PiB7XG4gICAgICBjb25zdCBidWNrZXQgPSB0aGlzLm5hbWVzcGFjZXMuZ2V0KG5hbWVzcGFjZSkhXG4gICAgICBjb25zdCBwcmlvciA9IGJ1Y2tldC5nZXQoa2V5KVxuICAgICAgYnVja2V0LnNldChrZXksIGNvcHlCeXRlcyh2YWx1ZSkpXG4gICAgICByZXR1cm4gY29tbWl0dGVkKHByaW9yID09PSB1bmRlZmluZWQgPyB1bmRlZmluZWQgOiBjb3B5Qnl0ZXMocHJpb3IpKVxuICAgIH0pXG4gIH1cblxuICAvKipcbiAgICogRGVsZXRlIGBrZXlgIGZyb20gYG5hbWVzcGFjZWAuIFJldHVybnMgdGhlIHJlbW92ZWQgdmFsdWUgdW5kZXJcbiAgICogYGNvbW1pdHRlZC5wcmV2aW91c2AgKG9yIGB1bmRlZmluZWRgIGlmIHRoZSBrZXkgd2FzIHVuc2V0KS5cbiAgICovXG4gIGRlbGV0ZShcbiAgICBuYW1lc3BhY2U6IHN0cmluZyxcbiAgICBrZXk6IHN0cmluZyxcbiAgICBvcGVyYXRpb25JZDogc3RyaW5nLFxuICAgIGlkZW1wb3RlbmN5S2V5Pzogc3RyaW5nLFxuICApOiBLdlJlc3VsdDxLdk9wT3V0Y29tZT4ge1xuICAgIHZvaWQgaWRlbXBvdGVuY3lLZXlcbiAgICByZXR1cm4gdGhpcy5hcHBseU11dGF0aW9uKG5hbWVzcGFjZSwgb3BlcmF0aW9uSWQsICgpID0+IHtcbiAgICAgIGNvbnN0IGJ1Y2tldCA9IHRoaXMubmFtZXNwYWNlcy5nZXQobmFtZXNwYWNlKSFcbiAgICAgIGNvbnN0IHByaW9yID0gYnVja2V0LmdldChrZXkpXG4gICAgICBidWNrZXQuZGVsZXRlKGtleSlcbiAgICAgIHJldHVybiBjb21taXR0ZWQocHJpb3IgPT09IHVuZGVmaW5lZCA/IHVuZGVmaW5lZCA6IGNvcHlCeXRlcyhwcmlvcikpXG4gICAgfSlcbiAgfVxuXG4gIC8qKlxuICAgKiBMb29rIHVwIHRoZSByZWNvcmRlZCBvdXRjb21lIG9mIGEgcHJldmlvdXNseS1pc3N1ZWQgb3BlcmF0aW9uXG4gICAqIGJ5IGBvcGVyYXRpb25JZGAuIFJldHVybnMgYHVuZGVmaW5lZGAgaWYgdGhlIGhvc3QgaGFzIG5vIHJlY29yZFxuICAgKiBvZiB0aGF0IGlkIOKAlCBlaXRoZXIgaXQgd2FzIG5ldmVyIGlzc3VlZCBvciB0aGUgam91cm5hbCBoYXMgYmVlblxuICAgKiBwcnVuZWQuIFVzZWQgYnkgcHJvZmlsZSBjb2RlIHRvIHJlY29uY2lsZVxuICAgKiBgZWZmZWN0LXN0YXR1czo6aW5kZXRlcm1pbmF0ZWAgYWZ0ZXIgYSBoYW5kb2ZmLlxuICAgKi9cbiAgbG9va3VwT3Aob3BlcmF0aW9uSWQ6IHN0cmluZyk6IEt2T3BPdXRjb21lIHwgdW5kZWZpbmVkIHtcbiAgICBjb25zdCByZWMgPSB0aGlzLmpvdXJuYWwuZ2V0KG9wZXJhdGlvbklkKVxuICAgIGlmIChyZWMgPT09IHVuZGVmaW5lZCkgcmV0dXJuIHVuZGVmaW5lZFxuICAgIHJldHVybiBjbG9uZU91dGNvbWUocmVjKVxuICB9XG5cbiAgLyoqXG4gICAqIFNuYXBzaG90IGBuYW1lc3BhY2VgIChkYXRhIG1hcCArIG9wZXJhdGlvbiBqb3VybmFsKSB0byBhbiBvcGFxdWVcbiAgICogYnl0ZSBibG9iLiBUaGUgZW5jb2RpbmcgaXMgaG9zdC1kZWZpbmVkOyBndWVzdHMgTVVTVCB0cmVhdCB0aGVcbiAgICogYnl0ZXMgYXMgb3BhcXVlLlxuICAgKlxuICAgKiBUaGlzIGltcGwgc2VyaWFsaXNlcyBhcyBVVEYtOCBKU09OIG9mIHRoZSBbYEt2U25hcHNob3RQYXlsb2FkYF1cbiAgICogc2hhcGUg4oCUIHRoZSBqb3VybmFsIGlzIHNuYXBzaG90LXNjb3BlZCBnbG9iYWxseSAodGhlIGpvdXJuYWwgaXNcbiAgICogc2hhcmVkIGFjcm9zcyBuYW1lc3BhY2VzIGluIHRoaXMgaW1wbCwgbWF0Y2hpbmcgdGhlIFJ1c3RcbiAgICogcmVmZXJlbmNlKSBzbyBhIHNuYXBzaG90IG9mICphbnkqIG5hbWVzcGFjZSBjYXJyaWVzIHRoZSBmdWxsXG4gICAqIGpvdXJuYWwuIFRoYXQgbWlycm9ycyB0aGUgUnVzdCBgc25hcHNob3QoKWAgc2VtYW50aWNzOyBhIGZ1dHVyZVxuICAgKiBwZXItbmFtZXNwYWNlIHNjb3Bpbmcgd291bGQgcmVxdWlyZSBwYXJ0aXRpb25pbmcgdGhlIGpvdXJuYWxcbiAgICogZHVyaW5nIGFwcGx5IHdoaWNoIGlzIG91dCBvZiBzY29wZSBmb3IgdGhlIE1WUC5cbiAgICovXG4gIHNuYXBzaG90TmFtZXNwYWNlKG5hbWVzcGFjZTogc3RyaW5nKTogS3ZSZXN1bHQ8VWludDhBcnJheT4ge1xuICAgIGlmICghdGhpcy5uYW1lc3BhY2VzLmhhcyhuYW1lc3BhY2UpKSB7XG4gICAgICByZXR1cm4geyB0YWc6ICdlcnInLCB2YWw6IHVua25vd25OYW1lc3BhY2VFcnJvcihuYW1lc3BhY2UpIH1cbiAgICB9XG4gICAgY29uc3QgcGF5bG9hZDogS3ZTbmFwc2hvdFBheWxvYWQgPSB7XG4gICAgICB2ZXJzaW9uOiAxLFxuICAgICAgbmFtZXNwYWNlczogbmFtZXNwYWNlc1RvSnNvbih0aGlzLm5hbWVzcGFjZXMpLFxuICAgICAgam91cm5hbDogam91cm5hbFRvSnNvbih0aGlzLmpvdXJuYWwpLFxuICAgICAgb3BPcmRlcjogWy4uLnRoaXMub3BPcmRlcl0sXG4gICAgfVxuICAgIGxldCBieXRlczogVWludDhBcnJheVxuICAgIHRyeSB7XG4gICAgICBieXRlcyA9IF9lbmMuZW5jb2RlKEpTT04uc3RyaW5naWZ5KHBheWxvYWQpKVxuICAgIH0gY2F0Y2ggKGUpIHtcbiAgICAgIHJldHVybiB7IHRhZzogJ2VycicsIHZhbDogaW50ZXJuYWxFcnJvcihgc25hcHNob3QgZW5jb2RlOiAke2VyclRleHQoZSl9YCkgfVxuICAgIH1cbiAgICByZXR1cm4geyB0YWc6ICdvaycsIHZhbDogYnl0ZXMgfVxuICB9XG5cbiAgLyoqXG4gICAqIFJlc3RvcmUgYG5hbWVzcGFjZWAgZnJvbSBgc25hcHNob3RgIGJ5dGVzIHByZXZpb3VzbHkgcHJvZHVjZWQgYnlcbiAgICogYHNuYXBzaG90TmFtZXNwYWNlYC4gT3ZlcndyaXRlcyBhbnkgZXhpc3RpbmcgZGF0YSArIGpvdXJuYWwgZm9yXG4gICAqIHRoZSBlbnRpcmUgc3RvcmUgKHNlZSBzbmFwc2hvdE5hbWVzcGFjZSdzIG5hbWVzcGFjZS1zY29waW5nIG5vdGUpLlxuICAgKlxuICAgKiBSZXR1cm5zIGBpbnRlcm5hbGAgZXJyb3IgaWYgdGhlIGJ5dGVzIGFyZW4ndCB2YWxpZCBVVEYtOCBKU09OLFxuICAgKiBkb24ndCBtYXRjaCB0aGUgW2BLdlNuYXBzaG90UGF5bG9hZGBdIHNoYXBlLCBvciByZWZlcmVuY2UgYVxuICAgKiBgdmVyc2lvbmAgdGhpcyBob3N0IGRvZXMgbm90IHJlY29nbmlzZS5cbiAgICovXG4gIHJlc3RvcmVOYW1lc3BhY2UobmFtZXNwYWNlOiBzdHJpbmcsIHNuYXBzaG90OiBVaW50OEFycmF5KTogS3ZVbml0UmVzdWx0IHtcbiAgICBsZXQgcGF5bG9hZDogS3ZTbmFwc2hvdFBheWxvYWRcbiAgICB0cnkge1xuICAgICAgY29uc3QgdGV4dCA9IF9kZWMuZGVjb2RlKHNuYXBzaG90KVxuICAgICAgcGF5bG9hZCA9IEpTT04ucGFyc2UodGV4dCkgYXMgS3ZTbmFwc2hvdFBheWxvYWRcbiAgICB9IGNhdGNoIChlKSB7XG4gICAgICByZXR1cm4ge1xuICAgICAgICB0YWc6ICdlcnInLFxuICAgICAgICB2YWw6IGludGVybmFsRXJyb3IoYHJlc3RvcmUgZGVjb2RlOiAke2VyclRleHQoZSl9YCksXG4gICAgICB9XG4gICAgfVxuICAgIGlmIChcbiAgICAgIHR5cGVvZiBwYXlsb2FkICE9PSAnb2JqZWN0JyB8fFxuICAgICAgcGF5bG9hZCA9PT0gbnVsbCB8fFxuICAgICAgcGF5bG9hZC52ZXJzaW9uICE9PSAxIHx8XG4gICAgICB0eXBlb2YgcGF5bG9hZC5uYW1lc3BhY2VzICE9PSAnb2JqZWN0JyB8fFxuICAgICAgdHlwZW9mIHBheWxvYWQuam91cm5hbCAhPT0gJ29iamVjdCcgfHxcbiAgICAgICFBcnJheS5pc0FycmF5KHBheWxvYWQub3BPcmRlcilcbiAgICApIHtcbiAgICAgIHJldHVybiB7XG4gICAgICAgIHRhZzogJ2VycicsXG4gICAgICAgIHZhbDogaW50ZXJuYWxFcnJvcihgcmVzdG9yZTogbWFsZm9ybWVkIHNuYXBzaG90IHBheWxvYWRgKSxcbiAgICAgIH1cbiAgICB9XG4gICAgLy8gVGhlIHBhcmFtZXRlciBpcyByZXRhaW5lZCBmb3IgV0lULXNpZ25hdHVyZSBwYXJpdHkgYnV0IG5vdCB1c2VkXG4gICAgLy8gdG8gZ2F0ZSB0aGUgd3JpdGUg4oCUIHNuYXBzaG90cyBjYXJyeSB0aGUgd2hvbGUgc3RvcmUsIGFuZCB0aGVcbiAgICAvLyBSdXN0IHJlZmVyZW5jZSByZXN0b3JlcyBpdCB3aG9sZXNhbGUuIEtlZXBpbmcgdGhpcyB0aGUgc2FtZVxuICAgIC8vIGJlaGF2aW9yIGF2b2lkcyBpbnRyb2R1Y2luZyBhIHBlci1uYW1lc3BhY2Ugam91cm5hbCBzcGxpdFxuICAgIC8vIG91dHNpZGUgaXRzIG93biBBRFIuXG4gICAgdm9pZCBuYW1lc3BhY2VcblxuICAgIHRoaXMubmFtZXNwYWNlcy5jbGVhcigpXG4gICAgZm9yIChjb25zdCBbbmFtZSwgZW50cmllc10gb2YgT2JqZWN0LmVudHJpZXMocGF5bG9hZC5uYW1lc3BhY2VzKSkge1xuICAgICAgY29uc3QgYnVja2V0ID0gbmV3IE1hcDxzdHJpbmcsIFVpbnQ4QXJyYXk+KClcbiAgICAgIGZvciAoY29uc3QgW2tleSwgYnl0ZUFycl0gb2YgT2JqZWN0LmVudHJpZXMoZW50cmllcykpIHtcbiAgICAgICAgYnVja2V0LnNldChrZXksIG5ldyBVaW50OEFycmF5KGJ5dGVBcnIpKVxuICAgICAgfVxuICAgICAgdGhpcy5uYW1lc3BhY2VzLnNldChuYW1lLCBidWNrZXQpXG4gICAgfVxuXG4gICAgdGhpcy5qb3VybmFsLmNsZWFyKClcbiAgICBmb3IgKGNvbnN0IFtvcElkLCBqb3VybmFsbGVkXSBvZiBPYmplY3QuZW50cmllcyhwYXlsb2FkLmpvdXJuYWwpKSB7XG4gICAgICB0aGlzLmpvdXJuYWwuc2V0KG9wSWQsIGpvdXJuYWxPdXRjb21lRnJvbUpzb24oam91cm5hbGxlZCkpXG4gICAgfVxuICAgIHRoaXMub3BPcmRlci5sZW5ndGggPSAwXG4gICAgZm9yIChjb25zdCBpZCBvZiBwYXlsb2FkLm9wT3JkZXIpIHtcbiAgICAgIGlmICh0eXBlb2YgaWQgPT09ICdzdHJpbmcnKSB0aGlzLm9wT3JkZXIucHVzaChpZClcbiAgICB9XG4gICAgcmV0dXJuIHsgdGFnOiAnb2snIH1cbiAgfVxuXG4gIC8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbiAgLy8gVGVzdCBob29rcyDigJQgbWF0Y2hlcyB0aGUgUnVzdCByZWZlcmVuY2UgaW1wbCdzIGBpbmplY3RfZmFpbHVyZWAgL1xuICAvLyBgam91cm5hbF9pZHNgIHN1cmZhY2Ugc28gY3Jvc3MtaW1wbCBwYXJpdHkgdGVzdHMgY2FuIHNoYXJlIHRoZVxuICAvLyBzYW1lIHRlc3QgdmVjdG9ycy5cbiAgLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG4gIC8qKlxuICAgKiBBcm0gdGhlIG5leHQgbXV0YXRpbmcgW2BnZXRgXShTZWxmOjpnZXQpIC8gW2BwdXRgXShTZWxmOjpwdXQpIC9cbiAgICogW2BkZWxldGVgXShTZWxmOjpkZWxldGUpIGNhbGwgdG8gc2ltdWxhdGUgYSBmYWlsdXJlIGF0IGBwb2ludGAuXG4gICAqIENvbnN1bWVkIG9uIHVzZTsgcmVwbGF5cyB0aGF0IGhpdCB0aGUgam91cm5hbCBkbyBub3QgY29uc3VtZSBpdC5cbiAgICovXG4gIGluamVjdEZhaWx1cmUocG9pbnQ6IEt2RmFpbHVyZVBvaW50KTogdm9pZCB7XG4gICAgdGhpcy5hcm1lZEZhaWx1cmUgPSBwb2ludFxuICB9XG5cbiAgLyoqIE9wIGlkcyBpbiB0aGUgb3JkZXIgdGhleSB3ZXJlIGZpcnN0IGFwcGxpZWQuIFRlc3QgLyByZWNvbmNpbGlhdGlvbiBhaWQuICovXG4gIGpvdXJuYWxJZHMoKTogc3RyaW5nW10ge1xuICAgIHJldHVybiBbLi4udGhpcy5vcE9yZGVyXVxuICB9XG5cbiAgLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuICAvLyBJbnRlcm5hbCBoZWxwZXJzXG4gIC8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuICAvKipcbiAgICogU2hhcmVkIGVudHJ5IHBvaW50IGZvciB0aGUgdGhyZWUgbXV0YXRpbmcgdmVyYnMuIEhhbmRsZXMgdGhlXG4gICAqIGpvdXJuYWwgc2hvcnQtY2lyY3VpdCwgbmFtZXNwYWNlLWV4aXN0ZW5jZSBjaGVjaywgYW5kIGFybWVkXG4gICAqIGZhaWx1cmUgaW5qZWN0aW9uIOKAlCB0aGUgY2FsbGVyJ3MgY2xvc3VyZSBpcyBvbmx5IGludm9rZWQgd2hlblxuICAgKiB0aGUgc3RvcmUgaXMgYWJvdXQgdG8gYmUgY29uc3VsdGVkIC8gbXV0YXRlZC5cbiAgICovXG4gIHByaXZhdGUgYXBwbHlNdXRhdGlvbihcbiAgICBuYW1lc3BhY2U6IHN0cmluZyxcbiAgICBvcGVyYXRpb25JZDogc3RyaW5nLFxuICAgIGFwcGx5OiAoKSA9PiBLdk9wT3V0Y29tZSxcbiAgKTogS3ZSZXN1bHQ8S3ZPcE91dGNvbWU+IHtcbiAgICAvLyBKb3VybmFsIHJlcGxheSB3aW5zIEJFRk9SRSBhbnkgb3RoZXIgY2hlY2sg4oCUIG1hdGNoZXMgdGhlIFJ1c3RcbiAgICAvLyByZWZlcmVuY2UuIEEgcmVwbGF5IG9mIGEgcHJldmlvdXNseS1zdWNjZXNzZnVsIG9wIE1VU1QgcmV0dXJuXG4gICAgLy8gdGhlIHJlY29yZGVkIG91dGNvbWUgZXZlbiBpZiB0aGUgbmFtZXNwYWNlIGhhcyBzaW5jZSBiZWVuXG4gICAgLy8gZHJvcHBlZCBmcm9tIHRoZSBzdG9yZTsgYSByZXBsYXkgTVVTVCBOT1QgY29uc3VtZSBhbiBhcm1lZFxuICAgIC8vIGZhaWx1cmUuXG4gICAgY29uc3QgZXhpc3RpbmcgPSB0aGlzLmpvdXJuYWwuZ2V0KG9wZXJhdGlvbklkKVxuICAgIGlmIChleGlzdGluZyAhPT0gdW5kZWZpbmVkKSB7XG4gICAgICByZXR1cm4geyB0YWc6ICdvaycsIHZhbDogY2xvbmVPdXRjb21lKGV4aXN0aW5nKSB9XG4gICAgfVxuXG4gICAgaWYgKCF0aGlzLm5hbWVzcGFjZXMuaGFzKG5hbWVzcGFjZSkpIHtcbiAgICAgIHJldHVybiB7IHRhZzogJ2VycicsIHZhbDogdW5rbm93bk5hbWVzcGFjZUVycm9yKG5hbWVzcGFjZSkgfVxuICAgIH1cblxuICAgIGNvbnN0IGFybWVkID0gdGhpcy5hcm1lZEZhaWx1cmVcbiAgICB0aGlzLmFybWVkRmFpbHVyZSA9IHVuZGVmaW5lZFxuICAgIGlmIChhcm1lZCA9PT0gJ2JlZm9yZS1jb21taXQnKSB7XG4gICAgICByZXR1cm4ge1xuICAgICAgICB0YWc6ICdlcnInLFxuICAgICAgICB2YWw6IGludGVybmFsRXJyb3IoJ2luamVjdGVkIHByZS1jb21taXQgZmFpbHVyZScpLFxuICAgICAgfVxuICAgIH1cblxuICAgIGNvbnN0IG91dGNvbWUgPSBhcHBseSgpXG4gICAgdGhpcy5qb3VybmFsLnNldChvcGVyYXRpb25JZCwgY2xvbmVPdXRjb21lKG91dGNvbWUpKVxuICAgIHRoaXMub3BPcmRlci5wdXNoKG9wZXJhdGlvbklkKVxuXG4gICAgaWYgKGFybWVkID09PSAnYWZ0ZXItY29tbWl0LWJlZm9yZS1hY2snKSB7XG4gICAgICByZXR1cm4geyB0YWc6ICdvaycsIHZhbDogdW5jZXJ0YWluIH1cbiAgICB9XG4gICAgcmV0dXJuIHsgdGFnOiAnb2snLCB2YWw6IGNsb25lT3V0Y29tZShvdXRjb21lKSB9XG4gIH1cbn1cblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIEltcG9ydC1idW5kbGUgYXNzZW1ibHkg4oCUIHRoZSBzaGFwZSB3aXQtanMtYmluZGdlbiAvIGpjbyBleHBlY3Rcbi8vIHVuZGVyIHRoZSBgd2FzbW9zOmhvc3Qva3ZgIGtleSBvZiB0aGUgb3V0ZXIgaW1wb3J0cyBvYmplY3QuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG4vKipcbiAqIEJ1aWxkIHRoZSBgd2FzbW9zOmhvc3Qva3ZgIGltcG9ydCBidW5kbGUgYmFja2VkIGJ5IGBwcm90b2NvbGAuXG4gKlxuICogS2V5cyB1c2Uga2ViYWItY2FzZSBwZXIgdGhlIFdJVCBjb252ZW50aW9uIChqY28gZW1pdHMga2ViYWItY2FzZVxuICogZm9yIGZ1bmN0aW9uIG5hbWVzOyB0aGUgdmVyc2lvbmVkLWtleSByZW1hcCBpcyB0aGUgY2FsbGVyJ3NcbiAqIHJlc3BvbnNpYmlsaXR5LCBtYXRjaGluZyB0aGUgaHR0cCBidW5kbGUpLlxuICpcbiAqIEEgc2luZ2xlIGBLdlByb3RvY29sYCBpbnN0YW5jZSBpcyBzYWZlIHRvIHNoYXJlIGFjcm9zcyB0aGUgcHJvY2Vzc1xuICog4oCUIHRoZSBzdG9yZSBpcyBhIHNoYXJlZCBwbGF0Zm9ybSBwcmltaXRpdmUgcGVyIHRoZSBXSVQuXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBtYWtlS3ZJbXBvcnRzKFxuICBwcm90b2NvbDogS3ZQcm90b2NvbCxcbik6IFJlY29yZDxzdHJpbmcsIHVua25vd24+IHtcbiAgcmV0dXJuIHtcbiAgICAnY3JlYXRlLW5hbWVzcGFjZSc6IChuYW1lc3BhY2U6IHN0cmluZyk6IEt2VW5pdFJlc3VsdCA9PlxuICAgICAgcHJvdG9jb2wuY3JlYXRlTmFtZXNwYWNlKG5hbWVzcGFjZSksXG4gICAgZ2V0OiAoXG4gICAgICBuYW1lc3BhY2U6IHN0cmluZyxcbiAgICAgIGtleTogc3RyaW5nLFxuICAgICAgb3BlcmF0aW9uSWQ6IHN0cmluZyxcbiAgICAgIGlkZW1wb3RlbmN5S2V5Pzogc3RyaW5nLFxuICAgICk6IEt2UmVzdWx0PEt2T3BPdXRjb21lPiA9PlxuICAgICAgcHJvdG9jb2wuZ2V0KG5hbWVzcGFjZSwga2V5LCBvcGVyYXRpb25JZCwgaWRlbXBvdGVuY3lLZXkpLFxuICAgIHB1dDogKFxuICAgICAgbmFtZXNwYWNlOiBzdHJpbmcsXG4gICAgICBrZXk6IHN0cmluZyxcbiAgICAgIHZhbHVlOiBVaW50OEFycmF5LFxuICAgICAgb3BlcmF0aW9uSWQ6IHN0cmluZyxcbiAgICAgIGlkZW1wb3RlbmN5S2V5Pzogc3RyaW5nLFxuICAgICk6IEt2UmVzdWx0PEt2T3BPdXRjb21lPiA9PlxuICAgICAgcHJvdG9jb2wucHV0KG5hbWVzcGFjZSwga2V5LCB2YWx1ZSwgb3BlcmF0aW9uSWQsIGlkZW1wb3RlbmN5S2V5KSxcbiAgICBkZWxldGU6IChcbiAgICAgIG5hbWVzcGFjZTogc3RyaW5nLFxuICAgICAga2V5OiBzdHJpbmcsXG4gICAgICBvcGVyYXRpb25JZDogc3RyaW5nLFxuICAgICAgaWRlbXBvdGVuY3lLZXk/OiBzdHJpbmcsXG4gICAgKTogS3ZSZXN1bHQ8S3ZPcE91dGNvbWU+ID0+XG4gICAgICBwcm90b2NvbC5kZWxldGUobmFtZXNwYWNlLCBrZXksIG9wZXJhdGlvbklkLCBpZGVtcG90ZW5jeUtleSksXG4gICAgJ2xvb2t1cC1vcCc6IChvcGVyYXRpb25JZDogc3RyaW5nKTogS3ZPcE91dGNvbWUgfCB1bmRlZmluZWQgPT5cbiAgICAgIHByb3RvY29sLmxvb2t1cE9wKG9wZXJhdGlvbklkKSxcbiAgICAnc25hcHNob3QtbmFtZXNwYWNlJzogKG5hbWVzcGFjZTogc3RyaW5nKTogS3ZSZXN1bHQ8VWludDhBcnJheT4gPT5cbiAgICAgIHByb3RvY29sLnNuYXBzaG90TmFtZXNwYWNlKG5hbWVzcGFjZSksXG4gICAgJ3Jlc3RvcmUtbmFtZXNwYWNlJzogKFxuICAgICAgbmFtZXNwYWNlOiBzdHJpbmcsXG4gICAgICBzbmFwc2hvdDogVWludDhBcnJheSxcbiAgICApOiBLdlVuaXRSZXN1bHQgPT4gcHJvdG9jb2wucmVzdG9yZU5hbWVzcGFjZShuYW1lc3BhY2UsIHNuYXBzaG90KSxcbiAgfVxufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gSW50ZXJuYWwgc2VyaWFsaXNhdGlvbiBoZWxwZXJzXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG5mdW5jdGlvbiBuYW1lc3BhY2VzVG9Kc29uKFxuICBuc01hcDogUmVhZG9ubHlNYXA8c3RyaW5nLCBSZWFkb25seU1hcDxzdHJpbmcsIFVpbnQ4QXJyYXk+Pixcbik6IFJlY29yZDxzdHJpbmcsIFJlY29yZDxzdHJpbmcsIG51bWJlcltdPj4ge1xuICBjb25zdCBvdXQ6IFJlY29yZDxzdHJpbmcsIFJlY29yZDxzdHJpbmcsIG51bWJlcltdPj4gPSB7fVxuICBmb3IgKGNvbnN0IFtuYW1lLCBidWNrZXRdIG9mIG5zTWFwKSB7XG4gICAgY29uc3QgaW5uZXI6IFJlY29yZDxzdHJpbmcsIG51bWJlcltdPiA9IHt9XG4gICAgZm9yIChjb25zdCBba2V5LCB2YWx1ZV0gb2YgYnVja2V0KSB7XG4gICAgICBpbm5lcltrZXldID0gQXJyYXkuZnJvbSh2YWx1ZSlcbiAgICB9XG4gICAgb3V0W25hbWVdID0gaW5uZXJcbiAgfVxuICByZXR1cm4gb3V0XG59XG5cbmZ1bmN0aW9uIGpvdXJuYWxUb0pzb24oXG4gIGpvdXJuYWw6IFJlYWRvbmx5TWFwPHN0cmluZywgS3ZPcE91dGNvbWU+LFxuKTogUmVjb3JkPHN0cmluZywgS3ZTbmFwc2hvdEpvdXJuYWxPdXRjb21lPiB7XG4gIGNvbnN0IG91dDogUmVjb3JkPHN0cmluZywgS3ZTbmFwc2hvdEpvdXJuYWxPdXRjb21lPiA9IHt9XG4gIGZvciAoY29uc3QgW29wSWQsIG91dGNvbWVdIG9mIGpvdXJuYWwpIHtcbiAgICBvdXRbb3BJZF0gPSBqb3VybmFsT3V0Y29tZVRvSnNvbihvdXRjb21lKVxuICB9XG4gIHJldHVybiBvdXRcbn1cblxuZnVuY3Rpb24gam91cm5hbE91dGNvbWVUb0pzb24obzogS3ZPcE91dGNvbWUpOiBLdlNuYXBzaG90Sm91cm5hbE91dGNvbWUge1xuICBzd2l0Y2ggKG8udGFnKSB7XG4gICAgY2FzZSAnY29tbWl0dGVkJzpcbiAgICAgIHJldHVybiB7XG4gICAgICAgIHRhZzogJ2NvbW1pdHRlZCcsXG4gICAgICAgIHByZXZpb3VzOiBvLnZhbC5wcmV2aW91cyA9PT0gdW5kZWZpbmVkID8gbnVsbCA6IEFycmF5LmZyb20oby52YWwucHJldmlvdXMpLFxuICAgICAgfVxuICAgIGNhc2UgJ3JlamVjdGVkJzpcbiAgICAgIHJldHVybiB7IHRhZzogJ3JlamVjdGVkJywgcmVhc29uOiBvLnZhbC5yZWFzb24gfVxuICAgIGNhc2UgJ3VuY2VydGFpbic6XG4gICAgICByZXR1cm4geyB0YWc6ICd1bmNlcnRhaW4nIH1cbiAgfVxufVxuXG5mdW5jdGlvbiBqb3VybmFsT3V0Y29tZUZyb21Kc29uKGo6IEt2U25hcHNob3RKb3VybmFsT3V0Y29tZSk6IEt2T3BPdXRjb21lIHtcbiAgc3dpdGNoIChqLnRhZykge1xuICAgIGNhc2UgJ2NvbW1pdHRlZCc6XG4gICAgICByZXR1cm4gY29tbWl0dGVkKGoucHJldmlvdXMgPT09IG51bGwgPyB1bmRlZmluZWQgOiBuZXcgVWludDhBcnJheShqLnByZXZpb3VzKSlcbiAgICBjYXNlICdyZWplY3RlZCc6XG4gICAgICByZXR1cm4gcmVqZWN0ZWQoai5yZWFzb24pXG4gICAgY2FzZSAndW5jZXJ0YWluJzpcbiAgICAgIHJldHVybiB1bmNlcnRhaW5cbiAgfVxufVxuXG5mdW5jdGlvbiBjbG9uZU91dGNvbWUobzogS3ZPcE91dGNvbWUpOiBLdk9wT3V0Y29tZSB7XG4gIHN3aXRjaCAoby50YWcpIHtcbiAgICBjYXNlICdjb21taXR0ZWQnOlxuICAgICAgcmV0dXJuIGNvbW1pdHRlZChvLnZhbC5wcmV2aW91cyA9PT0gdW5kZWZpbmVkID8gdW5kZWZpbmVkIDogY29weUJ5dGVzKG8udmFsLnByZXZpb3VzKSlcbiAgICBjYXNlICdyZWplY3RlZCc6XG4gICAgICByZXR1cm4gcmVqZWN0ZWQoby52YWwucmVhc29uKVxuICAgIGNhc2UgJ3VuY2VydGFpbic6XG4gICAgICByZXR1cm4gdW5jZXJ0YWluXG4gIH1cbn1cblxuZnVuY3Rpb24gY29weUJ5dGVzKGI6IFVpbnQ4QXJyYXkpOiBVaW50OEFycmF5IHtcbiAgY29uc3Qgb3V0ID0gbmV3IFVpbnQ4QXJyYXkoYi5sZW5ndGgpXG4gIG91dC5zZXQoYilcbiAgcmV0dXJuIG91dFxufVxuXG5mdW5jdGlvbiBlcnJUZXh0KGU6IHVua25vd24pOiBzdHJpbmcge1xuICBpZiAoZSBpbnN0YW5jZW9mIEVycm9yKSByZXR1cm4gZS5tZXNzYWdlXG4gIHJldHVybiBTdHJpbmcoZSlcbn1cbiIsICIvKipcbiAqIFNvdXJjZS1mZW5jaW5nIHN0YXRlIG1hY2hpbmUgZm9yIHRoZSBXYXNtT1MgY29udGludWl0eSBzdWJzdHJhdGUuXG4gKlxuICogVHlwZVNjcmlwdCBwb3J0IG9mIHRoZSBSdXN0IGBGZW5jZUd1YXJkYCBpblxuICogYHdhc20tY29udGludWl0eS9jcmF0ZXMvd2FzbS1jb250aW51aXR5LWZlbmNpbmcvc3JjL2xpYi5yc2AuIFNhbWVcbiAqIHN0YXRlIG1hY2hpbmUsIHNhbWUgaW52YXJpYW50cyDigJQgZW5mb3JjZXMgwqc4J3MgXCJuZXZlciB0d29cbiAqIHNpbXVsdGFuZW91c2x5IGF1dGhvcml0YXRpdmUgaW5zdGFuY2VzIGFmdGVyIG1pZ3JhdGlvblwiIGJ5XG4gKiB0cmFja2luZyBhIHBlci13b3JrbG9hZCBmZW5jZSBzdGF0ZSAoYEFjdGl2ZSDihpIgUXVpZXNjaW5nIOKGkiBGZW5jZWRgKVxuICogdGhhdCB0aGUgZ3Vlc3QgY29uc3VsdHMgdmlhIGB2ZXJpZnlBY3RpdmVgIGJlZm9yZSBldmVyeSBtdXRhdGlvbi5cbiAqXG4gKiAjIyBDb25jdXJyZW5jeSBtb2RlbFxuICpcbiAqIFRoZSBSdXN0IGd1YXJkIHdyYXBzIGl0cyBzdGF0ZSBpbiBgQXJjPE11dGV4PC4uLj4+YCBiZWNhdXNlIFJ1c3RcbiAqIHN1YnN0cmF0ZXMgcnVuIG9uIG11bHRpLXRocmVhZGVkIHJ1bnRpbWVzLiBKYXZhU2NyaXB0IGlzXG4gKiBzaW5nbGUtdGhyZWFkZWQgcGVyIGV2ZW50IGxvb3AsIHNvIG5vIG11dGV4IGlzIG5lZWRlZCDigJQgdGhlIGNsYXNzXG4gKiBpcyBhIHBsYWluIG9iamVjdCBtdXRhdGVkIGluIHBsYWNlLiBNdWx0aXBsZSBob2xkZXJzIGFjcm9zc1xuICogbW9kdWxlcyBzaGFyZSB0aGUgc2FtZSBpbnN0YW5jZSBieSBwYXNzaW5nIHRoZSBzYW1lIHJlZmVyZW5jZVxuICogYXJvdW5kOyB0aGVyZSBpcyBubyBgQ2xvbmVgIG9wZXJhdGlvbiBiZWNhdXNlIEpTIHJlZmVyZW5jZXMgYXJlXG4gKiBhbHJlYWR5IHNoYXJlYWJsZS5cbiAqXG4gKiBJZiBhIGZ1dHVyZSBob3N0IGxpZnRzIHdhc21vcyBpbnRvIGEgV29ya2VyICsgbWFpbi10aHJlYWQgc3BsaXRcbiAqIHdoZXJlIGJvdGggdGhyZWFkcyBkcml2ZSB0aGUgc2FtZSBmZW5jZSAodW5saWtlbHkg4oCUIHRoZSBmZW5jZVxuICogbGl2ZXMgb24gdGhlIHdhc20gc2lkZSksIGEgU2hhcmVkQXJyYXlCdWZmZXItYmFja2VkIHZhcmlhbnQgd291bGRcbiAqIGxhbmQgaGVyZSBhcyBhIHNpYmxpbmcgY2xhc3MuXG4gKlxuICogIyMgV2hlbiB0aGUgc3Vic3RyYXRlIGVtaXRzIGBTb3VyY2VGZW5jZWRgXG4gKlxuICogV2hlbiBbYGNvbW1pdEZlbmNlYF0oRmVuY2VHdWFyZC5jb21taXRGZW5jZSkgcmV0dXJucyB3aXRob3V0XG4gKiB0aHJvd2luZywgdGhlIHN1YnN0cmF0ZSBkcml2aW5nIHRoaXMgZ3VhcmQgaXMgcmVzcG9uc2libGUgZm9yXG4gKiBlbWl0dGluZyB0aGUgYFNvdXJjZUZlbmNlZGAgYXVkaXQgZXZlbnQgdmlhXG4gKiBgU3Vic3RyYXRlUHJvdG9jb2wuZW1pdEF1ZGl0RXZlbnRgLiBUaGlzIG1vZHVsZSBkZWxpYmVyYXRlbHkgZG9lc1xuICogbm90IGRlcGVuZCBvbiB0aGUgYXVkaXQgc2luayBhbmQgZG9lcyBub3QgZW1pdCBhdWRpdCB0cmFmZmljXG4gKiBpdHNlbGYg4oCUIG1hdGNoZXMgdGhlIFJ1c3QgY3JhdGUncyBzZXBhcmF0aW9uIG9mIGNvbmNlcm5zLlxuICovXG5cbmltcG9ydCB0eXBlIHsgR2VuZXJhdGlvbiwgV29ya2xvYWRJZCB9IGZyb20gJy4vY29udGludWl0eS10eXBlcy5qcydcblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIFN0YXRlXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG4vKipcbiAqIFRoZSB0aHJlZSBzdGF0ZXMgYSB3b3JrbG9hZCdzIGxvY2FsIGF1dGhvcml0eSBjYW4gYmUgaW4uXG4gKlxuICogYEFjdGl2ZWAgaXMgdGhlIG5vcm1hbCBydW5uaW5nIHN0YXRlLiBgUXVpZXNjaW5nYCBtZWFucyB0aGVcbiAqIHN1YnN0cmF0ZSBoYXMgcmVxdWVzdGVkIGEgZnJlZXplIOKAlCBubyBuZXcgbXV0YXRpb25zIGFyZSBhbGxvd2VkLFxuICogYnV0IHRoZSBmcmVlemUgaXRzZWxmIG1heSBzdGlsbCBiZSBhYm9ydGVkICh0cmFuc3BvcnQgZmFpbHVyZSxcbiAqIGRlc3RpbmF0aW9uIHJlamVjdGlvbiksIGluIHdoaWNoIGNhc2UgdGhlIGd1YXJkIHJldHVybnMgdG9cbiAqIGBBY3RpdmVgLiBgRmVuY2VkYCBpcyB0ZXJtaW5hbDogdGhlIGRlc3RpbmF0aW9uIGhhcyBhY3RpdmF0ZWQsXG4gKiB0aGlzIGluc3RhbmNlIGhhcyByZWxlYXNlZCBhdXRob3JpdHksIGFuZCBldmVyeSBzdWJzZXF1ZW50XG4gKiBtdXRhdGlvbi1jaGVjayBtdXN0IGZhaWwuXG4gKi9cbmV4cG9ydCB0eXBlIEZlbmNlU3RhdGUgPVxuICB8IHsgcmVhZG9ubHkgdGFnOiAnYWN0aXZlJzsgcmVhZG9ubHkgZ2VuZXJhdGlvbjogR2VuZXJhdGlvbiB9XG4gIHwgeyByZWFkb25seSB0YWc6ICdxdWllc2NpbmcnOyByZWFkb25seSBzaW5jZUdlbmVyYXRpb246IEdlbmVyYXRpb24gfVxuICB8IHsgcmVhZG9ubHkgdGFnOiAnZmVuY2VkJzsgcmVhZG9ubHkgYXRHZW5lcmF0aW9uOiBHZW5lcmF0aW9uIH1cblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIEVycm9yc1xuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuLyoqXG4gKiBSZWFzb25zIGEgZmVuY2Ugb3BlcmF0aW9uIHJlZnVzZWQgYSBjYWxsZXIuIE1pcnJvcnMgUnVzdCdzXG4gKiBgRmVuY2VFcnJvcmAgdmFyaWFudC1mb3ItdmFyaWFudC4gUmVwcmVzZW50ZWQgYXMgYSBjbGFzcyBzb1xuICogYGluc3RhbmNlb2ZgIG5hcnJvd2luZyB3b3JrcyBhbG9uZ3NpZGUgdGhlIGRpc2NyaW1pbmFudC5cbiAqL1xuZXhwb3J0IGNsYXNzIEZlbmNlRXJyb3IgZXh0ZW5kcyBFcnJvciB7XG4gIHB1YmxpYyByZWFkb25seSBpbmZvOlxuICAgIHwgeyByZWFkb25seSBraW5kOiAncXVpZXNjaW5nJzsgcmVhZG9ubHkgc2luY2VHZW5lcmF0aW9uOiBHZW5lcmF0aW9uIH1cbiAgICB8IHsgcmVhZG9ubHkga2luZDogJ2ZlbmNlZCc7IHJlYWRvbmx5IGF0R2VuZXJhdGlvbjogR2VuZXJhdGlvbiB9XG4gICAgfCB7XG4gICAgICAgIHJlYWRvbmx5IGtpbmQ6ICdpbnZhbGlkLXRyYW5zaXRpb24nXG4gICAgICAgIHJlYWRvbmx5IGZyb206IEZlbmNlU3RhdGVcbiAgICAgICAgcmVhZG9ubHkgdG86ICdxdWllc2NlJyB8ICdyZXN1bWUnIHwgJ2NvbW1pdC1mZW5jZSdcbiAgICAgIH1cblxuICBjb25zdHJ1Y3RvcihcbiAgICBpbmZvOlxuICAgICAgfCB7IGtpbmQ6ICdxdWllc2NpbmcnOyBzaW5jZUdlbmVyYXRpb246IEdlbmVyYXRpb24gfVxuICAgICAgfCB7IGtpbmQ6ICdmZW5jZWQnOyBhdEdlbmVyYXRpb246IEdlbmVyYXRpb24gfVxuICAgICAgfCB7XG4gICAgICAgICAga2luZDogJ2ludmFsaWQtdHJhbnNpdGlvbidcbiAgICAgICAgICBmcm9tOiBGZW5jZVN0YXRlXG4gICAgICAgICAgdG86ICdxdWllc2NlJyB8ICdyZXN1bWUnIHwgJ2NvbW1pdC1mZW5jZSdcbiAgICAgICAgfSxcbiAgKSB7XG4gICAgc3VwZXIoRmVuY2VFcnJvci5tZXNzYWdlKGluZm8pKVxuICAgIHRoaXMubmFtZSA9ICdGZW5jZUVycm9yJ1xuICAgIHRoaXMuaW5mbyA9IGluZm9cbiAgfVxuXG4gIHByaXZhdGUgc3RhdGljIG1lc3NhZ2UoaW5mbzogRmVuY2VFcnJvclsnaW5mbyddKTogc3RyaW5nIHtcbiAgICBzd2l0Y2ggKGluZm8ua2luZCkge1xuICAgICAgY2FzZSAncXVpZXNjaW5nJzpcbiAgICAgICAgcmV0dXJuIGB3b3JrbG9hZCBpcyBxdWllc2NpbmcgYXQgZ2VuZXJhdGlvbiAke2luZm8uc2luY2VHZW5lcmF0aW9uLnZhbHVlfTsgbm8gbXV0YXRpb25zIHBlcm1pdHRlZGBcbiAgICAgIGNhc2UgJ2ZlbmNlZCc6XG4gICAgICAgIHJldHVybiBgd29ya2xvYWQgd2FzIGZlbmNlZCBhdCBnZW5lcmF0aW9uICR7aW5mby5hdEdlbmVyYXRpb24udmFsdWV9OyBhdXRob3JpdHkgaGFzIGJlZW4gcmVsZWFzZWRgXG4gICAgICBjYXNlICdpbnZhbGlkLXRyYW5zaXRpb24nOlxuICAgICAgICByZXR1cm4gYGludmFsaWQgdHJhbnNpdGlvbiBmcm9tICR7aW5mby5mcm9tLnRhZ30gdG8gJHtpbmZvLnRvfWBcbiAgICB9XG4gIH1cbn1cblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIEd1YXJkXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG4vKipcbiAqIFNoYXJlZCBmZW5jZSBndWFyZC4gTXVsdGlwbGUgaG9sZGVycyBhY3Jvc3MgdGhlIHN1YnN0cmF0ZSBhbmQgdGhlXG4gKiBndWVzdCBzaGFyZSB0aGUgc2FtZSBpbnN0YW5jZSBieSBob2xkaW5nIHRoZSBzYW1lIHJlZmVyZW5jZSDigJQgSlNcbiAqIGhhcyBubyBgQ2xvbmVgIGJlY2F1c2UgcmVmZXJlbmNlcyBhcmUgYWxyZWFkeSBzaGFyZWFibGUsIGluXG4gKiBjb250cmFzdCB0byBSdXN0J3MgYEFyYzxNdXRleDwuLi4+PmAgd3JhcHBlci5cbiAqXG4gKiBTdGF0ZSB0cmFuc2l0aW9uczpcbiAqXG4gKiBgYGB0ZXh0XG4gKiAgIEFjdGl2ZShnZW4pIC0tcXVpZXNjZSgpLS0+IFF1aWVzY2luZyhnZW4pXG4gKiAgIFF1aWVzY2luZyhnZW4pIC0tcmVzdW1lKCktLT4gQWN0aXZlKGdlbilcbiAqICAgUXVpZXNjaW5nKGdlbikgLS1jb21taXRfZmVuY2UoKS0tPiBGZW5jZWQoZ2VuKVxuICogICBGZW5jZWQoZ2VuKSBpcyB0ZXJtaW5hbC5cbiAqIGBgYFxuICpcbiAqIGB2ZXJpZnlBY3RpdmUoKWAgcmV0dXJucyB0aGUgY3VycmVudCBhY3RpdmUgZ2VuZXJhdGlvbiwgb3IgdGhyb3dzXG4gKiBhIFtgRmVuY2VFcnJvcmBdIGRlc2NyaWJpbmcgd2h5IHRoZSBtdXRhdGlvbiBtdXN0IG5vdCBwcm9jZWVkLlxuICogQWxsIG90aGVyIHRyYW5zaXRpb25zIHRocm93IFtgRmVuY2VFcnJvcmBdIHdpdGggYVxuICogYGludmFsaWQtdHJhbnNpdGlvbmAgcGF5bG9hZCB3aGVuIGNhbGxlZCBmcm9tIHRoZSB3cm9uZyBzdGF0ZS5cbiAqL1xuZXhwb3J0IGNsYXNzIEZlbmNlR3VhcmQge1xuICBwcml2YXRlIHN0YXRlOiBGZW5jZVN0YXRlXG4gIHByaXZhdGUgcmVhZG9ubHkgX3dvcmtsb2FkSWQ6IFdvcmtsb2FkSWRcblxuICAvKipcbiAgICogQ29uc3RydWN0IGEgZnJlc2ggZ3VhcmQgaW4gdGhlIFtgYWN0aXZlYF0gc3RhdGUgYXQgYGdlbmVyYXRpb25gLlxuICAgKi9cbiAgY29uc3RydWN0b3Iod29ya2xvYWRJZDogV29ya2xvYWRJZCwgZ2VuZXJhdGlvbjogR2VuZXJhdGlvbikge1xuICAgIHRoaXMuX3dvcmtsb2FkSWQgPSB3b3JrbG9hZElkXG4gICAgdGhpcy5zdGF0ZSA9IHsgdGFnOiAnYWN0aXZlJywgZ2VuZXJhdGlvbiB9XG4gIH1cblxuICAvKiogVGhlIHdvcmtsb2FkIHRoaXMgZ3VhcmQgYmVsb25ncyB0by4gU3RhYmxlIGFjcm9zcyBldmVyeSB0cmFuc2l0aW9uLiAqL1xuICB3b3JrbG9hZElkKCk6IFdvcmtsb2FkSWQge1xuICAgIHJldHVybiB0aGlzLl93b3JrbG9hZElkXG4gIH1cblxuICAvKiogQ3VycmVudCBzdGF0ZS4gQ2hlYXAgc25hcHNob3Qg4oCUIHRoZSByZXR1cm5lZCB2YWx1ZSBpcyBub3QgbGl2ZS11cGRhdGVkLiAqL1xuICBjdXJyZW50U3RhdGUoKTogRmVuY2VTdGF0ZSB7XG4gICAgcmV0dXJuIHRoaXMuc3RhdGVcbiAgfVxuXG4gIC8qKlxuICAgKiBgQWN0aXZlIOKGkiBRdWllc2NpbmdgLiBDYWxsZWQgYnkgdGhlIHN1YnN0cmF0ZSBhdCB0aGUgc3RhcnQgb2ZcbiAgICogZnJlZXplLiBBbnkgb3RoZXIgc3RhcnRpbmcgc3RhdGUgdGhyb3dzIGFuIGBpbnZhbGlkLXRyYW5zaXRpb25gXG4gICAqIFtgRmVuY2VFcnJvcmBdLlxuICAgKi9cbiAgcXVpZXNjZSgpOiB2b2lkIHtcbiAgICBpZiAodGhpcy5zdGF0ZS50YWcgIT09ICdhY3RpdmUnKSB7XG4gICAgICB0aHJvdyBuZXcgRmVuY2VFcnJvcih7XG4gICAgICAgIGtpbmQ6ICdpbnZhbGlkLXRyYW5zaXRpb24nLFxuICAgICAgICBmcm9tOiB0aGlzLnN0YXRlLFxuICAgICAgICB0bzogJ3F1aWVzY2UnLFxuICAgICAgfSlcbiAgICB9XG4gICAgdGhpcy5zdGF0ZSA9IHsgdGFnOiAncXVpZXNjaW5nJywgc2luY2VHZW5lcmF0aW9uOiB0aGlzLnN0YXRlLmdlbmVyYXRpb24gfVxuICB9XG5cbiAgLyoqXG4gICAqIGBRdWllc2Npbmcg4oaSIEFjdGl2ZWAuIENhbGxlZCBieSB0aGUgc3Vic3RyYXRlIHdoZW4gYSBoYW5kb2ZmXG4gICAqIGFib3J0cyBiZWZvcmUgY29tbWl0ICh0cmFuc3BvcnQgZmFpbHVyZSwgZGVzdGluYXRpb24gcmVqZWN0aW9uKS5cbiAgICogQW55IG90aGVyIHN0YXJ0aW5nIHN0YXRlIHRocm93cyBhbiBgaW52YWxpZC10cmFuc2l0aW9uYFxuICAgKiBbYEZlbmNlRXJyb3JgXS5cbiAgICovXG4gIHJlc3VtZSgpOiB2b2lkIHtcbiAgICBpZiAodGhpcy5zdGF0ZS50YWcgIT09ICdxdWllc2NpbmcnKSB7XG4gICAgICB0aHJvdyBuZXcgRmVuY2VFcnJvcih7XG4gICAgICAgIGtpbmQ6ICdpbnZhbGlkLXRyYW5zaXRpb24nLFxuICAgICAgICBmcm9tOiB0aGlzLnN0YXRlLFxuICAgICAgICB0bzogJ3Jlc3VtZScsXG4gICAgICB9KVxuICAgIH1cbiAgICB0aGlzLnN0YXRlID0geyB0YWc6ICdhY3RpdmUnLCBnZW5lcmF0aW9uOiB0aGlzLnN0YXRlLnNpbmNlR2VuZXJhdGlvbiB9XG4gIH1cblxuICAvKipcbiAgICogYFF1aWVzY2luZyDihpIgRmVuY2VkYC4gQ2FsbGVkIGJ5IHRoZSBzdWJzdHJhdGUgb24gcmVjZWlwdCBvZiB0aGVcbiAgICogZGVzdGluYXRpb24ncyBhY3RpdmF0aW9uIGFjay4gVGhlIGdlbmVyYXRpb24gY2FycmllZCBpbiBgRmVuY2VkYFxuICAgKiBpcyB0aGUgQ1VSUkVOVCBnZW5lcmF0aW9uICh0aGUgb25lIHRoZSBzb3VyY2UgaGVsZCkg4oCUIHRoZVxuICAgKiBkZXN0aW5hdGlvbidzIGFjdGl2YXRlZCBnZW5lcmF0aW9uIGlzIGBzb3VyY2UgKyAxYCBhbmQgbGl2ZXMgb25cbiAgICogdGhlIGRlc3RpbmF0aW9uJ3Mgb3duIGd1YXJkLCBub3QgdGhpcyBvbmUuIEFueSBvdGhlciBzdGFydGluZ1xuICAgKiBzdGF0ZSB0aHJvd3MgYW4gYGludmFsaWQtdHJhbnNpdGlvbmAgW2BGZW5jZUVycm9yYF0uXG4gICAqXG4gICAqIE9uIHN1Y2Nlc3MgdGhlIGNhbGxlciAoU3Vic3RyYXRlUHJvdG9jb2wpIGlzIHJlc3BvbnNpYmxlIGZvclxuICAgKiBlbWl0dGluZyB0aGUgYFNvdXJjZUZlbmNlZGAgYXVkaXQgZXZlbnQ7IHRoaXMgY2xhc3MgZGVsaWJlcmF0ZWx5XG4gICAqIGhhcyBubyBjb3VwbGluZyB0byB0aGUgYXVkaXQgc2luay5cbiAgICovXG4gIGNvbW1pdEZlbmNlKCk6IHZvaWQge1xuICAgIGlmICh0aGlzLnN0YXRlLnRhZyAhPT0gJ3F1aWVzY2luZycpIHtcbiAgICAgIHRocm93IG5ldyBGZW5jZUVycm9yKHtcbiAgICAgICAga2luZDogJ2ludmFsaWQtdHJhbnNpdGlvbicsXG4gICAgICAgIGZyb206IHRoaXMuc3RhdGUsXG4gICAgICAgIHRvOiAnY29tbWl0LWZlbmNlJyxcbiAgICAgIH0pXG4gICAgfVxuICAgIHRoaXMuc3RhdGUgPSB7IHRhZzogJ2ZlbmNlZCcsIGF0R2VuZXJhdGlvbjogdGhpcy5zdGF0ZS5zaW5jZUdlbmVyYXRpb24gfVxuICB9XG5cbiAgLyoqXG4gICAqIENhbGxlZCBieSB0aGUgd29ya2xvYWQgYmVmb3JlIGV2ZXJ5IG11dGF0aW9uLiBSZXR1cm5zIHRoZVxuICAgKiBjdXJyZW50IGFjdGl2ZSBnZW5lcmF0aW9uIG9uIHN1Y2Nlc3MsIG9yIHRocm93cyBhIFtgRmVuY2VFcnJvcmBdXG4gICAqIGRlc2NyaWJpbmcgd2h5IHRoZSBtdXRhdGlvbiBtdXN0IG5vdCBwcm9jZWVkLlxuICAgKlxuICAgKiBOZXZlciByZXR1cm5zIGBpbnZhbGlkLXRyYW5zaXRpb25gIOKAlCB0aGF0IHZhcmlhbnQgaXMgcmVzZXJ2ZWRcbiAgICogZm9yIHRyYW5zaXRpb24gYXR0ZW1wdHMsIG5vdCBxdWVyeSBhdHRlbXB0cy5cbiAgICovXG4gIHZlcmlmeUFjdGl2ZSgpOiBHZW5lcmF0aW9uIHtcbiAgICBzd2l0Y2ggKHRoaXMuc3RhdGUudGFnKSB7XG4gICAgICBjYXNlICdhY3RpdmUnOlxuICAgICAgICByZXR1cm4gdGhpcy5zdGF0ZS5nZW5lcmF0aW9uXG4gICAgICBjYXNlICdxdWllc2NpbmcnOlxuICAgICAgICB0aHJvdyBuZXcgRmVuY2VFcnJvcih7XG4gICAgICAgICAga2luZDogJ3F1aWVzY2luZycsXG4gICAgICAgICAgc2luY2VHZW5lcmF0aW9uOiB0aGlzLnN0YXRlLnNpbmNlR2VuZXJhdGlvbixcbiAgICAgICAgfSlcbiAgICAgIGNhc2UgJ2ZlbmNlZCc6XG4gICAgICAgIHRocm93IG5ldyBGZW5jZUVycm9yKHtcbiAgICAgICAgICBraW5kOiAnZmVuY2VkJyxcbiAgICAgICAgICBhdEdlbmVyYXRpb246IHRoaXMuc3RhdGUuYXRHZW5lcmF0aW9uLFxuICAgICAgICB9KVxuICAgIH1cbiAgfVxufVxuIiwgIi8qKlxuICogSlMtc2lkZSBpbXBsZW1lbnRhdGlvbiBvZiB0aGUgYHdhc21vczpjb250aW51aXR5LypgIGhvc3QgaW1wb3J0cy5cbiAqXG4gKiBUd28gaW50ZXJmYWNlczpcbiAqXG4gKiAgIC0gYHdhc21vczpjb250aW51aXR5L3N1YnN0cmF0ZWAg4oCUIHRoZSBuYXJyb3cgXCJmZW5jZSArIGF1ZGl0XCJcbiAqICAgICBzdXJmYWNlIGd1ZXN0cyB1c2UgdG8gKDEpIHZlcmlmeSB0aGV5IHN0aWxsIGhvbGQgYXV0aG9yaXR5XG4gKiAgICAgdmlhIGB2ZXJpZnktYWN0aXZlYCBhbmQgKDIpIGxvZyBsaWZlY3ljbGUgdHJhbnNpdGlvbnMgdmlhXG4gKiAgICAgYGVtaXQtYXVkaXQtZXZlbnRgLiBCYWNrZWQgYnkgYSBzaGFyZWQgW2BGZW5jZUd1YXJkYF0gZm9yXG4gKiAgICAgdGhlIGZlbmNlIGNoZWNrIGFuZCBhbiBpbi1tZW1vcnkgYENvbnRpbnVpdHlFdmVudFtdYCBmb3IgdGhlXG4gKiAgICAgYXVkaXQgc2luayAoZXhwb3NlZCBmb3IgdGVzdHMgLyBkZW1vcyB0byBpbnNwZWN0KS5cbiAqXG4gKiAgIC0gYHdhc21vczpjb250aW51aXR5L2t2YCDigJQgdGhlIExheWVyLTIgY29udGludWl0eS1LViAqcHJvZmlsZSouXG4gKiAgICAgRGlzdGluY3QgZnJvbSB0aGUgTGF5ZXItMSBgd2FzbW9zOmhvc3Qva3ZgIHByaW1pdGl2ZTsgdGhlXG4gKiAgICAgcHJvZmlsZSBzcGVha3MgdGhlIGd1ZXN0LWZyaWVuZGx5IGBrdi1vcGAgdW5pb24gYW5kIGRlbGVnYXRlc1xuICogICAgIHRvIGEgcHJpbWl0aXZlLXNpZGUgW2BLdlByb3RvY29sYF0gZm9yIHN0b3JhZ2UuIFRoZSBtYXBwaW5nXG4gKiAgICAgaXMgaW50ZW50aW9uYWxseSBzdHJhaWdodGZvcndhcmQg4oCUIHRoaXMgaXMgdGhlIHNtYWxsZXN0XG4gKiAgICAgcHJvZmlsZSB0aGUgcGhhc2UtNCBkZW1vIG5lZWRzLCBub3QgdGhlIGZ1bGwgU3RhdGVcbiAqICAgICBDb250aW51aXR5IFByb2ZpbGUuXG4gKlxuICogRGVwZW5kZW5jeS1pbmplY3RlZCDigJQgdGhlIHN1YnN0cmF0ZSB0YWtlcyBhIGBGZW5jZUd1YXJkYDsgdGhlXG4gKiBjb250aW51aXR5LUtWIHByb2ZpbGUgdGFrZXMgYSBgS3ZQcm90b2NvbGAuIE5laXRoZXIgb3ducyBpdHNcbiAqIGRlcGVuZGVuY3ksIHNvIGNhbGxlcnMgY2FuIHNoYXJlIHRoZSBzYW1lIHN0b3JlIC8gZ3VhcmQgYWNyb3NzXG4gKiBtdWx0aXBsZSByZWdpc3RyYXRpb25zIChlLmcuIHRoZSBvdXRlciBob3N0IGFuZCBhIG5lc3RlZFxuICogY29tcG9uZW50J3MgaW1wb3J0cyBidW5kbGUgYm90aCB3aXJlZCB0byB0aGUgc2FtZSBmZW5jZSkuXG4gKlxuICogIyMgU3luYyBzZW1hbnRpY3NcbiAqXG4gKiBFdmVyeXRoaW5nIGhlcmUgaXMgc3luY2hyb25vdXMg4oCUIG1hdGNoZXMgdGhlIFdJVCBpbnRlcmZhY2VcbiAqIGRlY2xhcmF0aW9ucyBhbmQgdGhlIHdhc23ihpJKUyBzeW5jIGJvdW5kYXJ5LiBCZWNhdXNlIHRoZVxuICogdW5kZXJseWluZyBgS3ZQcm90b2NvbGAgYW5kIGBGZW5jZUd1YXJkYCBhcmUgcHVyZSBpbi1tZW1vcnlcbiAqIHByaW1pdGl2ZXMsIG5vIFNBQiAvIEpTUEkgYnJpZGdpbmcgaXMgcmVxdWlyZWQgYXQgYW55IGxheWVyLlxuICogVGhlIHBlci1lbnZpcm9ubWVudCBmYWN0b3J5IG1vZHVsZXMgKGBjb250aW51aXR5LWJyb3dzZXIudHNgLFxuICogYGNvbnRpbnVpdHktbm9kZS50c2AsIGBjb250aW51aXR5LWpzcGkudHNgKSBhcmUgY29uc2VxdWVudGx5XG4gKiB0aGluIHJlLWV4cG9ydHM7IHNlZSB0aGVpciBoZWFkZXJzIGZvciB0aGUgcmF0aW9uYWxlLlxuICpcbiAqICMjIFZhcmlhbnQgbWFyc2hhbGluZ1xuICpcbiAqIEFsbCB2YXJpYW50cyBzdXJmYWNlIGFzIGB7IHRhZywgdmFsPyB9YCBwZXIgdGhlIHByb2plY3QgY29udmVudGlvblxuICogKGBtYXJzaGFsLnRzYCAvIGpjbyAvIHdpdC1qcy1iaW5kZ2VuKS4gYHJlc3VsdDxULCBFPmAgc3VyZmFjZXMgYXNcbiAqIGB7IHRhZzogJ29rJywgdmFsOiBUIH0gfCB7IHRhZzogJ2VycicsIHZhbDogRSB9YC5cbiAqL1xuXG5pbXBvcnQgdHlwZSB7XG4gIENvbnRpbnVpdHlFcnJvcixcbiAgQ29udGludWl0eUV2ZW50LFxuICBDb250aW51aXR5S3ZFcnJvcixcbiAgQ29udGludWl0eUt2T3AsXG4gIENvbnRpbnVpdHlLdk9wT3V0Y29tZSxcbiAgQ29udGludWl0eUt2UmVzdWx0LFxuICBDb250aW51aXR5S3ZVbml0UmVzdWx0LFxuICBDb250aW51aXR5UmVzdWx0LFxuICBHZW5lcmF0aW9uLFxufSBmcm9tICcuL2NvbnRpbnVpdHktdHlwZXMuanMnXG5pbXBvcnQgeyBGZW5jZUVycm9yLCBGZW5jZUd1YXJkIH0gZnJvbSAnLi9jb250aW51aXR5LWZlbmNlLmpzJ1xuaW1wb3J0IHR5cGUgeyBLdk9wT3V0Y29tZSwgS3ZQcm90b2NvbCB9IGZyb20gJy4va3YtcHJvdG9jb2wuanMnXG5cbmV4cG9ydCB0eXBlIHtcbiAgQ29udGludWl0eUVycm9yLFxuICBDb250aW51aXR5RXZlbnQsXG4gIENvbnRpbnVpdHlLdkVycm9yLFxuICBDb250aW51aXR5S3ZPcCxcbiAgQ29udGludWl0eUt2T3BPdXRjb21lLFxuICBDb250aW51aXR5S3ZSZXN1bHQsXG4gIENvbnRpbnVpdHlLdlVuaXRSZXN1bHQsXG4gIENvbnRpbnVpdHlSZXN1bHQsXG4gIEdlbmVyYXRpb24sXG4gIFdvcmtsb2FkSWQsXG59IGZyb20gJy4vY29udGludWl0eS10eXBlcy5qcydcblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIFN1YnN0cmF0ZSBwcm90b2NvbCDigJQgdmVyaWZ5LWFjdGl2ZSArIGVtaXQtYXVkaXQtZXZlbnRcbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG5cbi8qKlxuICogT3B0aW9ucyBmb3IgY29uc3RydWN0aW5nIGEgW2BTdWJzdHJhdGVQcm90b2NvbGBdLlxuICovXG5leHBvcnQgaW50ZXJmYWNlIFN1YnN0cmF0ZVByb3RvY29sT3B0aW9ucyB7XG4gIC8qKlxuICAgKiBUaGUgZmVuY2UgZ3VhcmQgYHZlcmlmeUFjdGl2ZWAgY29uc3VsdHMuIENhbGxlcnMgdHlwaWNhbGx5XG4gICAqIHNoYXJlIGEgc2luZ2xlIGd1YXJkIGFjcm9zcyB0aGUgc3Vic3RyYXRlIGRyaXZlciBhbmQgdGhlXG4gICAqIGd1ZXN0LWZhY2luZyBob3N0IGJpbmRpbmdzOyBwYXNzIHRoZSBzYW1lIHJlZmVyZW5jZSB0byBib3RoLlxuICAgKi9cbiAgcmVhZG9ubHkgZmVuY2U6IEZlbmNlR3VhcmRcbiAgLyoqXG4gICAqIE9wdGlvbmFsIGZvcndhcmRpbmcgaG9vayBmb3IgYGVtaXQtYXVkaXQtZXZlbnRgLiBJZiBzZXQsIGV2ZXJ5XG4gICAqIGV2ZW50IGlzIEJPVEggcHVzaGVkIG9udG8gdGhlIGluLW1lbW9yeSBgYXVkaXRMb2dgIEFORCBwYXNzZWRcbiAgICogdG8gdGhpcyBjYWxsYmFjayBzeW5jaHJvbm91c2x5IChmaXJlLWFuZC1mb3JnZXQgZnJvbSB0aGVcbiAgICogc3Vic3RyYXRlJ3MgcGVyc3BlY3RpdmUsIG1hdGNoaW5nIHRoZSBXSVQgY29udHJhY3QpLiBDYWxsYmFja3NcbiAgICogdGhhdCB0aHJvdyBhcmUgY2F1Z2h0IGFuZCBzd2FsbG93ZWQg4oCUIHRoZSBhdWRpdCBwYXRoIG11c3RcbiAgICogbmV2ZXIgZmFpbCB0aGUgZ3Vlc3QncyBtdXRhdGlvbi5cbiAgICovXG4gIHJlYWRvbmx5IG9uQXVkaXRFdmVudD86IChldmVudDogQ29udGludWl0eUV2ZW50KSA9PiB2b2lkXG59XG5cbi8qKlxuICogSlMtc2lkZSBpbXBsZW1lbnRhdGlvbiBvZiBgd2FzbW9zOmNvbnRpbnVpdHkvc3Vic3RyYXRlYC5cbiAqXG4gKiBCYWNrZWQgYnkgYSBbYEZlbmNlR3VhcmRgXSBmb3IgdGhlIGZlbmNlIGNoZWNrIGFuZCBhIHBsYWluIEpTXG4gKiBgQ29udGludWl0eUV2ZW50W11gIGZvciB0aGUgYXVkaXQgc2luay4gVGhlIGF1ZGl0IGFycmF5IGlzXG4gKiBleHBvc2VkIHZpYSBbYGF1ZGl0TG9nYF0gc28gdGVzdHMgYW5kIGRlbW9zIGNhbiBpbnNwZWN0IHdoYXQgdGhlXG4gKiBndWVzdCBlbWl0dGVkOyBwcm9kdWN0aW9uIGVtYmVkZGVycyB0eXBpY2FsbHkgd2lyZSB0aGVcbiAqIGBvbkF1ZGl0RXZlbnRgIGZvcndhcmRlciB0byBhIGR1cmFibGUgYXVkaXQgY2hhbm5lbCBpbnN0ZWFkIG9mXG4gKiAob3IgaW4gYWRkaXRpb24gdG8pIHVzaW5nIHRoZSBpbi1tZW1vcnkgYXJyYXkuXG4gKlxuICogTmVpdGhlciBtZXRob2QgYmxvY2tzIHRoZSBldmVudCBsb29wIOKAlCBgdmVyaWZ5QWN0aXZlYCBpcyBhXG4gKiBzeW5jaHJvbm91cyBndWFyZCByZWFkLCBgZW1pdEF1ZGl0RXZlbnRgIGlzIGEgcHVzaCBpbnRvIGFuIGFycmF5LlxuICovXG5leHBvcnQgY2xhc3MgU3Vic3RyYXRlUHJvdG9jb2wge1xuICBwcml2YXRlIHJlYWRvbmx5IGZlbmNlOiBGZW5jZUd1YXJkXG4gIHByaXZhdGUgcmVhZG9ubHkgb25BdWRpdDogKChldmVudDogQ29udGludWl0eUV2ZW50KSA9PiB2b2lkKSB8IHVuZGVmaW5lZFxuICBwcml2YXRlIHJlYWRvbmx5IF9hdWRpdExvZzogQ29udGludWl0eUV2ZW50W10gPSBbXVxuXG4gIGNvbnN0cnVjdG9yKG9wdGlvbnM6IFN1YnN0cmF0ZVByb3RvY29sT3B0aW9ucykge1xuICAgIHRoaXMuZmVuY2UgPSBvcHRpb25zLmZlbmNlXG4gICAgdGhpcy5vbkF1ZGl0ID0gb3B0aW9ucy5vbkF1ZGl0RXZlbnRcbiAgfVxuXG4gIC8qKlxuICAgKiBMaXZlIHZpZXcgb2YgdGhlIGF1ZGl0LWV2ZW50IGxvZy4gTXV0YXRpb25zIGJ5IHRoZSBzdWJzdHJhdGVcbiAgICogZHJpdmVyIChgLmxlbmd0aCA9IDBgIHRvIGNsZWFyIGJldHdlZW4gdGVzdHMpIGFyZSB2aXNpYmxlIHRvXG4gICAqIGV2ZXJ5IGhvbGRlciBiZWNhdXNlIHRoaXMgcmV0dXJucyB0aGUgYmFja2luZyBhcnJheSBpdHNlbGYuXG4gICAqIFRlc3QgY2FsbGVycyB0aGF0IHdhbnQgYW4gaW1tdXRhYmxlIHNuYXBzaG90IHNob3VsZCBgc2xpY2UoKWAuXG4gICAqL1xuICBnZXQgYXVkaXRMb2coKTogcmVhZG9ubHkgQ29udGludWl0eUV2ZW50W10ge1xuICAgIHJldHVybiB0aGlzLl9hdWRpdExvZ1xuICB9XG5cbiAgLyoqIEZlbmNlIGd1YXJkIHRoZSBwcm90b2NvbCBjb25zdWx0cy4gRXhwb3NlZCBzbyB0ZXN0cyBjYW4gZHJpdmUgdHJhbnNpdGlvbnMuICovXG4gIGdldCBmZW5jZUd1YXJkKCk6IEZlbmNlR3VhcmQge1xuICAgIHJldHVybiB0aGlzLmZlbmNlXG4gIH1cblxuICAvKipcbiAgICogYGVtaXQtYXVkaXQtZXZlbnQoZXZlbnQpYCDigJQgV0lUIHNpZ25hdHVyZSBpcyB2b2lkIChmaXJlLWFuZC1mb3JnZXQpLlxuICAgKiBQdXNoZXMgdGhlIGV2ZW50IGludG8gdGhlIGluLW1lbW9yeSBsb2cgYW5kIGZvcndhcmRzIHRvXG4gICAqIGBvbkF1ZGl0RXZlbnRgIGlmIGNvbmZpZ3VyZWQuIEZvcndhcmRlciB0aHJvd3MgYXJlIHN3YWxsb3dlZCBzb1xuICAgKiB0aGUgZ3Vlc3QgbmV2ZXIgb2JzZXJ2ZXMgYW4gYXVkaXQtcGF0aCBmYWlsdXJlLlxuICAgKi9cbiAgZW1pdEF1ZGl0RXZlbnQoZXZlbnQ6IENvbnRpbnVpdHlFdmVudCk6IHZvaWQge1xuICAgIHRoaXMuX2F1ZGl0TG9nLnB1c2goZXZlbnQpXG4gICAgaWYgKHRoaXMub25BdWRpdCkge1xuICAgICAgdHJ5IHtcbiAgICAgICAgdGhpcy5vbkF1ZGl0KGV2ZW50KVxuICAgICAgfSBjYXRjaCB7XG4gICAgICAgIC8vIERlbGliZXJhdGUg4oCUIHRoZSBXSVQgZGVjbGFyZXMgZW1pdC1hdWRpdC1ldmVudCBhcyByZXR1cm5pbmdcbiAgICAgICAgLy8gdm9pZC4gQW55IGVycm9yIHRoZSBzaW5rIHJhaXNlcyBtdXN0IG5vdCBzdXJmYWNlIHRvIHRoZVxuICAgICAgICAvLyBndWVzdCwgb3RoZXJ3aXNlIGEgZmxha3kgYXVkaXQgZGVzdGluYXRpb24gY291bGQgYnJlYWsgdGhlXG4gICAgICAgIC8vIHByaW1hcnkgY29udHJvbCBwYXRoLlxuICAgICAgfVxuICAgIH1cbiAgfVxuXG4gIC8qKlxuICAgKiBgdmVyaWZ5LWFjdGl2ZSgpIC0+IHJlc3VsdDxnZW5lcmF0aW9uLCBjb250aW51aXR5LWVycm9yPmAuXG4gICAqXG4gICAqIENvbnN1bHRzIHRoZSBmZW5jZSBndWFyZC4gYEFjdGl2ZWAgcmV0dXJuc1xuICAgKiBgeyB0YWc6ICdvaycsIHZhbDogPGdlbmVyYXRpb24+IH1gOyBgUXVpZXNjaW5nYCAvICBgRmVuY2VkYCBtYXBcbiAgICogdG8gYHsgdGFnOiAnZXJyJywgdmFsOiA8Y29udGludWl0eS1lcnJvcj4gfWAuIE5ldmVyIHRocm93cyDigJQgdGhlXG4gICAqIGd1ZXN0IE1VU1QgYmUgYWJsZSB0byBvYnNlcnZlIHRoZSBlcnJvciB2YXJpYW50IGRldGVybWluaXN0aWNhbGx5XG4gICAqIHNvIGl0IGNhbiBjZWFzZSBzaWRlIGVmZmVjdHMuXG4gICAqXG4gICAqIE1hcHBpbmcgKG1hdGNoZXMgUnVzdCdzIHNlbWFudGljLW1vZGVsIGNvbGxhcHNlIGZyb21cbiAgICogYEZlbmNlRXJyb3JgIHRvIGBDb250aW51aXR5RXJyb3JgKTpcbiAgICpcbiAgICogICAtIGBhY3RpdmUoZylgICAgICAg4oaSIGBvayhnKWBcbiAgICogICAtIGBxdWllc2NpbmcoZylgICAg4oaSIGBlcnIocmVqZWN0ZWQocmVhc29uKSlgIOKAlCB0aGUgd29ya2xvYWQgaXNcbiAgICogICAgIG1pZC1mcmVlemU7IGEgbXV0YXRpb24gYXR0ZW1wdCBpcyBhIHBvbGljeSByZWplY3Rpb24uXG4gICAqICAgLSBgZmVuY2VkKGcpYCAgICAgIOKGkiBgZXJyKGdlbmVyYXRpb24tcmVncmVzc2lvbiguLi4pKWAg4oCUIHRoZVxuICAgKiAgICAgc291cmNlIGhhcyBiZWVuIHN1cGVyc2VkZWQgYnkgYSBsYXRlciBkZXN0aW5hdGlvbjsgY2FycnlcbiAgICogICAgIHRoZSBzb3VyY2UncyBsYXN0LWhlbGQgZ2VuZXJhdGlvbiBhcyBib3RoIGVudmVsb3BlIGFuZFxuICAgKiAgICAgZGVzdGluYXRpb24gc28gdGhlIGd1ZXN0IGNhbiBzZWUgdGhlIGJvdW5kYXJ5IHdpdGhvdXQgYVxuICAgKiAgICAgc2VwYXJhdGUgZGVzdGluYXRpb24tZ2VuZXJhdGlvbiBsb29rdXAuXG4gICAqL1xuICB2ZXJpZnlBY3RpdmUoKTogQ29udGludWl0eVJlc3VsdDxHZW5lcmF0aW9uPiB7XG4gICAgdHJ5IHtcbiAgICAgIGNvbnN0IGdlbiA9IHRoaXMuZmVuY2UudmVyaWZ5QWN0aXZlKClcbiAgICAgIHJldHVybiB7IHRhZzogJ29rJywgdmFsOiBnZW4gfVxuICAgIH0gY2F0Y2ggKGUpIHtcbiAgICAgIGlmIChlIGluc3RhbmNlb2YgRmVuY2VFcnJvcikge1xuICAgICAgICByZXR1cm4geyB0YWc6ICdlcnInLCB2YWw6IGZlbmNlRXJyb3JUb0NvbnRpbnVpdHlFcnJvcihlKSB9XG4gICAgICB9XG4gICAgICAvLyBTaG91bGQgbmV2ZXIgaGFwcGVuIOKAlCBGZW5jZUd1YXJkLnZlcmlmeUFjdGl2ZSBvbmx5IHRocm93c1xuICAgICAgLy8gRmVuY2VFcnJvci4gSWYgYSBjYWxsZXIgbW9ua2V5LXBhdGNoZXMgaXQsIGRlZ3JhZGUgZ3JhY2VmdWxseS5cbiAgICAgIHJldHVybiB7XG4gICAgICAgIHRhZzogJ2VycicsXG4gICAgICAgIHZhbDoge1xuICAgICAgICAgIHRhZzogJ2ludGVybmFsJyxcbiAgICAgICAgICB2YWw6IGB2ZXJpZnktYWN0aXZlOiB1bmV4cGVjdGVkIGVycm9yOiAke2VyclRleHQoZSl9YCxcbiAgICAgICAgfSxcbiAgICAgIH1cbiAgICB9XG4gIH1cbn1cblxuLyoqXG4gKiBDb252ZXJ0IGEgYEZlbmNlRXJyb3JgICh0aHJvd24gYnkgYEZlbmNlR3VhcmQudmVyaWZ5QWN0aXZlYCkgaW50b1xuICogdGhlIGNvcnJlc3BvbmRpbmcgYGNvbnRpbnVpdHktZXJyb3JgIHZhcmlhbnQuIEtlcHQgcHJpdmF0ZSB0b1xuICogdGhpcyBtb2R1bGUgYmVjYXVzZSB0aGUgbWFwcGluZyBpcyBvcGluaW9uYXRlZCDigJQgYSBRdWllc2NpbmdcbiAqIHN0YXRlIGlzbid0IGEgV0lULWxldmVsIGBub3QtYXQtc2FmZS1wb2ludGAgKHRoYXQncyB0aGUgZnJlZXplXG4gKiBwYXRoKSBidXQgYSBwb2xpY3kgcmVqZWN0aW9uOyBhIEZlbmNlZCBzdGF0ZSBpcyB0aGVcbiAqIHNvdXJjZS1zdXBlcnNlZGVkIGNhc2UsIGkuZS4gYSBnZW5lcmF0aW9uLXJlZ3Jlc3Npb24uXG4gKi9cbmZ1bmN0aW9uIGZlbmNlRXJyb3JUb0NvbnRpbnVpdHlFcnJvcihlcnI6IEZlbmNlRXJyb3IpOiBDb250aW51aXR5RXJyb3Ige1xuICBzd2l0Y2ggKGVyci5pbmZvLmtpbmQpIHtcbiAgICBjYXNlICdxdWllc2NpbmcnOlxuICAgICAgcmV0dXJuIHtcbiAgICAgICAgdGFnOiAncmVqZWN0ZWQnLFxuICAgICAgICB2YWw6IGB3b3JrbG9hZCBpcyBxdWllc2NpbmcgYXQgZ2VuZXJhdGlvbiAke2Vyci5pbmZvLnNpbmNlR2VuZXJhdGlvbi52YWx1ZX07IG5vIG11dGF0aW9ucyBwZXJtaXR0ZWRgLFxuICAgICAgfVxuICAgIGNhc2UgJ2ZlbmNlZCc6XG4gICAgICByZXR1cm4ge1xuICAgICAgICB0YWc6ICdnZW5lcmF0aW9uLXJlZ3Jlc3Npb24nLFxuICAgICAgICB2YWw6IHtcbiAgICAgICAgICBlbnZlbG9wZTogZXJyLmluZm8uYXRHZW5lcmF0aW9uLFxuICAgICAgICAgIGRlc3RpbmF0aW9uOiBlcnIuaW5mby5hdEdlbmVyYXRpb24sXG4gICAgICAgIH0sXG4gICAgICB9XG4gICAgY2FzZSAnaW52YWxpZC10cmFuc2l0aW9uJzpcbiAgICAgIC8vIHZlcmlmeUFjdGl2ZSBkb2Vzbid0IHByb2R1Y2UgdGhpcyB2YXJpYW50OyBpZiBpdCBzb21laG93XG4gICAgICAvLyBkb2VzIChtb25rZXktcGF0Y2hlZCBndWFyZCkgc3VyZmFjZSBpdCBhcyBpbnRlcm5hbC5cbiAgICAgIHJldHVybiB7XG4gICAgICAgIHRhZzogJ2ludGVybmFsJyxcbiAgICAgICAgdmFsOiBgdmVyaWZ5LWFjdGl2ZTogdW5leHBlY3RlZCBpbnZhbGlkLXRyYW5zaXRpb24gZnJvbSBGZW5jZUd1YXJkYCxcbiAgICAgIH1cbiAgfVxufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gQ29udGludWl0eS1LViBwcm90b2NvbCDigJQgTGF5ZXItMiBwcm9maWxlIG92ZXIgdGhlIExheWVyLTEgcHJpbWl0aXZlXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG4vKipcbiAqIE9wdGlvbnMgZm9yIGNvbnN0cnVjdGluZyBhIFtgQ29udGludWl0eUt2UHJvdG9jb2xgXS5cbiAqL1xuZXhwb3J0IGludGVyZmFjZSBDb250aW51aXR5S3ZQcm90b2NvbE9wdGlvbnMge1xuICAvKipcbiAgICogVGhlIExheWVyLTEgS1YgcHJpbWl0aXZlIHRvIGRlbGVnYXRlIHRvLiBLZXB0IGFzIGEgZGVwZW5kZW5jeVxuICAgKiAobm90IGNvbXBvc2VkKSBzbyBjYWxsZXJzIGNhbiBzaGFyZSB0aGUgc2FtZSBzdG9yZSBhY3Jvc3MgdGhlXG4gICAqIHByaW1pdGl2ZSBiaW5kaW5nIChgd2FzbW9zOmhvc3Qva3ZgKSBhbmQgdGhlIHByb2ZpbGUgYmluZGluZ1xuICAgKiAoYHdhc21vczpjb250aW51aXR5L2t2YCkg4oCUIGEgcmVhbCBkZXBsb3ltZW50IG9mdGVuIGV4cG9zZXNcbiAgICogYm90aCBpbnRlcmZhY2VzIHRvIHRoZSBndWVzdCBhbmQgdGhlIHR3byB2aWV3cyBtdXN0IHNlZSB0aGVcbiAgICogc2FtZSBkYXRhIC8gam91cm5hbC5cbiAgICovXG4gIHJlYWRvbmx5IGt2OiBLdlByb3RvY29sXG59XG5cbi8qKlxuICogSlMtc2lkZSBpbXBsZW1lbnRhdGlvbiBvZiBgd2FzbW9zOmNvbnRpbnVpdHkva3ZgLlxuICpcbiAqIFRoZSBwcm9maWxlIGxheWVyJ3Mgam9iIGlzIHRvIChhKSBzcGVhayB0aGUgZ3Vlc3QtZnJpZW5kbHkgYGt2LW9wYFxuICogdW5pb24sIChiKSBkZWxlZ2F0ZSB0byB0aGUgcHJpbWl0aXZlIGZvciBhY3R1YWwgc3RvcmFnZSwgYW5kIChjKVxuICogdHJhbnNsYXRlIHByaW1pdGl2ZS1zaWRlIG91dGNvbWVzIGludG8gdGhlIHByb2ZpbGUncyBzbGlnaHRseVxuICogZGlmZmVyZW50IHZhcmlhbnQgLyBlcnJvciBzdXJmYWNlcy5cbiAqXG4gKiBLZXkgZGlmZmVyZW5jZXMgdnMgdGhlIHByaW1pdGl2ZTpcbiAqXG4gKiAgIC0gcHJpbWl0aXZlIGBrZXktbm90LWZvdW5kYCBET0VTIE5PVCBzdXJmYWNlIGhlcmU7IHRoZVxuICogICAgIHByaW1pdGl2ZSdzIGBnZXRgIHJldHVybnMgYGNvbW1pdHRlZCB7IHByZXZpb3VzOiBub25lIH1gIGZvclxuICogICAgIG1pc3Nlcywgd2hpY2ggaXMgZXhhY3RseSB3aGF0IHRoZSBwcm9maWxlIGZvcndhcmRzLlxuICogICAtIHByaW1pdGl2ZS1sZXZlbCBlcnJvcnMgKGB1bmtub3duLW5hbWVzcGFjZWAgLyBgaW50ZXJuYWxgKSBtYXBcbiAqICAgICBkaXJlY3RseSBvbnRvIHRoZSBwcm9maWxlJ3MgbmFycm93ZXIgYENvbnRpbnVpdHlLdkVycm9yYFxuICogICAgIHZhcmlhbnQuXG4gKlxuICogYGFwcGx5YCBmdW5uZWxzIHRoZSB1bmlvbiBpbnRvIHBlci12ZXJiIGNhbGxzIG9uIHRoZSBwcmltaXRpdmVcbiAqIGFuZCByZS10YWdzIHRoZSBvdXRjb21lLiBgbG9va3VwT3BgIGZvcndhcmRzIHZlcmJhdGltLlxuICovXG5leHBvcnQgY2xhc3MgQ29udGludWl0eUt2UHJvdG9jb2wge1xuICBwcml2YXRlIHJlYWRvbmx5IGt2OiBLdlByb3RvY29sXG5cbiAgY29uc3RydWN0b3Iob3B0aW9uczogQ29udGludWl0eUt2UHJvdG9jb2xPcHRpb25zKSB7XG4gICAgdGhpcy5rdiA9IG9wdGlvbnMua3ZcbiAgfVxuXG4gIC8qKlxuICAgKiBgY3JlYXRlLW5hbWVzcGFjZShuYW1lc3BhY2UpIC0+IHJlc3VsdDxfLCBrdi1lcnJvcj5gLlxuICAgKlxuICAgKiBEZWxlZ2F0ZXMgdG8gdGhlIHByaW1pdGl2ZS4gUHJpbWl0aXZlLWxldmVsIGVycm9ycyBhcmUgcmUtdGFnZ2VkXG4gICAqIGludG8gdGhlIHByb2ZpbGUncyBuYXJyb3dlciBgQ29udGludWl0eUt2RXJyb3JgIHZhcmlhbnQuXG4gICAqL1xuICBjcmVhdGVOYW1lc3BhY2UobmFtZXNwYWNlOiBzdHJpbmcpOiBDb250aW51aXR5S3ZVbml0UmVzdWx0IHtcbiAgICBjb25zdCBwcmltaXRpdmVSZXN1bHQgPSB0aGlzLmt2LmNyZWF0ZU5hbWVzcGFjZShuYW1lc3BhY2UpXG4gICAgaWYgKHByaW1pdGl2ZVJlc3VsdC50YWcgPT09ICdvaycpIHJldHVybiB7IHRhZzogJ29rJyB9XG4gICAgcmV0dXJuIHtcbiAgICAgIHRhZzogJ2VycicsXG4gICAgICB2YWw6IHByaW1pdGl2ZUVycm9yVG9Qcm9maWxlRXJyb3IocHJpbWl0aXZlUmVzdWx0LnZhbCksXG4gICAgfVxuICB9XG5cbiAgLyoqXG4gICAqIGBhcHBseShvcCkgLT4gcmVzdWx0PGt2LW9wLW91dGNvbWUsIGt2LWVycm9yPmAuXG4gICAqXG4gICAqIEpvdXJuYWxsZWQgYnkgdGhlIHByaW1pdGl2ZSDigJQgcmVwbGF5cyBvZiBhIHByZXZpb3VzbHktc2VlblxuICAgKiBgb3AuaWRgIHJldHVybiB0aGUgcmVjb3JkZWQgb3V0Y29tZSB3aXRob3V0IHJlLW11dGF0aW5nLlxuICAgKi9cbiAgYXBwbHkob3A6IENvbnRpbnVpdHlLdk9wKTogQ29udGludWl0eUt2UmVzdWx0PENvbnRpbnVpdHlLdk9wT3V0Y29tZT4ge1xuICAgIGNvbnN0IHByaW1pdGl2ZVJlc3VsdCA9IGRpc3BhdGNoS3ZPcCh0aGlzLmt2LCBvcClcbiAgICBpZiAocHJpbWl0aXZlUmVzdWx0LnRhZyA9PT0gJ2VycicpIHtcbiAgICAgIHJldHVybiB7XG4gICAgICAgIHRhZzogJ2VycicsXG4gICAgICAgIHZhbDogcHJpbWl0aXZlRXJyb3JUb1Byb2ZpbGVFcnJvcihwcmltaXRpdmVSZXN1bHQudmFsKSxcbiAgICAgIH1cbiAgICB9XG4gICAgcmV0dXJuIHsgdGFnOiAnb2snLCB2YWw6IHByaW1pdGl2ZU91dGNvbWVUb1Byb2ZpbGVPdXRjb21lKHByaW1pdGl2ZVJlc3VsdC52YWwpIH1cbiAgfVxuXG4gIC8qKlxuICAgKiBgbG9va3VwLW9wKG9wLWlkKSAtPiBvcHRpb248a3Ytb3Atb3V0Y29tZT5gLlxuICAgKlxuICAgKiBgdW5kZWZpbmVkYCBtYXBzIHRvIFdJVCBgb3B0aW9uOjpub25lYDsgYSByZWNvcmRlZCBvdXRjb21lIG1hcHNcbiAgICogdG8gYG9wdGlvbjo6c29tZShrdi1vcC1vdXRjb21lKWAgYWZ0ZXIgcmUtdGFnZ2luZyB0aHJvdWdoIHRoZVxuICAgKiBwcm9maWxlJ3MgdmFyaWFudCBzdXJmYWNlLlxuICAgKi9cbiAgbG9va3VwT3Aob3BJZDogc3RyaW5nKTogQ29udGludWl0eUt2T3BPdXRjb21lIHwgdW5kZWZpbmVkIHtcbiAgICBjb25zdCByZWMgPSB0aGlzLmt2Lmxvb2t1cE9wKG9wSWQpXG4gICAgaWYgKHJlYyA9PT0gdW5kZWZpbmVkKSByZXR1cm4gdW5kZWZpbmVkXG4gICAgcmV0dXJuIHByaW1pdGl2ZU91dGNvbWVUb1Byb2ZpbGVPdXRjb21lKHJlYylcbiAgfVxufVxuXG5mdW5jdGlvbiBkaXNwYXRjaEt2T3AoXG4gIGt2OiBLdlByb3RvY29sLFxuICBvcDogQ29udGludWl0eUt2T3AsXG4pOiBSZXR1cm5UeXBlPEt2UHJvdG9jb2xbJ2dldCddPiB7XG4gIHN3aXRjaCAob3Aua2luZC50YWcpIHtcbiAgICBjYXNlICdnZXQnOlxuICAgICAgcmV0dXJuIGt2LmdldChvcC5raW5kLnZhbC5uYW1lc3BhY2UsIG9wLmtpbmQudmFsLmtleSwgb3AuaWQsIG9wLmlkZW1wb3RlbmN5S2V5KVxuICAgIGNhc2UgJ3B1dCc6XG4gICAgICByZXR1cm4ga3YucHV0KFxuICAgICAgICBvcC5raW5kLnZhbC5uYW1lc3BhY2UsXG4gICAgICAgIG9wLmtpbmQudmFsLmtleSxcbiAgICAgICAgb3Aua2luZC52YWwudmFsdWUsXG4gICAgICAgIG9wLmlkLFxuICAgICAgICBvcC5pZGVtcG90ZW5jeUtleSxcbiAgICAgIClcbiAgICBjYXNlICdkZWxldGUnOlxuICAgICAgcmV0dXJuIGt2LmRlbGV0ZShvcC5raW5kLnZhbC5uYW1lc3BhY2UsIG9wLmtpbmQudmFsLmtleSwgb3AuaWQsIG9wLmlkZW1wb3RlbmN5S2V5KVxuICB9XG59XG5cbmZ1bmN0aW9uIHByaW1pdGl2ZUVycm9yVG9Qcm9maWxlRXJyb3IoXG4gIGVycjogeyB0YWc6ICd1bmtub3duLW5hbWVzcGFjZScgfCAna2V5LW5vdC1mb3VuZCcgfCAnaW50ZXJuYWwnOyB2YWw6IHN0cmluZyB9LFxuKTogQ29udGludWl0eUt2RXJyb3Ige1xuICBzd2l0Y2ggKGVyci50YWcpIHtcbiAgICBjYXNlICd1bmtub3duLW5hbWVzcGFjZSc6XG4gICAgICByZXR1cm4geyB0YWc6ICd1bmtub3duLW5hbWVzcGFjZScsIHZhbDogZXJyLnZhbCB9XG4gICAgY2FzZSAnaW50ZXJuYWwnOlxuICAgICAgcmV0dXJuIHsgdGFnOiAnaW50ZXJuYWwnLCB2YWw6IGVyci52YWwgfVxuICAgIGNhc2UgJ2tleS1ub3QtZm91bmQnOlxuICAgICAgLy8gTm90IHN1cmZhY2VkIHRocm91Z2ggdGhlIHByaW1pdGl2ZSBpbXBsIGluIHRoaXMgcGFja2FnZVxuICAgICAgLy8gKG1pc3NlcyBiZWNvbWUgY29tbWl0dGVke3ByZXZpb3VzOm5vbmV9KTsgaWYgYSBmdXR1cmVcbiAgICAgIC8vIHByaW1pdGl2ZS1zaWRlIGJhY2tlbmQgc3VyZmFjZXMgdGhpcyB2YXJpYW50LCBmb2xkIGl0IGludG9cbiAgICAgIC8vIGludGVybmFsIGhlcmUgcmF0aGVyIHRoYW4gYWRkaW5nIGEgbmV3IHByb2ZpbGUgdmFyaWFudC5cbiAgICAgIHJldHVybiB7IHRhZzogJ2ludGVybmFsJywgdmFsOiBga2V5LW5vdC1mb3VuZDogJHtlcnIudmFsfWAgfVxuICB9XG59XG5cbmZ1bmN0aW9uIHByaW1pdGl2ZU91dGNvbWVUb1Byb2ZpbGVPdXRjb21lKFxuICBvdXRjb21lOiBLdk9wT3V0Y29tZSxcbik6IENvbnRpbnVpdHlLdk9wT3V0Y29tZSB7XG4gIHN3aXRjaCAob3V0Y29tZS50YWcpIHtcbiAgICBjYXNlICdjb21taXR0ZWQnOlxuICAgICAgcmV0dXJuIHsgdGFnOiAnY29tbWl0dGVkJywgdmFsOiB7IHByZXZpb3VzOiBvdXRjb21lLnZhbC5wcmV2aW91cyB9IH1cbiAgICBjYXNlICdyZWplY3RlZCc6XG4gICAgICByZXR1cm4geyB0YWc6ICdyZWplY3RlZCcsIHZhbDogeyByZWFzb246IG91dGNvbWUudmFsLnJlYXNvbiB9IH1cbiAgICBjYXNlICd1bmNlcnRhaW4nOlxuICAgICAgcmV0dXJuIHsgdGFnOiAndW5jZXJ0YWluJyB9XG4gIH1cbn1cblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIEltcG9ydC1idW5kbGUgYXNzZW1ibHlcbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG5cbi8qKlxuICogQnVpbGQgdGhlIGB3YXNtb3M6Y29udGludWl0eS9zdWJzdHJhdGVgIGltcG9ydCBidW5kbGUgYmFja2VkIGJ5XG4gKiBgcHJvdG9jb2xgLiBGdW5jdGlvbiBuYW1lcyBhcmUga2ViYWItY2FzZSBwZXIgdGhlIFdJVCBjb252ZW50aW9uLlxuICovXG5leHBvcnQgZnVuY3Rpb24gbWFrZVN1YnN0cmF0ZUltcG9ydHMoXG4gIHByb3RvY29sOiBTdWJzdHJhdGVQcm90b2NvbCxcbik6IFJlY29yZDxzdHJpbmcsIHVua25vd24+IHtcbiAgcmV0dXJuIHtcbiAgICAnZW1pdC1hdWRpdC1ldmVudCc6IChldmVudDogQ29udGludWl0eUV2ZW50KTogdm9pZCA9PlxuICAgICAgcHJvdG9jb2wuZW1pdEF1ZGl0RXZlbnQoZXZlbnQpLFxuICAgICd2ZXJpZnktYWN0aXZlJzogKCk6IENvbnRpbnVpdHlSZXN1bHQ8R2VuZXJhdGlvbj4gPT4gcHJvdG9jb2wudmVyaWZ5QWN0aXZlKCksXG4gIH1cbn1cblxuLyoqXG4gKiBCdWlsZCB0aGUgYHdhc21vczpjb250aW51aXR5L2t2YCBpbXBvcnQgYnVuZGxlIGJhY2tlZCBieSBgcHJvdG9jb2xgLlxuICogRnVuY3Rpb24gbmFtZXMgYXJlIGtlYmFiLWNhc2UgcGVyIHRoZSBXSVQgY29udmVudGlvbi5cbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIG1ha2VDb250aW51aXR5S3ZJbXBvcnRzKFxuICBwcm90b2NvbDogQ29udGludWl0eUt2UHJvdG9jb2wsXG4pOiBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPiB7XG4gIHJldHVybiB7XG4gICAgJ2NyZWF0ZS1uYW1lc3BhY2UnOiAobmFtZXNwYWNlOiBzdHJpbmcpOiBDb250aW51aXR5S3ZVbml0UmVzdWx0ID0+XG4gICAgICBwcm90b2NvbC5jcmVhdGVOYW1lc3BhY2UobmFtZXNwYWNlKSxcbiAgICBhcHBseTogKFxuICAgICAgb3A6IENvbnRpbnVpdHlLdk9wLFxuICAgICk6IENvbnRpbnVpdHlLdlJlc3VsdDxDb250aW51aXR5S3ZPcE91dGNvbWU+ID0+IHByb3RvY29sLmFwcGx5KG9wKSxcbiAgICAnbG9va3VwLW9wJzogKG9wSWQ6IHN0cmluZyk6IENvbnRpbnVpdHlLdk9wT3V0Y29tZSB8IHVuZGVmaW5lZCA9PlxuICAgICAgcHJvdG9jb2wubG9va3VwT3Aob3BJZCksXG4gIH1cbn1cblxuZnVuY3Rpb24gZXJyVGV4dChlOiB1bmtub3duKTogc3RyaW5nIHtcbiAgaWYgKGUgaW5zdGFuY2VvZiBFcnJvcikgcmV0dXJuIGUubWVzc2FnZVxuICByZXR1cm4gU3RyaW5nKGUpXG59XG4iLCAiLyoqXG4gKiBKUyBpbXBsZW1lbnRhdGlvbiBvZiB0aGUgYGhvc3Q6anNAMC4xLjBgIFdJVCBwYWNrYWdlLlxuICpcbiAqIFRoZSBhZGFwdGVyIChhZGFwdGVyLWpzLndhc20pIGltcG9ydHMgdGhlc2UgaW50ZXJmYWNlczsgdGhlIEpTXG4gKiBob3N0IHByb3ZpZGVzIHRoZW0uIFRoaXMgbW9kdWxlIGlzIHRoZSBicmlkZ2UgZnJvbSBjb21wb25lbnQtbW9kZWxcbiAqIHNoYXBlcyAocmVzb3VyY2VzLCByZXN1bHRzLCBvcHRpb25zKSB0byBWOCBwcmltaXRpdmVzXG4gKiAoV2ViQXNzZW1ibHkuaW5zdGFudGlhdGUpIGFuZCB0aGUgQHRlZ21lbnR1bS93YXNpLXBvbHlmaWxsXG4gKiBpbXBvcnQgYnVuZGxlcy5cbiAqXG4gKiAjIyBTeW5jIHNlbWFudGljc1xuICpcbiAqIEV2ZXJ5IG1ldGhvZCBqY28gY2FsbHMgZnJvbSB0aGUgd2FzbSBzaWRlIG11c3QgcmV0dXJuIHN5bmNocm9ub3VzbHlcbiAqIOKAlCBgaG9zdDpqcy9jb21wb25lbnQvY29tcG9uZW50LWxpbmtlci5pbnN0YW50aWF0ZWAgYW5kIGZyaWVuZHMgYXJlXG4gKiBkZWNsYXJlZCBub24tYXN5bmMgaW4gV0lULCBhbmQgd2UgZG9uJ3QgdXNlIEpTUEkuIFRoYXQgY29uc3RyYWluc1xuICogdGhlIGRlc2lnbjogbmVzdGVkLWNvbXBvbmVudCBpbnN0YW50aWF0aW9uIHByZS1jb21waWxlcyBjb3JlXG4gKiBtb2R1bGVzIGFuZCBwcmUtYnVpbGRzIGltcG9ydHMgYXQgKm91dGVyLWxvYWQgdGltZSogKGFzeW5jKSwgdGhlblxuICogdGhlIHdhc20tdHJpZ2dlcmVkIGNhbGwgcGF0aCBpcyBwdXJlIGxvb2t1cCArIHN5bmMgV2ViQXNzZW1ibHlcbiAqIGluc3RhbnRpYXRpb24uXG4gKlxuICogIyMgTmVzdGVkIGluc3RhbnRpYXRpb25cbiAqXG4gKiBgQ29tcG9uZW50TGlua2VyLmluc3RhbnRpYXRlYCBsb29rcyB1cCB0aGUgaW5jb21pbmcgY29tcG9uZW50J3NcbiAqIGJ5dGVzIGFnYWluc3QgYSBwcmUtcmVnaXN0ZXJlZCBsaXN0IChwb3B1bGF0ZWQgdmlhXG4gKiBgY29uZmlndXJlSG9zdEpzKHsgbmVzdGVkQ29tcG9uZW50cyB9KWAgZnJvbSB0aGUgb3V0ZXIgbG9hZGVyKS4gT25cbiAqIGEgbWF0Y2gsIGl0IGNhbGxzIHRoZSBjb3JyZXNwb25kaW5nIGpjby10cmFuc3BpbGVkICpzeW5jKlxuICogYGluc3RhbnRpYXRlYCBmdW5jdGlvbi4gT24gYSBtaXNzLCBpdCB0aHJvd3MgYSBjbGVhciBlcnJvciDigJQgdGhlXG4gKiBydW50aW1lLWpjbyBmYWxsYmFjayAoT3B0aW9uIEEgaW4gdGhlIHBoYXNlLTIgcGxhbikgaXMgZGVmZXJyZWRcbiAqIHVudGlsIHVwc3RyZWFtIGpjbydzIGJ1bmRsZXIgaXNzdWVzIGFyZSByZXNvbHZlZC5cbiAqL1xuXG5pbXBvcnQgeyBpc0FjY2VwdGVkQ2FwLCB0eXBlIENhcEdyYW50IH0gZnJvbSAnLi9jYXBzLmpzJ1xuaW1wb3J0IHsgdW53cmFwQXJncywgd3JhcFJlc3VsdHMgfSBmcm9tICcuL21hcnNoYWwuanMnXG5pbXBvcnQge1xuICBLdlByb3RvY29sLFxuICBtYWtlS3ZJbXBvcnRzIGFzIF9tYWtlS3ZJbXBvcnRzRnJvbVByb3RvY29sLFxufSBmcm9tICcuL2t2LXByb3RvY29sLmpzJ1xuaW1wb3J0IHtcbiAgQ29udGludWl0eUt2UHJvdG9jb2wsXG4gIFN1YnN0cmF0ZVByb3RvY29sLFxuICBtYWtlQ29udGludWl0eUt2SW1wb3J0cyBhcyBfbWFrZUNvbnRpbnVpdHlLdkltcG9ydHNGcm9tUHJvdG9jb2wsXG4gIG1ha2VTdWJzdHJhdGVJbXBvcnRzIGFzIF9tYWtlU3Vic3RyYXRlSW1wb3J0c0Zyb21Qcm90b2NvbCxcbn0gZnJvbSAnLi9jb250aW51aXR5LXByb3RvY29sLmpzJ1xuaW1wb3J0IHsgRmVuY2VHdWFyZCB9IGZyb20gJy4vY29udGludWl0eS1mZW5jZS5qcydcbmltcG9ydCB0eXBlIHsgR2VuZXJhdGlvbiwgV29ya2xvYWRJZCB9IGZyb20gJy4vY29udGludWl0eS10eXBlcy5qcydcblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIENvbmZpZ3VyYXRpb24g4oCUIHBvcHVsYXRlZCBieSB0aGUgb3V0ZXIgbG9hZGVyIChXYXNtT3NCcm93c2VyLmxvYWQpXG4vLyBiZWZvcmUgdGhlIGNvbXBvc2VkIGNvbXBvbmVudCBpcyBpbnN0YW50aWF0ZWQuIE1vZHVsZS1sZXZlbCBzdGF0ZVxuLy8gaXMgZmluZSBmb3IgdGhlIHNpbmdsZS10ZW5hbnQgYnJvd3Nlci9Xb3JrZXIgZW1iZWRkaW5nIHBhdHRlcm47IGFcbi8vIHJlc291cmNlLWNvbnRleHQgYXBwcm9hY2ggd291bGQgYmUgbmVlZGVkIGlmIHdlIGhvc3RlZCBtdWx0aXBsZVxuLy8gd2FzbW9zIGluc3RhbmNlcyBpbiBvbmUgcnVudGltZS5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG5cbi8qKiBBIG5lc3RlZCB3YXNtIGNvbXBvbmVudCBwcmUtcmVnaXN0ZXJlZCBmb3IgaW5zdGFudGlhdGlvbi4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgUHJlUmVnaXN0ZXJlZE5lc3RlZENvbXBvbmVudCB7XG4gIC8qKiBSYXcgY29tcG9uZW50IGJ5dGVzLiBNYXRjaGVkIGJ5IG1lbWNtcCBhZ2FpbnN0IGBDb21wb25lbnQuZnJvbUJpbmFyeWAgaW5wdXQuICovXG4gIHJlYWRvbmx5IGJ5dGVzOiBVaW50OEFycmF5XG4gIC8qKlxuICAgKiBqY28tdHJhbnNwaWxlZCBzeW5jIGBpbnN0YW50aWF0ZWAuIFNpZ25hdHVyZTpcbiAgICogICAoZ2V0Q29yZU1vZHVsZSwgaW1wb3J0cywgaW5zdGFudGlhdGVDb3JlPykgPT4gUmVjb3JkPHN0cmluZywgdW5rbm93bj5cbiAgICogUHJvZHVjZWQgYnkgYGpjbyB0cmFuc3BpbGUgLS1pbnN0YW50aWF0aW9uIHN5bmMgLS1pbXBvcnQtYmluZGluZ3MgaHlicmlkYC5cbiAgICovXG4gIHJlYWRvbmx5IGluc3RhbnRpYXRlOiAoXG4gICAgZ2V0Q29yZU1vZHVsZTogKG5hbWU6IHN0cmluZykgPT4gV2ViQXNzZW1ibHkuTW9kdWxlLFxuICAgIGltcG9ydHM6IFJlY29yZDxzdHJpbmcsIFJlY29yZDxzdHJpbmcsIHVua25vd24+PixcbiAgICBpbnN0YW50aWF0ZUNvcmU/OiAoXG4gICAgICBtb2R1bGU6IFdlYkFzc2VtYmx5Lk1vZHVsZSxcbiAgICAgIGltcG9ydHM/OiBXZWJBc3NlbWJseS5JbXBvcnRzLFxuICAgICkgPT4gV2ViQXNzZW1ibHkuSW5zdGFuY2UsXG4gICkgPT4gUmVjb3JkPHN0cmluZywgdW5rbm93bj5cbiAgLyoqIFByZS1jb21waWxlZCBjb3JlIG1vZHVsZXMga2V5ZWQgYnkgdGhlIGZpbGVuYW1lIGpjbyBlbWl0cyAoZS5nLiBgbmVzdGVkLmNvcmUud2FzbWApLiAqL1xuICByZWFkb25seSBjb3JlTW9kdWxlczogUmVjb3JkPHN0cmluZywgV2ViQXNzZW1ibHkuTW9kdWxlPlxuICAvKipcbiAgICogV0FTSSBpbXBvcnRzIGZvciB0aGlzIHNwZWNpZmljIG5lc3RlZCBlbnRyeSDigJQgcHJlLWJ1aWx0IGF0IG91dGVyXG4gICAqIGxvYWQgdGltZSBmcm9tIGEgZnJlc2ggd2FzaS1wb2x5ZmlsbCBpbnN0YW5jZSwgc28gdGhpcyBuZXN0ZWQnc1xuICAgKiByZXNvdXJjZSB0YWJsZXMgKG9wZW4gRkRzLCBzdHJlYW0gaGFuZGxlcykgYXJlIGlzb2xhdGVkIGZyb21cbiAgICogYm90aCB0aGUgb3V0ZXIgaG9zdCBhbmQgZXZlcnkgb3RoZXIgbmVzdGVkIGVudHJ5LlxuICAgKlxuICAgKiBIYW5kZWQgdG8gYGVudHJ5Lmluc3RhbnRpYXRlYCB3aGVuIHRoZSBsaW5rZXIgc2VlcyBhXG4gICAqIGB3YXNpYCAvIGB3YXNpLXAyYCAvIGB3YXNpLXAyLXB1cmVgIGdyYW50LiBOZXN0ZWQgZ3Vlc3RzIHdpdGhcbiAgICogbm8gc3VjaCBncmFudCBnZXQgYHt9YCBhbmQgYW55IHdhc2k6KiBpbXBvcnQgYXR0ZW1wdCBmYWlscyBhdFxuICAgKiBqY28ncyBkZXN0cnVjdHVyZSBzdGVwIChmYWlsLWZhc3QsIGNsZWFyIGVycm9yKS5cbiAgICpcbiAgICogQ2FsbGVycyByYXJlbHkgc2V0IHRoaXMgZGlyZWN0bHkg4oCUIHRoZSBvdXRlciBsb2FkZXIgYnVpbGRzIGl0XG4gICAqIGZyb20gYHdhc2lJbnRlcmZhY2VzYCAoYmVsb3cpLlxuICAgKi9cbiAgcmVhZG9ubHkgd2FzaUltcG9ydHM/OiBSZWNvcmQ8c3RyaW5nLCBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPj5cbiAgLyoqXG4gICAqIFRoZSBleGFjdCBsaXN0IG9mIGB3YXNpOipgIGludGVyZmFjZXMgdGhpcyBuZXN0ZWQgaW1wb3J0cyAoZS5nLlxuICAgKiBgWyd3YXNpOnJhbmRvbS9yYW5kb21AMC4yLjAnXWApLiBDb21wdXRlZCBhdCBwcmVwIHRpbWUgdmlhXG4gICAqIGBpbnRyb3NwZWN0KClgIGluIE5vZGUg4oCUIHdlIGNhbid0IGRvIGl0IGF0IHJ1bnRpbWUgaW4gYSBicm93c2VyXG4gICAqIGJlY2F1c2UgaW50cm9zcGVjdCBpbnRlcm5hbGx5IHB1bGxzIGluIGpjby5cbiAgICpcbiAgICogV2hlbiBzZXQsIHRoZSBvdXRlciBsb2FkZXIgYnVpbGRzIGEgc2NvcGVkIFdBU0kgYnVuZGxlXG4gICAqIGNvbnRhaW5pbmcgb25seSB0aGVzZSBpbnRlcmZhY2VzIChkZWZlbnNlIGluIGRlcHRoKS4gV2hlbiB1bnNldCxcbiAgICogdGhlIG91dGVyIGZhbGxzIGJhY2sgdG8gdGhlIGZ1bGwgYmFzZWxpbmUuXG4gICAqL1xuICByZWFkb25seSB3YXNpSW50ZXJmYWNlcz86IHJlYWRvbmx5IHN0cmluZ1tdXG4gIC8qKlxuICAgKiBOb24tV0FTSSBpbXBvcnQgYnVuZGxlIGZvciB0aGlzIG5lc3RlZCBlbnRyeSDigJQgbWVyZ2VkIGludG8gdGhlXG4gICAqIGpjbyBgaW1wb3J0c2Agb2JqZWN0IGF0IGluc3RhbnRpYXRlIHRpbWUgd2hlbmV2ZXIgdGhlIGxpbmtlclxuICAgKiByZWNlaXZlZCBhbnkgbm9uLVdBU0kgSlMtc2lkZSBncmFudCAoY3VycmVudGx5IGBicm93c2VyOipgKS5cbiAgICpcbiAgICogVGhlIHNoYXJlZCBwYWNrYWdlIHRyZWF0cyB0aGlzIGFzIG9wYXF1ZSBhbmQgbWVyZ2VzIGFmdGVyIGFueVxuICAgKiBXQVNJIGJ1bmRsZSwgc28gb3ZlcmxhcHBpbmcga2V5cyAoZXh0cmVtZWx5IHVubGlrZWx5IGJldHdlZW5cbiAgICogYHdhc2k6KmAgYW5kIGBicm93c2VyOipgKSByZXNvbHZlIFwiYnJvd3NlciB3aW5zXCIuXG4gICAqXG4gICAqIEJ1aWx0IGJ5IHRoZSBsb2FkZXIg4oCUIHdhc21icm93c2VycyBhc3NlbWJsZXMgdGhpcyBmcm9tIGNhcCBncmFudHNcbiAgICogdmlhIGBidWlsZEJyb3dzZXJJbXBvcnRzYDsgd2FzbXdvcmtlcnMgZG9lc24ndCB1c2UgaXQgKFdvcmtlcnNcbiAgICogaGFzIG5vIGJyb3dzZXIgQVBJIHN1cmZhY2UsIGFuZCBpdCByZWplY3RzIGBicm93c2VyOipgIGF0IGdyYW50XG4gICAqIHRpbWUgdmlhIGBkZW5pZWRDYXBQcmVmaXhlc2ApLlxuICAgKi9cbiAgcmVhZG9ubHkgYnJvd3NlckltcG9ydHM/OiBSZWNvcmQ8c3RyaW5nLCBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPj5cbn1cblxuLyoqIE9uZSBlbnRyeSBpbiBgSG9zdEpzT3B0aW9ucy5kZW5pZWRDYXBQcmVmaXhlc2AuICovXG5leHBvcnQgaW50ZXJmYWNlIERlbmllZENhcFByZWZpeCB7XG4gIC8qKiBQcmVmaXggbWF0Y2ggYWdhaW5zdCB0aGUgcmF3IGNhcCBuYW1lIChlLmcuIGAnd29ya2VyczonYCkuICovXG4gIHJlYWRvbmx5IHByZWZpeDogc3RyaW5nXG4gIC8qKiBSZWplY3Rpb24gbWVzc2FnZSBpbmNsdWRlZCBpbiB0aGUgdGhyb3duIEVycm9yLiAqL1xuICByZWFkb25seSByZWFzb246IHN0cmluZ1xufVxuXG5leHBvcnQgaW50ZXJmYWNlIEhvc3RKc09wdGlvbnMge1xuICBuZXN0ZWRDb21wb25lbnRzPzogcmVhZG9ubHkgUHJlUmVnaXN0ZXJlZE5lc3RlZENvbXBvbmVudFtdXG4gIC8qKlxuICAgKiBFeHRlbnNpb24gZmVhdHVyZXMgdGhpcyBKUyBob3N0IGFkdmVydGlzZXMgdG8gdGhlIHdhc20gc2lkZS5cbiAgICogYWRhcHRlci1qcyB1bmlvbnMgdGhlc2Ugd2l0aCBpdHMgb3duIGhhcmRjb2RlZCBiYXNlbGluZVxuICAgKiAoY29tcG9uZW50LW1vZGVsLCB3YXNpOnByZXZpZXcyLCAuLi4pIHdoZW4gYW5zd2VyaW5nXG4gICAqIGB3YXNtb3M6cnVudGltZS9pbmZvYCBxdWVyaWVzLlxuICAgKlxuICAgKiBOYW1lcyBmb2xsb3cgdGhlIHdhc21vczpydW50aW1lL2luZm8gY29udmVudGlvbnMg4oCUXG4gICAqIGBcIndhc2k6cmFuZG9tXCJgLCBgXCJicm93c2VyOndlYmdwdVwiYCwgYFwid29ya2VyczprdlwiYCwgZXRjLlxuICAgKi9cbiAgZmVhdHVyZXM/OiByZWFkb25seSBzdHJpbmdbXVxuICAvKipcbiAgICogQWRkaXRpb25hbCBncmFudC10aW1lIGNhcCBnYXRlLiBBIGNhcCB0aGF0IHBhc3NlcyBgaXNBY2NlcHRlZENhcGBcbiAgICogYnV0IHdob3NlIG5hbWUgc3RhcnRzIHdpdGggb25lIG9mIHRoZXNlIHByZWZpeGVzIGlzIHJlamVjdGVkXG4gICAqIHdpdGggdGhlIHByb3ZpZGVkIHJlYXNvbi4gVXNlZCBieSB3YXNtYnJvd3NlcnMgdG8gcmVqZWN0XG4gICAqIGB3b3JrZXJzOipgIOKAlCB0aGUgc2hhcmVkIHJlZ2lzdHJ5IGhhcyB0byBhY2NlcHQgdGhlIG5hbWUgKHNvXG4gICAqIHdhc213b3JrZXJzIGNhbiBob25vciBpdCksIGJ1dCB0aGUgYnJvd3NlciBlbWJlZGRpbmcgaGFzIG5vXG4gICAqIGFuYWxvZ3VlIGFuZCB3b3VsZCBzaWxlbnRseSBtaXNsZWFkIGNhbGxlcnMuXG4gICAqL1xuICBkZW5pZWRDYXBQcmVmaXhlcz86IHJlYWRvbmx5IERlbmllZENhcFByZWZpeFtdXG59XG5cbmxldCBfbmVzdGVkQ29tcG9uZW50czogcmVhZG9ubHkgUHJlUmVnaXN0ZXJlZE5lc3RlZENvbXBvbmVudFtdID0gW11cbmxldCBfZmVhdHVyZXM6IHJlYWRvbmx5IHN0cmluZ1tdID0gW11cbmxldCBfZGVuaWVkQ2FwUHJlZml4ZXM6IHJlYWRvbmx5IERlbmllZENhcFByZWZpeFtdID0gW11cblxuLyoqXG4gKiBDb25maWd1cmUgdGhlIGhvc3Q6anMgcnVudGltZS4gQ2FsbGVkIG9uY2UgYnkgdGhlIG91dGVyIGxvYWRlclxuICogYmVmb3JlIGluc3RhbnRpYXRpbmcgdGhlIGNvbXBvc2VkIGNvbXBvbmVudC4gSWRlbXBvdGVudCDigJQgc3Vic2VxdWVudFxuICogY2FsbHMgcmVwbGFjZSB0aGUgcHJldmlvdXMgY29uZmlnLlxuICovXG5leHBvcnQgZnVuY3Rpb24gY29uZmlndXJlSG9zdEpzKG9wdGlvbnM6IEhvc3RKc09wdGlvbnMpOiB2b2lkIHtcbiAgX25lc3RlZENvbXBvbmVudHMgPSBvcHRpb25zLm5lc3RlZENvbXBvbmVudHMgPz8gW11cbiAgX2ZlYXR1cmVzID0gb3B0aW9ucy5mZWF0dXJlcyA/PyBbXVxuICBfZGVuaWVkQ2FwUHJlZml4ZXMgPSBvcHRpb25zLmRlbmllZENhcFByZWZpeGVzID8/IFtdXG59XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBSZXNvdXJjZSBjbGFzc2VzIOKAlCBqY28ncyBnZW5lcmF0ZWQgZ2x1ZSBpbnN0YW50aWF0ZXMgdGhlc2UuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG5leHBvcnQgY2xhc3MgRW5naW5lIHt9XG5cbmV4cG9ydCBpbnRlcmZhY2UgU3RvcmVMaW1pdHMge1xuICByZWFkb25seSBtYXhNZW1vcnlCeXRlcz86IGJpZ2ludFxufVxuXG4vKipcbiAqIE5PVEUg4oCUIGBtYXhNZW1vcnlCeXRlc2AgaXMgc3RvcmVkIGJ1dCBub3QgZW5mb3JjZWQgdG9kYXkuXG4gKlxuICogQSBuZXN0ZWQgZ3Vlc3QncyBtZW1vcnkgaXMgZ3Vlc3QtZGVjbGFyZWQgKFJ1c3QgY2R5bGliIGV4cG9ydHMgaXRzXG4gKiBvd24gbWVtb3J5KSwgc28gd2UgY2FuJ3QgY2FwIGl0IGF0IHRoZSBKUyBpbXBvcnQgYm91bmRhcnkuIFJlYWxcbiAqIGVuZm9yY2VtZW50IHdvdWxkIHJlcXVpcmUgcmV3cml0aW5nIHRoZSB3YXNtIG1lbW9yeSBzZWN0aW9uJ3NcbiAqIGBtYXhgIGZpZWxkIHByZS1jb21waWxlIOKAlCByZWFsIHdvcmssIGRlZmVycmVkLiBVbnRpbCB0aGVuLFxuICogYWRhcHRlci1qcydzIGluZm86OnN1cHBvcnRzIGludGVudGlvbmFsbHkgZG9lcyBOT1QgYWR2ZXJ0aXNlXG4gKiBgcmVzb3VyY2UtbGltaXRzOm1lbW9yeWAgc28gY2FsbGVycyBjYW4gZGV0ZWN0IHRoZSBhYnNlbmNlLlxuICovXG5leHBvcnQgY2xhc3MgU3RvcmUge1xuICBsaW1pdHM6IFN0b3JlTGltaXRzID0ge31cbiAgY29uc3RydWN0b3IoX2VuZ2luZTogRW5naW5lKSB7fVxuICBzZXRMaW1pdHMobGltaXRzOiBTdG9yZUxpbWl0cyk6IHZvaWQge1xuICAgIHRoaXMubGltaXRzID0gbGltaXRzXG4gIH1cbn1cblxuZXhwb3J0IGNsYXNzIENvbXBvbmVudCB7XG4gIGNvbnN0cnVjdG9yKHJlYWRvbmx5IGJ5dGVzOiBVaW50OEFycmF5KSB7fVxuXG4gIHN0YXRpYyBmcm9tQmluYXJ5KF9lbmdpbmU6IEVuZ2luZSwgYnl0ZXM6IFVpbnQ4QXJyYXkpOiBDb21wb25lbnQge1xuICAgIC8vIENvcHkgc28gdGhlIGd1ZXN0IGNhbid0IG11dGF0ZSBvdXIgcmVjb3JkIGFmdGVyIGhhbmRvZmYuXG4gICAgcmV0dXJuIG5ldyBDb21wb25lbnQoYnl0ZXMuc2xpY2UoKSlcbiAgfVxufVxuXG5leHBvcnQgY2xhc3MgQ29tcG9uZW50TGlua2VyIHtcbiAgcHJpdmF0ZSBncmFudHM6IENhcEdyYW50W10gPSBbXVxuXG4gIGNvbnN0cnVjdG9yKF9lbmdpbmU6IEVuZ2luZSkge31cblxuICBncmFudENhcChuYW1lOiBzdHJpbmcsIHNjb3BlOiBzdHJpbmcgfCB1bmRlZmluZWQpOiB2b2lkIHtcbiAgICBpZiAoIWlzQWNjZXB0ZWRDYXAobmFtZSkpIHtcbiAgICAgIHRocm93IG5ldyBFcnJvcihgdW5rbm93biBjYXAgJHtKU09OLnN0cmluZ2lmeShuYW1lKX1gKVxuICAgIH1cbiAgICBmb3IgKGNvbnN0IHsgcHJlZml4LCByZWFzb24gfSBvZiBfZGVuaWVkQ2FwUHJlZml4ZXMpIHtcbiAgICAgIGlmIChuYW1lLnN0YXJ0c1dpdGgocHJlZml4KSkge1xuICAgICAgICB0aHJvdyBuZXcgRXJyb3IoXG4gICAgICAgICAgYGNhcCAke0pTT04uc3RyaW5naWZ5KG5hbWUpfSBkZW5pZWQgYnkgaG9zdDogJHtyZWFzb259YCxcbiAgICAgICAgKVxuICAgICAgfVxuICAgIH1cbiAgICB0aGlzLmdyYW50cy5wdXNoKHsgbmFtZSwgc2NvcGUgfSlcbiAgfVxuXG4gIC8qKlxuICAgKiBTeW5jaHJvbm91cyBieSBkZXNpZ24gKHNlZSBmaWxlIGhlYWRlcikuIExvb2tzIHVwIHRoZSBpbmNvbWluZ1xuICAgKiBjb21wb25lbnQgaW4gdGhlIHByZS1yZWdpc3RlcmVkIGxpc3Q7IGluc3RhbnRpYXRlcyB0aGUgbWF0Y2hpbmdcbiAgICogcHJlLXRyYW5zcGlsZWQgc3luYyBlbnRyeS5cbiAgICovXG4gIGluc3RhbnRpYXRlKF9zdG9yZTogU3RvcmUsIGNvbXBvbmVudDogQ29tcG9uZW50KTogQ29tcG9uZW50SW5zdGFuY2Uge1xuICAgIGNvbnN0IGVudHJ5ID0gZmluZE1hdGNoaW5nTmVzdGVkKGNvbXBvbmVudC5ieXRlcylcbiAgICBpZiAoIWVudHJ5KSB7XG4gICAgICB0aHJvdyBuZXcgRXJyb3IoXG4gICAgICAgIGBubyBwcmUtcmVnaXN0ZXJlZCBuZXN0ZWQgY29tcG9uZW50IG1hdGNoZXMgKGJ5dGVzLmxlbmd0aD0ke2NvbXBvbmVudC5ieXRlcy5sZW5ndGh9KS4gYCArXG4gICAgICAgICAgYFJlZ2lzdGVyIGl0IHZpYSBjb25maWd1cmVIb3N0SnMoeyBuZXN0ZWRDb21wb25lbnRzOiBbLi4uXSB9KSBiZWZvcmUgaW5zdGFudGlhdGluZy5gLFxuICAgICAgKVxuICAgIH1cblxuICAgIGNvbnN0IGdldENvcmVNb2R1bGUgPSAobmFtZTogc3RyaW5nKTogV2ViQXNzZW1ibHkuTW9kdWxlID0+IHtcbiAgICAgIGNvbnN0IG0gPSBlbnRyeS5jb3JlTW9kdWxlc1tuYW1lXVxuICAgICAgaWYgKCFtKSB7XG4gICAgICAgIHRocm93IG5ldyBFcnJvcihcbiAgICAgICAgICBgbmVzdGVkIGNvbXBvbmVudDogbm8gY29yZSBtb2R1bGUgJHtKU09OLnN0cmluZ2lmeShuYW1lKX0uIGAgK1xuICAgICAgICAgICAgYEtub3duOiAke09iamVjdC5rZXlzKGVudHJ5LmNvcmVNb2R1bGVzKS5qb2luKCcsICcpfS5gLFxuICAgICAgICApXG4gICAgICB9XG4gICAgICByZXR1cm4gbVxuICAgIH1cblxuICAgIC8vIEdyYW50LWRyaXZlbiBpbXBvcnRzOiBhbnkgV0FTSSBjYXAgdW5sb2NrcyBUSElTIGVudHJ5J3NcbiAgICAvLyBwZXItbmVzdGVkIFdBU0kgYnVuZGxlIChpc29sYXRlZCByZXNvdXJjZSB0YWJsZXMpLiBOZXN0ZWRcbiAgICAvLyBndWVzdHMgd2l0aCBubyBXQVNJIGdyYW50IGdldCBhbiBlbXB0eSBpbXBvcnQgb2JqZWN0IChmaW5lXG4gICAgLy8gZm9yIHB1cmUgZ3Vlc3RzIGxpa2UgYSBsb25lIGBhZGQoYSxiKWApLlxuICAgIGNvbnN0IGdyYW50c1dhc2kgPSB0aGlzLmdyYW50cy5zb21lKFxuICAgICAgKGcpID0+IGcubmFtZSA9PT0gJ3dhc2knIHx8IGcubmFtZSA9PT0gJ3dhc2ktcDInIHx8IGcubmFtZSA9PT0gJ3dhc2ktcDItcHVyZScsXG4gICAgKVxuICAgIGNvbnN0IGltcG9ydHM6IFJlY29yZDxzdHJpbmcsIFJlY29yZDxzdHJpbmcsIHVua25vd24+PiA9XG4gICAgICBncmFudHNXYXNpICYmIGVudHJ5Lndhc2lJbXBvcnRzID8geyAuLi5lbnRyeS53YXNpSW1wb3J0cyB9IDoge31cblxuICAgIC8vIE5vbi1XQVNJIEpTLXNpZGUgY2FwcyAoY3VycmVudGx5IG9ubHkgYGJyb3dzZXI6KmApOiBpZiBhbnkgc3VjaFxuICAgIC8vIGdyYW50IGxhbmRlZCBvbiB0aGlzIGxpbmtlciBBTkQgdGhlIGVudHJ5IHNoaXBzIHByZS1idWlsdFxuICAgIC8vIGJyb3dzZXJJbXBvcnRzLCBtZXJnZSB0aGVtIGluLiBUaGUgbG9hZGVyIGNob3NlIHdoaWNoIHNwZWNpZmljXG4gICAgLy8gYnJvd3NlcjoqIG5hbWVzIGdvdCB3aXJlZCB3aGVuIGl0IGFzc2VtYmxlZCBgZW50cnkuYnJvd3NlckltcG9ydHNgO1xuICAgIC8vIHdlIGRvbid0IHJlLWZpbHRlciBoZXJlLlxuICAgIGNvbnN0IGdyYW50c0Jyb3dzZXIgPSB0aGlzLmdyYW50cy5zb21lKChnKSA9PiBnLm5hbWUuc3RhcnRzV2l0aCgnYnJvd3NlcjonKSlcbiAgICBpZiAoZ3JhbnRzQnJvd3NlciAmJiBlbnRyeS5icm93c2VySW1wb3J0cykge1xuICAgICAgT2JqZWN0LmFzc2lnbihpbXBvcnRzLCBlbnRyeS5icm93c2VySW1wb3J0cylcbiAgICB9XG5cbiAgICBjb25zdCBleHBvcnRzID0gZW50cnkuaW5zdGFudGlhdGUoXG4gICAgICBnZXRDb3JlTW9kdWxlLFxuICAgICAgaW1wb3J0cyxcbiAgICAgIC8vIFN5bmMgamNvIGluc3RhbnRpYXRlIGV4cGVjdHMgYSBzeW5jIGNvcmUgaW5zdGFudGlhdG9yLlxuICAgICAgKG1vZHVsZSwgaW1wb3J0c09iaikgPT4gbmV3IFdlYkFzc2VtYmx5Lkluc3RhbmNlKG1vZHVsZSwgaW1wb3J0c09iaiksXG4gICAgKVxuXG4gICAgcmV0dXJuIG5ldyBDb21wb25lbnRJbnN0YW5jZShleHBvcnRzKVxuICB9XG59XG5cbmV4cG9ydCBjbGFzcyBDb21wb25lbnRJbnN0YW5jZSB7XG4gIGNvbnN0cnVjdG9yKHByaXZhdGUgcmVhZG9ubHkgZXhwb3J0czogUmVjb3JkPHN0cmluZywgdW5rbm93bj4pIHt9XG5cbiAgZ2V0RnVuYyhfc3RvcmU6IFN0b3JlLCBuYW1lOiBzdHJpbmcpOiBDb21wb25lbnRGdW5jIHwgdW5kZWZpbmVkIHtcbiAgICBjb25zdCBmbiA9IHRoaXMuZXhwb3J0c1tuYW1lXVxuICAgIGlmICh0eXBlb2YgZm4gIT09ICdmdW5jdGlvbicpIHJldHVybiB1bmRlZmluZWRcbiAgICByZXR1cm4gbmV3IENvbXBvbmVudEZ1bmMoZm4gYXMgKC4uLmFyZ3M6IHVua25vd25bXSkgPT4gdW5rbm93bilcbiAgfVxufVxuXG4vKiogVGhlIGNvbXBvbmVudC12YWwgdmFyaWFudHMgamNvIGVtaXRzIG9uIHRoZSBKUyBzaWRlLiAqL1xuZXhwb3J0IHR5cGUgQ29tcG9uZW50VmFsID1cbiAgfCB7IHRhZzogJ2N2LWJvb2wnOyB2YWw6IGJvb2xlYW4gfVxuICB8IHsgdGFnOiAnY3YtczgnIHwgJ2N2LXMxNicgfCAnY3YtczMyJzsgdmFsOiBudW1iZXIgfVxuICB8IHsgdGFnOiAnY3YtdTgnIHwgJ2N2LXUxNicgfCAnY3YtdTMyJzsgdmFsOiBudW1iZXIgfVxuICB8IHsgdGFnOiAnY3YtczY0JyB8ICdjdi11NjQnOyB2YWw6IGJpZ2ludCB9XG4gIHwgeyB0YWc6ICdjdi1mMzInIHwgJ2N2LWY2NCc7IHZhbDogbnVtYmVyIH1cbiAgfCB7IHRhZzogJ2N2LWNoYXInOyB2YWw6IHN0cmluZyB9XG4gIHwgeyB0YWc6ICdjdi1zdHJpbmcnOyB2YWw6IHN0cmluZyB9XG4gIHwgeyB0YWc6ICdjdi1saXN0LXU4JzsgdmFsOiBVaW50OEFycmF5IH1cbiAgfCB7IHRhZzogJ2N2LW9wdGlvbic7IHZhbDogbnVtYmVyIHwgdW5kZWZpbmVkIH1cbiAgLy8gQ29udGFpbmVyIHZhcmlhbnRzIOKAlCBhcmVuYS1pbmRleGVkLCBub3QgeWV0IGltcGxlbWVudGVkIGZvciBuZXN0ZWQgY2FsbHMuXG4gIHwgeyB0YWc6IHN0cmluZzsgdmFsOiB1bmtub3duIH1cblxuZXhwb3J0IGNsYXNzIENvbXBvbmVudEZ1bmMge1xuICBjb25zdHJ1Y3Rvcihwcml2YXRlIHJlYWRvbmx5IGZuOiAoLi4uYXJnczogdW5rbm93bltdKSA9PiB1bmtub3duKSB7fVxuXG4gIC8qKlxuICAgKiBTeW5jIGJ5IGRlc2lnbi4gVW53cmFwcyBhcmVuYS1lbmNvZGVkIGNvbXBvbmVudC12YWwgYXJncyBpbnRvXG4gICAqIEpTIHZhbHVlcyAocmVjdXJzaXZlbHkgZm9yIGNvbnRhaW5lciB0eXBlcyksIGludm9rZXMsIHRoZW4gd3JhcHNcbiAgICogdGhlIHJlc3VsdCBiYWNrIGludG8gYXJlbmEgZm9ybWF0LiBTZWUgYG1hcnNoYWwudHNgIGZvciB0aGUgZnVsbFxuICAgKiB1bndyYXAvd3JhcCBjb250cmFjdCBhbmQgdGhlIHR5cGUtaW5mZXJlbmNlIGNhdmVhdHMgb24gdGhlIHdyYXBcbiAgICogc2lkZS5cbiAgICpcbiAgICogRnVuY3Rpb24gcGFyYW1ldGVyIGNvdW50OiBmb3IgTVZQIHdlIGFzc3VtZSBhbGwgaW5jb21pbmcgYXJlbmFcbiAgICogZW50cmllcyBhcmUgcm9vdHMgKG5vIHNjcmF0Y2ggYWZ0ZXIgdGhlbSkuIFJlYWwgc2lnbmF0dXJlcyB3aXRoXG4gICAqIG11bHRpLWFyZyBjYWxscyB3aGVyZSBzb21lIHBhcmFtcyBhcmUgY29udGFpbmVycyB3b3JrIGZpbmUg4oCUXG4gICAqIGpjbyBhbHdheXMgcGFja3MgdGhlIHJvb3RzIGZpcnN0IGFuZCBwdXRzIGNvbnRhaW5lciBjaGlsZHJlblxuICAgKiBhZnRlci4gV2UganVzdCBuZWVkIHRvIGtub3cgaG93IG1hbnkgcm9vdHMgdGhlcmUgYXJlLCB3aGljaFxuICAgKiBlcXVhbHMgdGhlIG51bWJlciBvZiBKUyBwYXJhbXMgamNvJ3MgZXhwb3J0ZWQgd3JhcHBlciBleHBlY3RzXG4gICAqICg9PSB0aGlzLmZuLmxlbmd0aCkuXG4gICAqL1xuICBjYWxsKF9zdG9yZTogU3RvcmUsIGFyZ3M6IHJlYWRvbmx5IENvbXBvbmVudFZhbFtdKTogQ29tcG9uZW50VmFsW10ge1xuICAgIGNvbnN0IHBhcmFtQ291bnQgPSB0aGlzLmZuLmxlbmd0aCA+IDAgPyB0aGlzLmZuLmxlbmd0aCA6IGFyZ3MubGVuZ3RoXG4gICAgY29uc3QganNBcmdzID0gdW53cmFwQXJncyhhcmdzLCBNYXRoLm1pbihwYXJhbUNvdW50LCBhcmdzLmxlbmd0aCkpXG4gICAgY29uc3QgcmVzdWx0ID0gdGhpcy5mbiguLi5qc0FyZ3MpXG4gICAgaWYgKHJlc3VsdCA9PT0gdW5kZWZpbmVkIHx8IHJlc3VsdCA9PT0gbnVsbCkgcmV0dXJuIFtdXG4gICAgLy8gU2luZ2xlLXJlc3VsdCBhc3N1bXB0aW9uIOKAlCBqY28gcGFja3MgYSBzaW5nbGUgcmV0dXJuIHZhbHVlIGluXG4gICAgLy8gdGhlIGZpcnN0IGFyZW5hIHNsb3QuIE11bHRpLXJldHVybiAoV0lUIHR1cGxlcyBvZiByZXR1cm5cbiAgICAvLyB0eXBlcykgd291bGQgZXh0ZW5kIHRoaXMgdG8gd3JhcCBlYWNoIGVsZW1lbnQgb2YgYSByZXR1cm5lZFxuICAgIC8vIGFycmF5IG9yIGEgcmV0dXJuZWQgb2JqZWN0IHdpdGggbnVtZXJpYyBrZXlzLlxuICAgIHJldHVybiB3cmFwUmVzdWx0cyhbcmVzdWx0XSlcbiAgfVxufVxuXG5mdW5jdGlvbiBmaW5kTWF0Y2hpbmdOZXN0ZWQoYnl0ZXM6IFVpbnQ4QXJyYXkpOiBQcmVSZWdpc3RlcmVkTmVzdGVkQ29tcG9uZW50IHwgdW5kZWZpbmVkIHtcbiAgZm9yIChjb25zdCBlbnRyeSBvZiBfbmVzdGVkQ29tcG9uZW50cykge1xuICAgIGlmIChieXRlc0VxdWFsKGVudHJ5LmJ5dGVzLCBieXRlcykpIHJldHVybiBlbnRyeVxuICB9XG4gIHJldHVybiB1bmRlZmluZWRcbn1cblxuZnVuY3Rpb24gYnl0ZXNFcXVhbChhOiBVaW50OEFycmF5LCBiOiBVaW50OEFycmF5KTogYm9vbGVhbiB7XG4gIGlmIChhLmxlbmd0aCAhPT0gYi5sZW5ndGgpIHJldHVybiBmYWxzZVxuICBmb3IgKGxldCBpID0gMDsgaSA8IGEubGVuZ3RoOyBpKyspIHtcbiAgICBpZiAoYVtpXSAhPT0gYltpXSkgcmV0dXJuIGZhbHNlXG4gIH1cbiAgcmV0dXJuIHRydWVcbn1cblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIEltcG9ydCBidW5kbGUgYXNzZW1ibHkg4oCUIHRoZSBzaGFwZSBqY28gZXhwZWN0cyB3aGVuIGluc3RhbnRpYXRpbmdcbi8vIHRoZSBPVVRFUiBjb21wb3NlZCBjb21wb25lbnQgKHBvcnRhYmxlX2NvbXBvc2VkX2pzLndhc20pLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuLyoqXG4gKiBGYWxsYmFjayBgaG9zdDpqcy93b3JrZXJzYCBpbXBsZW1lbnRhdGlvbi4gQWRhcHRlci1qcyBpbXBvcnRzIHRoaXNcbiAqIGludGVyZmFjZSBhdCB0aGUgb3V0ZXIgd29ybGQgbGV2ZWwgc28gZXZlcnkgSlMgaG9zdCBtdXN0IHByb3ZpZGVcbiAqIGl0IOKAlCBldmVuIGhvc3RzIHRoYXQgaGF2ZSBubyByZWFsIFdvcmtlcnMgYW5hbG9ndWUgKHdhc21icm93c2VycykuXG4gKiBCb3RoIG1ldGhvZHMgYmVoYXZlIGFzIGlmIG5vIGdyYW50IGNvdmVyZWQgdGhlbTogYGxvb2t1cEt2YCByZXR1cm5zXG4gKiB1bmRlZmluZWQ7IGBLdk5hbWVzcGFjZWAgbWV0aG9kcyB0aHJvdyB0aGUgXCJub3QgeWV0IHdpcmVkXCIgZXJyb3JcbiAqIHRoYXQgUGhhc2UgQSB1c2VzIGV2ZXJ5d2hlcmUuXG4gKlxuICogd2FzbXdvcmtlcnMgcmVwbGFjZXMgdGhpcyBidW5kbGUgd2l0aCBhIHJlYWwgb25lIOKAlCBzZWVcbiAqIGB3YXNtd29ya2Vycy9zcmMvd29ya2Vycy1jYXBzLnRzYC4gd2FzbWJyb3dzZXJzIGtlZXBzIHRoaXMgc3R1YlxuICogYW5kIGFkZGl0aW9uYWxseSByZWplY3RzIGB3b3JrZXJzOipgIGF0IGdyYW50IHRpbWUuXG4gKi9cbmV4cG9ydCBjbGFzcyBTdHViS3ZOYW1lc3BhY2Uge1xuICBnZXQoX2tleTogc3RyaW5nKTogUHJvbWlzZTxVaW50OEFycmF5IHwgdW5kZWZpbmVkPiB7XG4gICAgdGhyb3cgbmV3IEVycm9yKFxuICAgICAgJ3dvcmtlcnM6a3YgbWV0aG9kcyByZXF1aXJlIGhvc3Q6anNAMC4yLjAgYXN5bmMgc3VwcG9ydCDigJQgZGVmZXJyZWQnLFxuICAgIClcbiAgfVxuICBwdXQoX2tleTogc3RyaW5nLCBfdmFsdWU6IFVpbnQ4QXJyYXkpOiBQcm9taXNlPHZvaWQ+IHtcbiAgICB0aHJvdyBuZXcgRXJyb3IoXG4gICAgICAnd29ya2VyczprdiBtZXRob2RzIHJlcXVpcmUgaG9zdDpqc0AwLjIuMCBhc3luYyBzdXBwb3J0IOKAlCBkZWZlcnJlZCcsXG4gICAgKVxuICB9XG4gIGRlbGV0ZShfa2V5OiBzdHJpbmcpOiBQcm9taXNlPHZvaWQ+IHtcbiAgICB0aHJvdyBuZXcgRXJyb3IoXG4gICAgICAnd29ya2VyczprdiBtZXRob2RzIHJlcXVpcmUgaG9zdDpqc0AwLjIuMCBhc3luYyBzdXBwb3J0IOKAlCBkZWZlcnJlZCcsXG4gICAgKVxuICB9XG59XG5cbmV4cG9ydCBmdW5jdGlvbiBtYWtlV29ya2Vyc1N0dWJJbXBvcnRzKCk6IFJlY29yZDxzdHJpbmcsIFJlY29yZDxzdHJpbmcsIHVua25vd24+PiB7XG4gIHJldHVybiB7XG4gICAgJ2hvc3Q6anMvd29ya2Vycyc6IHtcbiAgICAgIEt2TmFtZXNwYWNlOiBTdHViS3ZOYW1lc3BhY2UsXG4gICAgICBsb29rdXBLdjogKF9uYW1lOiBzdHJpbmcpOiBTdHViS3ZOYW1lc3BhY2UgfCB1bmRlZmluZWQgPT4gdW5kZWZpbmVkLFxuICAgIH0sXG4gIH1cbn1cblxuZXhwb3J0IGZ1bmN0aW9uIG1ha2VIb3N0SnNJbXBvcnRzKFxuICBvcHRpb25zOiBNYWtlSG9zdEpzSW1wb3J0c09wdGlvbnMgPSB7fSxcbik6IFJlY29yZDxzdHJpbmcsIFJlY29yZDxzdHJpbmcsIHVua25vd24+PiB7XG4gIHJldHVybiB7XG4gICAgJ2hvc3Q6anMvdHlwZXMnOiB7fSxcbiAgICAnaG9zdDpqcy9lbmdpbmUnOiB7IEVuZ2luZSB9LFxuICAgICdob3N0OmpzL3N0b3JlJzogeyBTdG9yZSB9LFxuICAgICdob3N0OmpzL2NvbXBvbmVudCc6IHtcbiAgICAgIENvbXBvbmVudCxcbiAgICAgIENvbXBvbmVudExpbmtlcixcbiAgICAgIENvbXBvbmVudEluc3RhbmNlLFxuICAgICAgQ29tcG9uZW50RnVuYyxcbiAgICB9LFxuICAgICdob3N0OmpzL2ZlYXR1cmVzJzoge1xuICAgICAgLy8gUmV0dXJucyBhIGZyZXNoIGFycmF5IGVhY2ggY2FsbCDigJQgdGhlIHdhc20gc2lkZSBtYXkgY2FsbFxuICAgICAgLy8gbXVsdGlwbGUgdGltZXMgZHVyaW5nIGEgc2luZ2xlIGluZm86OmdldF9pbmZvKCk7IHdlIHdhbnRcbiAgICAgIC8vIGNvbnNpc3RlbnQtYnV0LW5vdC1zaGFyZWQgc25hcHNob3RzLlxuICAgICAgbGlzdEZlYXR1cmVzOiAoKSA9PiBbLi4uX2ZlYXR1cmVzXSxcbiAgICB9LFxuICAgICd3YXNtb3M6aG9zdC90aW1lcnMnOiBtYWtlVGltZXJzSW1wb3J0cygpLFxuICAgICd3YXNtb3M6aG9zdC9odHRwJzogbWFrZUh0dHBJbXBvcnRzKG9wdGlvbnMpLFxuICAgICd3YXNtb3M6aG9zdC93ZWJzb2NrZXQnOiBtYWtlV2Vic29ja2V0SW1wb3J0cyhvcHRpb25zKSxcbiAgICAnd2FzbW9zOmhvc3Qva3YnOiBtYWtlSG9zdEt2SW1wb3J0cygpLFxuICAgICd3YXNtb3M6Y29udGludWl0eS9zdWJzdHJhdGUnOiBtYWtlQ29udGludWl0eVN1YnN0cmF0ZUltcG9ydHMoKSxcbiAgICAnd2FzbW9zOmNvbnRpbnVpdHkva3YnOiBtYWtlQ29udGludWl0eUt2SW1wb3J0cygpLFxuICAgIC4uLm1ha2VXb3JrZXJzU3R1YkltcG9ydHMoKSxcbiAgfVxufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gd2FzbW9zOmhvc3QvdGltZXJzIOKAlCBzeW5jaHJvbm91cyBzbGVlcCArIG1vbm90b25pYyBjbG9jayAoTGF5ZXIgMSkuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy9cbi8vIExheWVyLTEgcHJpbWl0aXZlIHBlciBBRFItMDAwNCAoUG9ydGFibGUgYWRhcHRlciBvd25zIGNhcGFiaWxpdHlcbi8vIHNlbWFudGljcykuIEV2ZXJ5IGhvc3Qg4oCUIHdhc210aW1lLCBXQU1SLCBKVk0sIEpTIOKAlCBwcm92aWRlc1xuLy8gYHdhc21vczpob3N0L3RpbWVyc2AgdW5pZm9ybWx5LCBhbmQgYWRhcHRlci13YXNtLWNtJ3MgTGF5ZXItMlxuLy8gYFRpbWVyc0d1ZXN0YCBjYWxscyBpbiBoZXJlLiBUaGUgY2FwYWJpbGl0eSBsb2dpYyBsaXZlcyBpbiB3YXNtO1xuLy8gdGhpcyBmaWxlIG9ubHkgb3ducyB0aGUgc3luYyBKU+KGkk9TIGVkZ2UuXG4vL1xuLy8gVGhlIHdhc23ihpJKUyBpbXBvcnQgYm91bmRhcnkgaXMgc3luYyAoc2VlIGZpbGUgaGVhZGVyKSwgc28gdGhlXG4vLyB0aW1lciBwcmltaXRpdmUgaGFzIHRvIGJsb2NrIFdJVEhPVVQgeWllbGRpbmcgdGhlIGV2ZW50IGxvb3AuXG4vLyBPbmx5IGBBdG9taWNzLndhaXRgIG9uIGEgU2hhcmVkQXJyYXlCdWZmZXItYmFja2VkIEludDMyQXJyYXlcbi8vIG9mZmVycyB0aGF0IGluIEpTLiBFbnZpcm9ubWVudHMgd2hlcmUgaXQgZG9lc24ndCB3b3JrOlxuLy9cbi8vICAgLSBCcm93c2VyIG1haW4gdGhyZWFkIChzcGVjLWZvcmJpZGRlbjsgQXRvbWljcy53YWl0IHRocm93cykuXG4vLyAgIC0gQW55IGVudmlyb25tZW50IHdpdGhvdXQgU2hhcmVkQXJyYXlCdWZmZXIgKENsb3VkZmxhcmUgV29ya2Vycyxcbi8vICAgICBicm93c2VycyB3aXRob3V0IGNyb3NzLW9yaWdpbiBpc29sYXRpb24pLlxuLy9cbi8vIEluIHRob3NlIGNhc2VzIHdlIHRocm93IGFuIEVycm9yIHdob3NlIG1lc3NhZ2UgYWRhcHRlci13YXNtLWNtXG4vLyBwYXR0ZXJuLW1hdGNoZXMgdG8gY2xhc3NpZnkgYXMgYGVycm9yLWNhdGVnb3J5Ojp1bnN1cHBvcnRlZGAuXG4vLyBTZW50aW5lbCBwaHJhc2VzOiBcIlNoYXJlZEFycmF5QnVmZmVyXCIsIFwiQXRvbWljcy53YWl0XCIsXG4vLyBcInVuc3VwcG9ydGVkXCIsIFwiY2Fubm90IGJsb2NrXCIuXG5cbi8qKlxuICogRGV0ZWN0IGF0IGZpcnN0LXVzZSB3aGV0aGVyIGBBdG9taWNzLndhaXRgIG9uIGEgU2hhcmVkQXJyYXlCdWZmZXJcbiAqIHdpbGwgYWN0dWFsbHkgYmxvY2sgb24gdGhpcyB0aHJlYWQuIENocm9tZS9TYWZhcmkgZXhwb3NlIFNBQiBidXRcbiAqIHJlZnVzZSBgQXRvbWljcy53YWl0YCBvbiB0aGUgbWFpbiB0aHJlYWQgKHNwZWMpLCBzbyBhIHJ1bnRpbWVcbiAqIHByb2JlIGlzIHRoZSBvbmx5IGhvbmVzdCBhbnN3ZXIuXG4gKlxuICogQ2FjaGVkIOKAlCB0aGUgYW5zd2VyIGlzIHN0YWJsZSBmb3IgdGhlIGxpZmV0aW1lIG9mIHRoZSBpc29sYXRlLlxuICovXG5sZXQgX2F0b21pY3NXYWl0T2s6IGJvb2xlYW4gfCB1bmRlZmluZWRcbmZ1bmN0aW9uIGF0b21pY3NXYWl0QXZhaWxhYmxlKCk6IGJvb2xlYW4ge1xuICBpZiAoX2F0b21pY3NXYWl0T2sgIT09IHVuZGVmaW5lZCkgcmV0dXJuIF9hdG9taWNzV2FpdE9rXG4gIGlmICh0eXBlb2YgU2hhcmVkQXJyYXlCdWZmZXIgIT09ICdmdW5jdGlvbicgfHwgdHlwZW9mIEF0b21pY3MgPT09ICd1bmRlZmluZWQnKSB7XG4gICAgX2F0b21pY3NXYWl0T2sgPSBmYWxzZVxuICAgIHJldHVybiBmYWxzZVxuICB9XG4gIHRyeSB7XG4gICAgLy8gUHJvYmU6IHdhaXQgMCBtcyBvbiBhIHZhbHVlIHRoYXQgaXNuJ3QgYGV4cGVjdGVkYCDigJQgcmV0dXJuc1xuICAgIC8vICdub3QtZXF1YWwnIHdpdGhvdXQgYmxvY2tpbmcuIElmIHRoZSBlbnZpcm9ubWVudCBmb3JiaWRzXG4gICAgLy8gQXRvbWljcy53YWl0IGVudGlyZWx5IChtYWluIHRocmVhZCksIHRoaXMgdGhyb3dzIGEgVHlwZUVycm9yXG4gICAgLy8gc3luY2hyb25vdXNseTsgY2F0Y2hpbmcgaXQgZ2l2ZXMgYSBjbGVhbiBmYWxsYmFjayBzaWduYWwuXG4gICAgY29uc3QgcHJvYmUgPSBuZXcgSW50MzJBcnJheShuZXcgU2hhcmVkQXJyYXlCdWZmZXIoNCkpXG4gICAgQXRvbWljcy53YWl0KHByb2JlLCAwLCAxLCAwKVxuICAgIF9hdG9taWNzV2FpdE9rID0gdHJ1ZVxuICB9IGNhdGNoIHtcbiAgICBfYXRvbWljc1dhaXRPayA9IGZhbHNlXG4gIH1cbiAgcmV0dXJuIF9hdG9taWNzV2FpdE9rXG59XG5cbi8vIFByb2Nlc3Mtc3RhYmxlIG1vbm90b25pYyBlcG9jaC4gYHBlcmZvcm1hbmNlLm5vdygpYCBpcyBtb25vdG9uaWNcbi8vIHdpdGhpbiBhIHNpbmdsZSByZWFsbTsgYW5jaG9yIGl0IHRvIGEgZml4ZWQgYmFzZWxpbmUgc28gdGhlXG4vLyByZXR1cm5lZCBuYW5vcyBhcmUgQmlnSW50cyB0aGF0IGdyb3cgZnJvbSB+MCByYXRoZXIgdGhhbiBiZWluZ1xuLy8gZG9taW5hdGVkIGJ5IHRoZSBcIm1pbGxpcyBzaW5jZSBuYXZpZ2F0aW9uU3RhcnRcIiBvZmZzZXQuXG5jb25zdCBfZXBvY2hNcyA9ICgoKSA9PiB7XG4gIGlmICh0eXBlb2YgcGVyZm9ybWFuY2UgIT09ICd1bmRlZmluZWQnICYmIHR5cGVvZiBwZXJmb3JtYW5jZS5ub3cgPT09ICdmdW5jdGlvbicpIHtcbiAgICByZXR1cm4gcGVyZm9ybWFuY2Uubm93KClcbiAgfVxuICByZXR1cm4gRGF0ZS5ub3coKVxufSkoKVxuXG5mdW5jdGlvbiBtb25vdG9uaWNOb3dOYW5vcygpOiBiaWdpbnQge1xuICBjb25zdCBub3cgPVxuICAgIHR5cGVvZiBwZXJmb3JtYW5jZSAhPT0gJ3VuZGVmaW5lZCcgJiYgdHlwZW9mIHBlcmZvcm1hbmNlLm5vdyA9PT0gJ2Z1bmN0aW9uJ1xuICAgICAgPyBwZXJmb3JtYW5jZS5ub3coKVxuICAgICAgOiBEYXRlLm5vdygpXG4gIGNvbnN0IGRlbHRhTXMgPSBub3cgLSBfZXBvY2hNc1xuICAvLyBwZXJmb3JtYW5jZS5ub3coKSBoYXMgc3ViLW1pbGxpc2Vjb25kIHByZWNpc2lvbiAodXN1YWxseSAxMDB1c1xuICAvLyBpbiBicm93c2VycykuIFByZXNlcnZlIGl0IGJ5IG11bHRpcGx5aW5nIGF0IGY2NCBwcmVjaXNpb24gdGhlblxuICAvLyBjb252ZXJ0aW5nIHRvIEJpZ0ludCBuYW5vcy5cbiAgcmV0dXJuIEJpZ0ludChNYXRoLm1heCgwLCBNYXRoLnJvdW5kKGRlbHRhTXMgKiAxXzAwMF8wMDApKSlcbn1cblxuZnVuY3Rpb24gd2FpdEZvck5hbm9zKG5hbm9zOiBiaWdpbnQpOiB2b2lkIHtcbiAgaWYgKG5hbm9zIDw9IDBuKSByZXR1cm5cbiAgaWYgKCFhdG9taWNzV2FpdEF2YWlsYWJsZSgpKSB7XG4gICAgdGhyb3cgbmV3IEVycm9yKFxuICAgICAgJ3dhc21vczpob3N0L3RpbWVyczogc2xlZXAgdW5zdXBwb3J0ZWQgaGVyZSDigJQgQXRvbWljcy53YWl0IG9uIGEgU2hhcmVkQXJyYXlCdWZmZXIgJyArXG4gICAgICAgICdpcyBub3QgYXZhaWxhYmxlIChuZWVkcyBOb2RlLCBvciBhIFdvcmtlciB3aXRoIGNyb3NzLW9yaWdpbiBpc29sYXRpb24pJyxcbiAgICApXG4gIH1cbiAgLy8gQXRvbWljcy53YWl0IHRha2VzIG1pbGxpcy4gUHJlc2VydmUgc3ViLW1zIGlucHV0IGJ5IHJvdW5kaW5nIHVwXG4gIC8vIOKAlCBhc2xlZXAgbGVzcyB0aGFuIDFtcyBpcyBpbmRpc3Rpbmd1aXNoYWJsZSBmcm9tIFwibm90IHJlYWxseVxuICAvLyBhc2xlZXBcIiBhbmQgcm91bmRpbmcgZG93biB0byAwIHdvdWxkIHJldHVybiBpbnN0YW50bHkuXG4gIGNvbnN0IG1pbGxpc0JpZyA9IChuYW5vcyArIDk5OV85OTluKSAvIDFfMDAwXzAwMG5cbiAgLy8gQ2FwIGF0IGEgbGFyZ2UgYnV0IHNhZmUgdmFsdWU7IE1BWF9TQUZFX0lOVEVHRVIgaXMgfjI4NUsgeWVhcnNcbiAgLy8gaW4gbWlsbGlzIHNvIGFueSByZWFsaXN0aWMgZHVyYXRpb24gZml0cy5cbiAgY29uc3QgbWlsbGlzID0gTnVtYmVyKFxuICAgIG1pbGxpc0JpZyA+IEJpZ0ludChOdW1iZXIuTUFYX1NBRkVfSU5URUdFUilcbiAgICAgID8gQmlnSW50KE51bWJlci5NQVhfU0FGRV9JTlRFR0VSKVxuICAgICAgOiBtaWxsaXNCaWcsXG4gIClcbiAgY29uc3QgYnVmID0gbmV3IEludDMyQXJyYXkobmV3IFNoYXJlZEFycmF5QnVmZmVyKDQpKVxuICAvLyBgd2FpdChidWYsIDAsIDAsIG1pbGxpcylgIGJsb2NrcyB1cCB0byBgbWlsbGlzYC4gU2luY2Ugbm8gb3RoZXJcbiAgLy8gdGhyZWFkIHdyaXRlcyB0byBgYnVmYCwgaXQgYWx3YXlzIHJldHVybnMgdmlhIHRoZSAndGltZWQtb3V0J1xuICAvLyBwYXRoIOKAlCB0aGlzIGlzIGEgYm91bmRlZCBzbGVlcCwgbm90IGEgcmVhbCBzeW5jaHJvbml6YXRpb24uXG4gIEF0b21pY3Mud2FpdChidWYsIDAsIDAsIG1pbGxpcylcbn1cblxuZnVuY3Rpb24gd2FpdFVudGlsTmFub3MoZGVhZGxpbmU6IGJpZ2ludCk6IHZvaWQge1xuICBjb25zdCBub3cgPSBtb25vdG9uaWNOb3dOYW5vcygpXG4gIGlmIChkZWFkbGluZSA+IG5vdykgd2FpdEZvck5hbm9zKGRlYWRsaW5lIC0gbm93KVxufVxuXG5leHBvcnQgZnVuY3Rpb24gbWFrZVRpbWVyc0ltcG9ydHMoKTogUmVjb3JkPHN0cmluZywgdW5rbm93bj4ge1xuICByZXR1cm4ge1xuICAgIHdhaXRGb3JOYW5vcyxcbiAgICB3YWl0VW50aWxOYW5vcyxcbiAgICBtb25vdG9uaWNOb3dOYW5vcyxcbiAgfVxufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gd2FzbW9zOmhvc3QvaHR0cCDigJQgc3luY2hyb25vdXMgSFRUUCByZXF1ZXN0L3Jlc3BvbnNlIChMYXllciAxKS5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vL1xuLy8gTGF5ZXItMSBwcmltaXRpdmUgcGVyIEFEUi0wMDA0LiBhZGFwdGVyLXdhc20tY20ncyBMYXllci0yXG4vLyBgSHR0cEd1ZXN0YCBjYWxscyBpbiBoZXJlIHNvIHRoZSBjYXBhYmlsaXR5J3MgbWFyc2hhbGluZyArXG4vLyBlcnJvci1jbGFzc2lmaWNhdGlvbiBjb2RlIGxpdmVzIGluIHdhc207IHRoaXMgZmlsZSBvbmx5IG93bnMgdGhlXG4vLyBzeW5jIEpT4oaSbmV0d29yayBlZGdlLlxuLy9cbi8vIFRoZSB3YXNt4oaSSlMgaW1wb3J0IGJvdW5kYXJ5IGlzIHN5bmMgKHNlZSBmaWxlIGhlYWRlcikuIGBmZXRjaCgpYFxuLy8gaXMgYXN5bmMgZXZlcnl3aGVyZSBpdCBleGlzdHMuIEJyaWRnaW5nIHRoZSB0d28gc3luY2hyb25vdXNseSBpblxuLy8gSlMgcmVxdWlyZXMgdGhlIHNhbWUgYEF0b21pY3Mud2FpdGAgb24gU2hhcmVkQXJyYXlCdWZmZXIgdHJpY2tcbi8vIHRoYXQgdGltZXJzIHVzZXMsIGJ1dCB3aXRoIGEgd29ya2VyK21haW4tdGhyZWFkIHByb3h5IHBpcGVsaW5lOlxuLy9cbi8vICAgMS4gV2FzbSBydW5zIGluIGEgV29ya2VyLlxuLy8gICAyLiBXb3JrZXIgd3JpdGVzIHRoZSBzZXJpYWxpemVkIHJlcXVlc3QgaW50byBhIFNBQiBhbmRcbi8vICAgICAgYEF0b21pY3Mud2FpdGBzIG9uIGEgc2lnbmFsIHNsb3QuXG4vLyAgIDMuIE1haW4gdGhyZWFkIHBlcmZvcm1zIGBmZXRjaCgpYCwgd3JpdGVzIHRoZSBzZXJpYWxpemVkXG4vLyAgICAgIHJlc3BvbnNlIGJhY2sgaW50byB0aGUgU0FCLCBgQXRvbWljcy5ub3RpZnlgcy5cbi8vICAgNC4gV29ya2VyIHJlc3VtZXMgYW5kIHJldHVybnMgdGhlIHJlc3BvbnNlIHN5bmNocm9ub3VzbHkuXG4vL1xuLy8gVW5kZXIgQURSLTAwMDQgdGhhdCBhcmNoaXRlY3R1cmUgb25seSBoYXMgdG8gYmUgYnVpbHQgT05DRSAoaXRcbi8vIGxpdmVzIGhlcmUgYXQgTGF5ZXIgMSkgcmF0aGVyIHRoYW4gcGVyLWFkYXB0ZXIuIEl0J3Mgc3RpbGwgb3V0XG4vLyBvZiBzY29wZSBmb3IgdGhpcyBsYW5kaW5nIOKAlCBNVlAgc2hpcHMgYW4gXCJ1bnN1cHBvcnRlZFwiIHN0dWIgd2hvc2Vcbi8vIHRocm93biBtZXNzYWdlIGFkYXB0ZXItd2FzbS1jbSBwYXR0ZXJuLW1hdGNoZXMgaW50b1xuLy8gYGVycm9yLWNhdGVnb3J5Ojp1bnN1cHBvcnRlZGAuIFNhbWUgc2hhcGUgYXMgdGltZXJzIG9uIG5vbi1TQUJcbi8vIGVudmlyb25tZW50czsgY2FsbGVycyBjYW4gZGV0ZWN0IHRoZSBjYXBhYmlsaXR5J3MgYWJzZW5jZSB2aWFcbi8vIGBpbmZvLnN1cHBvcnRzKFwiaHR0cFwiKWAgYW5kIGZhbGwgYmFjayBvciBmYWlsIGNsZWFubHkuXG4vL1xuLy8gU2VudGluZWwgcGhyYXNlcyB0aGUgYWRhcHRlciBjbGFzc2lmaWVzIGFzIHVuc3VwcG9ydGVkOlxuLy8gYFNoYXJlZEFycmF5QnVmZmVyYCwgYHVuc3VwcG9ydGVkYCwgYGZldGNoYCwgYGh0dHBgLCBgY2Fubm90IGJsb2NrYC5cbi8vXG4vLyBFbnZpcm9ubWVudHMgdG9kYXk6XG4vL1xuLy8gICAtIE5vZGUuanM6ICAgICAgICAgICAgICAgICAgdW5zdXBwb3J0ZWQgKHVuZGljaS1pbi13b3JrZXIgcGF0aFxuLy8gICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgaXMgYSBwbGF1c2libGUgZnV0dXJlKS5cbi8vICAgLSBCcm93c2VyIG1haW4gdGhyZWFkOiAgICAgIHVuc3VwcG9ydGVkIChubyBzeW5jIGZldGNoIGF0IGFsbCkuXG4vLyAgIC0gQnJvd3NlciB3b3JrZXIgKyBDT09QL0NPRVA6IHVuc3VwcG9ydGVkIChuZWVkcyB0aGUgU0FCIHByb3h5KS5cbi8vICAgLSBDbG91ZGZsYXJlIFdvcmtlcnM6ICAgICAgIHVuc3VwcG9ydGVkIChubyBTQUIsIGBmZXRjaCgpYFxuLy8gICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgYXN5bmMtb25seTsgbmVlZHMgYW4gb3V0ZXIgcHJveHkpLlxuXG4vLyBSZS1leHBvcnQgdGhlIHNoYXJlZCBIVFRQIHR5cGVzIHNvIGV4aXN0aW5nIGNvbnN1bWVycyBrZWVwIGltcG9ydGluZ1xuLy8gdGhlbSBmcm9tIGBob3N0LWpzLnRzYCB1bmNoYW5nZWQuIFRoZSBjYW5vbmljYWwgZGVmaW5pdGlvbnMgbGl2ZSBpblxuLy8gYGh0dHAtdHlwZXMudHNgIHNvIHRoZSBydW50aW1lLWFnbm9zdGljIHByb3RvY29sIG1vZHVsZSBjYW4gY29uc3VtZVxuLy8gdGhlbSB3aXRob3V0IHB1bGxpbmcgaW4gdGhpcyBmaWxlJ3MgdHJhbnNwb3J0IHdpcmluZy5cbmV4cG9ydCB0eXBlIHsgV2FzbW9zSG9zdEh0dHBSZXF1ZXN0LCBXYXNtb3NIb3N0SHR0cFJlc3BvbnNlIH0gZnJvbSAnLi9odHRwLXR5cGVzLmpzJ1xuaW1wb3J0IHR5cGUgeyBXYXNtb3NIb3N0SHR0cFJlcXVlc3QsIFdhc21vc0hvc3RIdHRwUmVzcG9uc2UgfSBmcm9tICcuL2h0dHAtdHlwZXMuanMnXG5cbi8qKlxuICogRGVmYXVsdCBgZmV0Y2hgIOKAlCByZXBvcnRzIHRoZSBjYXBhYmlsaXR5IGFzIHVuc3VwcG9ydGVkLiBLZXB0IGFzXG4gKiB0aGUgbW9kdWxlJ3MgaW5pdGlhbCBpbXBsIHNvIGNhbGxlcnMgd2hvIG5ldmVyIG9wdCBpbnRvIGEgcmVhbFxuICogdHJhbnNwb3J0IChicm93c2VycyB0b2RheTsgQ2xvdWRmbGFyZSBXb3JrZXJzIGluZGVmaW5pdGVseSkgZ2V0IGFcbiAqIGNsZWFyIGRpYWdub3N0aWMgY2xhc3NpZmllZCBhcyBgZXJyb3ItY2F0ZWdvcnk6OnVuc3VwcG9ydGVkYCBvbiB0aGVcbiAqIGFkYXB0ZXIgc2lkZS5cbiAqXG4gKiBTZW50aW5lbCBwaHJhc2VzIHRoZSBhZGFwdGVyIGNsYXNzaWZpZXMgYXMgdW5zdXBwb3J0ZWQ6XG4gKiBgU2hhcmVkQXJyYXlCdWZmZXJgLCBgdW5zdXBwb3J0ZWRgLCBgZmV0Y2hgLCBgaHR0cGAsIGBjYW5ub3QgYmxvY2tgLlxuICovXG5mdW5jdGlvbiBodHRwRmV0Y2hVbnN1cHBvcnRlZChfcmVxOiBXYXNtb3NIb3N0SHR0cFJlcXVlc3QpOiBXYXNtb3NIb3N0SHR0cFJlc3BvbnNlIHtcbiAgdGhyb3cgbmV3IEVycm9yKFxuICAgICd3YXNtb3M6aG9zdC9odHRwOiBzeW5jIGZldGNoIHVuc3VwcG9ydGVkIGhlcmUg4oCUIHRoZSB3YXNt4oaSSlMgYm91bmRhcnkgaXMgc3luYyAnICtcbiAgICAgICdidXQgYGZldGNoKClgIGlzIGFzeW5jLCBzbyBicmlkZ2luZyByZXF1aXJlcyBhIFNoYXJlZEFycmF5QnVmZmVyICsgJyArXG4gICAgICAnd29ya2VyLXByb3h5IHBpcGVsaW5lLiBPbiBOb2RlLCBvcHQgaW50byB0aGUgcmVhbCBpbXBsIGZyb20gYSB3b3JrZXIgJyArXG4gICAgICBcInZpYSBgZW5hYmxlSHR0cEZvck5vZGVXb3JrZXIoKWAgaW4gYEB0ZWdtZW50dW0vd2FzbW9zLWhvc3QtanMvbm9kZWAgXCIgK1xuICAgICAgJyhhbmQgaW5zdGFsbCBgcnVuSHR0cE5vZGVNYWluSGFuZGxlcih3b3JrZXIpYCBvbiB0aGUgcGFyZW50KS4gJyArXG4gICAgICAnSW4gY3Jvc3Mtb3JpZ2luLWlzb2xhdGVkIGJyb3dzZXJzLCBvcHQgaW4gdmlhIGBlbmFibGVIdHRwRm9yQnJvd3NlcldvcmtlcigpYCAvICcgK1xuICAgICAgXCJgcnVuSHR0cEJyb3dzZXJGZXRjaFdvcmtlcigpYCBpbiBgQHRlZ21lbnR1bS93YXNtb3MtaG9zdC1qcy9icm93c2VyYC4gXCIgK1xuICAgICAgJ0Nsb3VkZmxhcmUgV29ya2VycyBzdGF5IG9uIHRoaXMgc3R1YiAobm8gU2hhcmVkQXJyYXlCdWZmZXIpLicsXG4gIClcbn1cblxuLy8gSW5kaXJlY3Rpb24gc28gZXh0ZXJuYWwgdHJhbnNwb3J0IG1vZHVsZXMgKGh0dHAtbm9kZS50cyB0b2RheSkgY2FuXG4vLyBzd2FwIHRoZSBpbXBsIGluIGFmdGVyIHRoZSBXSVQgYmluZGluZ3MgaGF2ZSBiZWVuIGFzc2VtYmxlZC4gVGhlXG4vLyBjbG9zdXJlIGNhcHR1cmVkIGJ5IGBtYWtlSHR0cEltcG9ydHNgIHJlYWRzIF9odHRwRmV0Y2hJbXBsIGZyZXNoIG9uXG4vLyBlYWNoIGNhbGwgcmF0aGVyIHRoYW4gc25hcHNob3R0aW5nIHRoZSByZWZlcmVuY2UuXG5sZXQgX2h0dHBGZXRjaEltcGw6IChyZXE6IFdhc21vc0hvc3RIdHRwUmVxdWVzdCkgPT4gV2FzbW9zSG9zdEh0dHBSZXNwb25zZSA9XG4gIGh0dHBGZXRjaFVuc3VwcG9ydGVkXG5cbi8qKlxuICogUmVwbGFjZSB0aGUgYHdhc21vczpob3N0L2h0dHBgIGZldGNoIGltcGxlbWVudGF0aW9uLiBDYWxsZWQgYnlcbiAqIHJ1bnRpbWUtc3BlY2lmaWMgdHJhbnNwb3J0IG1vZHVsZXMg4oCUIGBlbmFibGVIdHRwRm9yTm9kZVdvcmtlcigpYCBpblxuICogYC4vbm9kZWAsIGFuZCAoZnV0dXJlKSBhbiBlcXVpdmFsZW50IGZvciBjcm9zcy1vcmlnaW4taXNvbGF0ZWRcbiAqIGJyb3dzZXJzLiBDYWxsZXJzIHdobyBieXBhc3MgdGhvc2UgaGVscGVycyBhbmQgc3dhcCBkaXJlY3RseSBhcmVcbiAqIGZ1bGx5IHJlc3BvbnNpYmxlIGZvciB0aGUgc3luYy1yZXR1cm4gY29udHJhY3QuXG4gKlxuICogSWRlbXBvdGVudCDigJQgdGhlIGxhc3QgY2FsbCB3aW5zLiBQYXNzIGB1bmRlZmluZWRgIHRvIHJlc2V0IHRvIHRoZVxuICogXCJ1bnN1cHBvcnRlZFwiIHN0dWIuXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBzZXRIdHRwRmV0Y2hJbXBsKFxuICBpbXBsOiAoKHJlcTogV2FzbW9zSG9zdEh0dHBSZXF1ZXN0KSA9PiBXYXNtb3NIb3N0SHR0cFJlc3BvbnNlKSB8IHVuZGVmaW5lZCxcbik6IHZvaWQge1xuICBfaHR0cEZldGNoSW1wbCA9IGltcGwgPz8gaHR0cEZldGNoVW5zdXBwb3J0ZWRcbn1cblxuZnVuY3Rpb24gaHR0cEZldGNoKHJlcTogV2FzbW9zSG9zdEh0dHBSZXF1ZXN0KTogV2FzbW9zSG9zdEh0dHBSZXNwb25zZSB7XG4gIHJldHVybiBfaHR0cEZldGNoSW1wbChyZXEpXG59XG5cbi8qKlxuICogT3B0aW9ucyBmb3IgYG1ha2VIdHRwSW1wb3J0c2AgLyBgbWFrZUhvc3RKc0ltcG9ydHNgLlxuICpcbiAqIGBqc3BpYCDigJQgd2hlbiBzZXQsIHVzZSB0aGUgSmF2YVNjcmlwdCBQcm9taXNlIEludGVncmF0aW9uIHRyYW5zcG9ydFxuICogaW5zdGVhZCBvZiB0aGUgc3luYyBTQUItYmFzZWQgb25lLiBUaGUgdmFsdWUgaXMgYW4gYXN5bmMgZmV0Y2hcbiAqIGZ1bmN0aW9uIHRoYXQgamNvJ3MgdHJhbnNwaWxlIHdpbGwgd3JhcCB3aXRoIGBXZWJBc3NlbWJseS5TdXNwZW5kaW5nYFxuICogYXQgYnVpbGQgdGltZSAodmlhIGAtLWFzeW5jLW1vZGUganNwaSAtLWFzeW5jLWltcG9ydHMgJ3dhc21vczpob3N0L2h0dHBAMC4xLjAjZmV0Y2gnYCkuXG4gKiBTZWUgYGRvY3MvaHR0cC1vbi1jZi13b3JrZXJzLm1kYCAoaW4gd2FzbW9zKSBmb3IgdGhlIHJlY2lwZSBhbmRcbiAqIHVwc3RyZWFtIHN0YXRlOyBzZWUgYC4vanNwaWAgZm9yIHRoZSBoaWdoZXItbGV2ZWwgY29uZmlndXJhdGlvblxuICogaGVscGVyLlxuICpcbiAqIGB0cnVlYCBhbG9uZSBwbHVncyBpbiBhIG1pbmltYWwgZGVmYXVsdCB0aGF0IHdyYXBzXG4gKiBgZ2xvYmFsVGhpcy5mZXRjaGAgd2l0aCBubyBvcHRpb25zLiBDb25zdW1lcnMgdGhhdCBuZWVkIGN1c3RvbVxuICogZmV0Y2ggLyByZWplY3RSZXF1ZXN0IC8gdGltZW91dCBoYW5kbGluZyBzaG91bGQgdXNlXG4gKiBgZW5hYmxlSHR0cEZvckpzcGkob3B0cylgIGZyb20gYEB0ZWdtZW50dW0vd2FzbW9zLWhvc3QtanMvanNwaWAg4oCUXG4gKiB0aGF0IGhlbHBlciByZXR1cm5zIHRoZSBzYW1lIGJ1bmRsZSBzaGFwZSwgcHJlLWNvbmZpZ3VyZWQuXG4gKlxuICogRGlyZWN0IHN3YXAgc2VtYW50aWNzOiBhbiBhc3luYyBmdW5jdGlvbiByZXR1cm5lZCBpbnRvIHRoZSBpbXBvcnRzXG4gKiBvYmplY3Qgc2hvcnQtY2lyY3VpdHMgdGhlIGBfaHR0cEZldGNoSW1wbGAgc2xvdCBlbnRpcmVseSAodGhlIHNsb3RcbiAqIGlzIGZvciB0aGUgc3luYyBTQUIgdHJhbnNwb3J0cyBhbmQgamNvJ3MgU3VzcGVuZGluZyB3cmFwcGVyIGRvZXNuJ3RcbiAqIGdvIHRocm91Z2ggaXQpLiBTQUIgZmxvdyDigJQgYHNldEh0dHBGZXRjaEltcGxgICsgYGVuYWJsZUh0dHBGb3JOb2RlV29ya2VyYFxuICogLyBgZW5hYmxlSHR0cEZvckJyb3dzZXJXb3JrZXJgIOKAlCBpcyB1bmNoYW5nZWQgd2hlbiBganNwaWAgaXMgdW5zZXQuXG4gKi9cbmV4cG9ydCBpbnRlcmZhY2UgTWFrZUhvc3RKc0ltcG9ydHNPcHRpb25zIHtcbiAgcmVhZG9ubHkganNwaT86XG4gICAgfCBib29sZWFuXG4gICAgfCAoKHJlcTogV2FzbW9zSG9zdEh0dHBSZXF1ZXN0KSA9PiBQcm9taXNlPFdhc21vc0hvc3RIdHRwUmVzcG9uc2U+KVxuICAvKipcbiAgICogYGpzcGlXZWJzb2NrZXRgIOKAlCBhbmFsb2d1ZSBvZiBganNwaWAgZm9yIHRoZSBXZWJTb2NrZXQgc3VyZmFjZS5cbiAgICogV2hlbiBzZXQsIHBsdWcgYW4gYXN5bmMgYG9wZW5gIGZ1bmN0aW9uIGRpcmVjdGx5IGludG9cbiAgICogYHdhc21vczpob3N0L3dlYnNvY2tldGAgKHRoZSBjYWxsZXIgd3JhcHMgaXQgd2l0aFxuICAgKiBgV2ViQXNzZW1ibHkuU3VzcGVuZGluZ2ApLiBUaGUgU0FCLWJhc2VkIGBfd2Vic29ja2V0Q29ubmVjdGlvbkNsc2BcbiAgICogc2xvdCBpcyBieXBhc3NlZC4gU2V0dGluZyBgdHJ1ZWAgYWxvbmUgcGx1Z3MgaW4gYSBtaW5pbWFsIGRlZmF1bHRcbiAgICogdGhhdCB3cmFwcyBgZ2xvYmFsVGhpcy5XZWJTb2NrZXRgOyBjb25zdW1lcnMgd2FudGluZyBjdXN0b21cbiAgICogV2ViU29ja2V0IGN0b3IgLyByZWplY3RPcGVuIC8ga25vYnMgc2hvdWxkIHVzZVxuICAgKiBgZW5hYmxlV2Vic29ja2V0Rm9ySnNwaShvcHRzKWAgZnJvbSBgQHRlZ21lbnR1bS93YXNtb3MtaG9zdC1qcy9qc3BpYC5cbiAgICovXG4gIHJlYWRvbmx5IGpzcGlXZWJzb2NrZXQ/OlxuICAgIHwgYm9vbGVhblxuICAgIHwgKChcbiAgICAgICAgdXJsOiBzdHJpbmcsXG4gICAgICAgIHN1YnByb3RvY29scz86IHJlYWRvbmx5IHN0cmluZ1tdLFxuICAgICAgICBoZWFkZXJzPzogUmVhZG9ubHlBcnJheTxyZWFkb25seSBbc3RyaW5nLCBVaW50OEFycmF5XT4sXG4gICAgICApID0+IFByb21pc2U8dW5rbm93bj4pXG59XG5cbmV4cG9ydCBmdW5jdGlvbiBtYWtlSHR0cEltcG9ydHMoXG4gIG9wdGlvbnM6IE1ha2VIb3N0SnNJbXBvcnRzT3B0aW9ucyA9IHt9LFxuKTogUmVjb3JkPHN0cmluZywgdW5rbm93bj4ge1xuICBjb25zdCBqc3BpID0gb3B0aW9ucy5qc3BpXG4gIGlmIChqc3BpKSB7XG4gICAgY29uc3QgaW1wbCA9IHR5cGVvZiBqc3BpID09PSAnZnVuY3Rpb24nID8ganNwaSA6IGRlZmF1bHRKc3BpRmV0Y2hcbiAgICByZXR1cm4geyBmZXRjaDogaW1wbCB9XG4gIH1cbiAgcmV0dXJuIHsgZmV0Y2g6IGh0dHBGZXRjaCB9XG59XG5cbi8qKlxuICogTWluaW1hbCBkZWZhdWx0IEpTUEkgZmV0Y2gg4oCUIHdyYXBzIGBnbG9iYWxUaGlzLmZldGNoYCB3aXRoIGJ1ZmZlcmVkXG4gKiBib2R5IGhhbmRsaW5nIGFuZCB0aGUgc2FtZSB0aW1lb3V0IC8gYWJvcnQgc2VtYW50aWNzIGFzIHRoZSBTQUJcbiAqIHRyYW5zcG9ydHMuIENhbGxlcnMgd2FudGluZyByZWplY3RSZXF1ZXN0IC8gYSBjdXN0b20gZmV0Y2ggLyBiaWdnZXJcbiAqIGtub2JzIHNob3VsZCB1c2UgYGVuYWJsZUh0dHBGb3JKc3BpKClgIGZyb20gYC4vanNwaWAuXG4gKi9cbmFzeW5jIGZ1bmN0aW9uIGRlZmF1bHRKc3BpRmV0Y2goXG4gIHJlcTogV2FzbW9zSG9zdEh0dHBSZXF1ZXN0LFxuKTogUHJvbWlzZTxXYXNtb3NIb3N0SHR0cFJlc3BvbnNlPiB7XG4gIGNvbnN0IGRvRmV0Y2ggPSAoZ2xvYmFsVGhpcyBhcyB1bmtub3duIGFzIHsgZmV0Y2g/OiB0eXBlb2YgZmV0Y2ggfSkuZmV0Y2hcbiAgaWYgKHR5cGVvZiBkb0ZldGNoICE9PSAnZnVuY3Rpb24nKSB7XG4gICAgdGhyb3cgbmV3IEVycm9yKFxuICAgICAgJ3dhc21vczpob3N0L2h0dHA6IEpTUEkgZGVmYXVsdCBmZXRjaCByZXF1aXJlcyBnbG9iYWxUaGlzLmZldGNoOyAnICtcbiAgICAgICAgXCJwYXNzIG9wdGlvbnMuZmV0Y2ggdG8gYGVuYWJsZUh0dHBGb3JKc3BpKClgIGlmIHRoZSBydW50aW1lIGxhY2tzIG9uZS5cIixcbiAgICApXG4gIH1cbiAgY29uc3QgaGVhZGVycyA9IG5ldyBIZWFkZXJzKClcbiAgZm9yIChjb25zdCBbbmFtZSwgdmFsdWVdIG9mIHJlcS5oZWFkZXJzKSB7XG4gICAgaGVhZGVycy5hcHBlbmQobmFtZSwgbmV3IFRleHREZWNvZGVyKCkuZGVjb2RlKHZhbHVlKSlcbiAgfVxuICBjb25zdCBjb250cm9sbGVyID0gbmV3IEFib3J0Q29udHJvbGxlcigpXG4gIGxldCB0aW1lb3V0SGFuZGxlOiBSZXR1cm5UeXBlPHR5cGVvZiBzZXRUaW1lb3V0PiB8IHVuZGVmaW5lZFxuICBpZiAocmVxLnRpbWVvdXROcyA+IDBuKSB7XG4gICAgY29uc3QgbXMgPSBOdW1iZXIoKHJlcS50aW1lb3V0TnMgKyA5OTlfOTk5bikgLyAxXzAwMF8wMDBuKVxuICAgIHRpbWVvdXRIYW5kbGUgPSBzZXRUaW1lb3V0KCgpID0+IGNvbnRyb2xsZXIuYWJvcnQoKSwgbXMpXG4gIH1cbiAgdHJ5IHtcbiAgICBjb25zdCBtZXRob2RVcHBlciA9IHJlcS5tZXRob2QudG9VcHBlckNhc2UoKVxuICAgIGNvbnN0IGhhc0JvZHkgPVxuICAgICAgcmVxLmJvZHkubGVuZ3RoID4gMCAmJiBtZXRob2RVcHBlciAhPT0gJ0dFVCcgJiYgbWV0aG9kVXBwZXIgIT09ICdIRUFEJ1xuICAgIGNvbnN0IHJlcyA9IGF3YWl0IGRvRmV0Y2gocmVxLnVybCwge1xuICAgICAgbWV0aG9kOiByZXEubWV0aG9kLFxuICAgICAgaGVhZGVycyxcbiAgICAgIGJvZHk6IGhhc0JvZHkgPyAocmVxLmJvZHkgYXMgdW5rbm93biBhcyBCb2R5SW5pdCkgOiB1bmRlZmluZWQsXG4gICAgICBzaWduYWw6IGNvbnRyb2xsZXIuc2lnbmFsLFxuICAgIH0pXG4gICAgY29uc3QgYm9keUJ1ZiA9IGF3YWl0IHJlcy5hcnJheUJ1ZmZlcigpXG4gICAgY29uc3QgcmVzcEhlYWRlcnM6IFtzdHJpbmcsIFVpbnQ4QXJyYXldW10gPSBbXVxuICAgIHJlcy5oZWFkZXJzLmZvckVhY2goKHZhbHVlLCBuYW1lKSA9PiB7XG4gICAgICByZXNwSGVhZGVycy5wdXNoKFtuYW1lLCBuZXcgVGV4dEVuY29kZXIoKS5lbmNvZGUodmFsdWUpXSlcbiAgICB9KVxuICAgIHJldHVybiB7XG4gICAgICBzdGF0dXM6IHJlcy5zdGF0dXMsXG4gICAgICBoZWFkZXJzOiByZXNwSGVhZGVycyxcbiAgICAgIGJvZHk6IG5ldyBVaW50OEFycmF5KGJvZHlCdWYpLFxuICAgIH1cbiAgfSBmaW5hbGx5IHtcbiAgICBpZiAodGltZW91dEhhbmRsZSAhPT0gdW5kZWZpbmVkKSBjbGVhclRpbWVvdXQodGltZW91dEhhbmRsZSlcbiAgfVxufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gd2FzbW9zOmhvc3Qvd2Vic29ja2V0IOKAlCBzeW5jaHJvbm91cyBXZWJTb2NrZXQgY2xpZW50IChMYXllciAxKS5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vL1xuLy8gTGF5ZXItMSBwcmltaXRpdmUgcGVyIEFEUi0wMDA3LiBhZGFwdGVyLXdhc20tY20ncyBMYXllci0yXG4vLyBgV2Vic29ja2V0R3Vlc3RgIGNhbGxzIGluIGhlcmUgc28gdGhlIGNhcGFiaWxpdHkncyBmcmFtZSBmcmFtaW5nICtcbi8vIGNsb3NlLWhhbmRzaGFrZSBsb2dpYyBsaXZlcyBpbiB3YXNtOyB0aGlzIGZpbGUgb25seSBvd25zIHRoZSBzeW5jXG4vLyBKU+KGkldlYlNvY2tldCBlZGdlLlxuLy9cbi8vIFNhbWUgc3luYy1jcm9zc2luZyBwcm9ibGVtIGFzIEhUVFA6IGBXZWJTb2NrZXRgIGlzIHB1c2gtZHJpdmVuIGFuZFxuLy8gYXN5bmMgZXZlcnl3aGVyZSBpdCBleGlzdHMgb24gSlMuIEJyaWRnaW5nIHN5bmNocm9ub3VzbHkgaW4gSlMgbmVlZHNcbi8vIHRoZSBzYW1lIGBBdG9taWNzLndhaXRgIG9uIFNoYXJlZEFycmF5QnVmZmVyIHRyaWNrIEhUVFAgdXNlcyDigJRcbi8vIGltcGxlbWVudGVkIGluIHRoZSBTQUIgdHJhbnNwb3J0cyAoYC4vbm9kZWAsIGAuL2Jyb3dzZXJgKSBhcyBvbmVcbi8vIFNBQiBwZXIgY2FsbCwgd2l0aCBwZXItY29ubmVjdGlvbiBmcmFtZSBxdWV1ZXMgaW4gdGhlIGFzeW5jLXNpZGVcbi8vIGRyaXZlci4gSlNQSSB0cmFuc3BvcnQgKGAuL2pzcGlgKSBvZmZlcnMgYW4gYWx0ZXJuYXRpdmUgb24gcnVudGltZXNcbi8vIHdpdGggYFdlYkFzc2VtYmx5LlN1c3BlbmRpbmdgICh3b3JrZXJkLCBOb2RlIDIyKywgQ2hyb21lIDEyOCspLlxuLy9cbi8vIFNlbnRpbmVsIHBocmFzZXMgdGhlIGFkYXB0ZXIgY2xhc3NpZmllcyBhcyB1bnN1cHBvcnRlZDpcbi8vIGBTaGFyZWRBcnJheUJ1ZmZlcmAsIGB1bnN1cHBvcnRlZGAsIGB3ZWJzb2NrZXRgLCBgY2Fubm90IGJsb2NrYC5cblxuLyoqXG4gKiBDbGFzcyBzaGFwZSB0aGUgV3NDb25uZWN0aW9uIHJlc291cmNlIHRha2VzIG9uIHRoZSBzeW5jIHNpZGUuXG4gKiBEdWNrLXR5cGVkIGhlcmUg4oCUIHRoZSB0cmFuc3BvcnRzJyBpbnN0YWxsZWQgaW1wbGVtZW50YXRpb25zIHNhdGlzZnlcbiAqIGEgc3VwZXJzZXQuIEtlcHQgYXMgYW4gYHVua25vd25gLXBhcmFtZXRlciBzaGFwZSBzbyB0aGlzIG1vZHVsZVxuICogZG9lc24ndCBoYXZlIHRvIGRlcGVuZCBvbiBgd2Vic29ja2V0LXByb3RvY29sLnRzYCAod2hpY2ggdGhlIFNBQlxuICogdHJhbnNwb3J0cyBvd24pLlxuICovXG5leHBvcnQgaW50ZXJmYWNlIEhvc3RXZWJzb2NrZXRDb25uZWN0aW9uQ2xzIHtcbiAgb3BlbihcbiAgICB1cmw6IHN0cmluZyxcbiAgICBzdWJwcm90b2NvbHM/OiByZWFkb25seSBzdHJpbmdbXSxcbiAgICBoZWFkZXJzPzogUmVhZG9ubHlBcnJheTxyZWFkb25seSBbc3RyaW5nLCBVaW50OEFycmF5XT4sXG4gICk6IHVua25vd25cbn1cblxuY2xhc3MgVW5zdXBwb3J0ZWRXZWJzb2NrZXRDb25uZWN0aW9uIHtcbiAgc3RhdGljIG9wZW4oX3VybDogc3RyaW5nKTogbmV2ZXIge1xuICAgIHRocm93IG5ldyBFcnJvcihcbiAgICAgICd3YXNtb3M6aG9zdC93ZWJzb2NrZXQ6IHN5bmMgV2ViU29ja2V0IHVuc3VwcG9ydGVkIGhlcmUg4oCUIHRoZSB3YXNt4oaSSlMgYm91bmRhcnkgaXMgc3luYyAnICtcbiAgICAgICAgJ2J1dCBgV2ViU29ja2V0YCBpcyBhc3luYywgc28gYnJpZGdpbmcgcmVxdWlyZXMgYSBTaGFyZWRBcnJheUJ1ZmZlciArICcgK1xuICAgICAgICAnd29ya2VyLXByb3h5IHBpcGVsaW5lLiBPbiBOb2RlLCBvcHQgaW50byB0aGUgcmVhbCBpbXBsIGZyb20gYSB3b3JrZXIgJyArXG4gICAgICAgIFwidmlhIGBlbmFibGVXZWJzb2NrZXRGb3JOb2RlV29ya2VyKClgIGluIGBAdGVnbWVudHVtL3dhc21vcy1ob3N0LWpzL25vZGVgIFwiICtcbiAgICAgICAgJyhhbmQgaW5zdGFsbCBgcnVuV2Vic29ja2V0Tm9kZU1haW5IYW5kbGVyKHdvcmtlcilgIG9uIHRoZSBwYXJlbnQpLiAnICtcbiAgICAgICAgJ0luIGNyb3NzLW9yaWdpbi1pc29sYXRlZCBicm93c2Vycywgb3B0IGluIHZpYSAnICtcbiAgICAgICAgXCJgZW5hYmxlV2Vic29ja2V0Rm9yQnJvd3NlcldvcmtlcigpYCAvIGBydW5XZWJzb2NrZXRCcm93c2VyV29ya2VyKClgIFwiICtcbiAgICAgICAgJ2luIGBAdGVnbWVudHVtL3dhc21vcy1ob3N0LWpzL2Jyb3dzZXJgLiBPbiBDbG91ZGZsYXJlIFdvcmtlcnMgb3IgYW55ICcgK1xuICAgICAgICAnSlNQSS1jYXBhYmxlIHJ1bnRpbWUsIHVzZSBgZW5hYmxlV2Vic29ja2V0Rm9ySnNwaSgpYCBpbiAnICtcbiAgICAgICAgJ2BAdGVnbWVudHVtL3dhc21vcy1ob3N0LWpzL2pzcGlgLicsXG4gICAgKVxuICB9XG59XG5cbmxldCBfd2Vic29ja2V0Q29ubmVjdGlvbkNsczogSG9zdFdlYnNvY2tldENvbm5lY3Rpb25DbHMgPVxuICBVbnN1cHBvcnRlZFdlYnNvY2tldENvbm5lY3Rpb25cblxuLyoqXG4gKiBSZXBsYWNlIHRoZSBgd2FzbW9zOmhvc3Qvd2Vic29ja2V0YCBDb25uZWN0aW9uIGNsYXNzLiBDYWxsZWQgYnlcbiAqIHJ1bnRpbWUtc3BlY2lmaWMgdHJhbnNwb3J0IG1vZHVsZXMg4oCUIGBlbmFibGVXZWJzb2NrZXRGb3JOb2RlV29ya2VyKClgXG4gKiBpbiBgLi9ub2RlYCwgYGVuYWJsZVdlYnNvY2tldEZvckJyb3dzZXJXb3JrZXIoKWAgaW4gYC4vYnJvd3NlcmAuXG4gKiBDYWxsZXJzIHdobyBieXBhc3MgdGhvc2UgaGVscGVycyBhbmQgc3dhcCBkaXJlY3RseSBhcmUgZnVsbHlcbiAqIHJlc3BvbnNpYmxlIGZvciB0aGUgc3luYy1yZXR1cm4gY29udHJhY3QuXG4gKlxuICogSWRlbXBvdGVudCDigJQgdGhlIGxhc3QgY2FsbCB3aW5zLiBQYXNzIGB1bmRlZmluZWRgIHRvIHJlc2V0IHRvIHRoZVxuICogXCJ1bnN1cHBvcnRlZFwiIHN0dWIuXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBzZXRXZWJzb2NrZXRDb25uZWN0aW9uQ2xzKFxuICBjbHM6IEhvc3RXZWJzb2NrZXRDb25uZWN0aW9uQ2xzIHwgdW5kZWZpbmVkLFxuKTogdm9pZCB7XG4gIF93ZWJzb2NrZXRDb25uZWN0aW9uQ2xzID0gY2xzID8/IFVuc3VwcG9ydGVkV2Vic29ja2V0Q29ubmVjdGlvblxufVxuXG5leHBvcnQgZnVuY3Rpb24gbWFrZVdlYnNvY2tldEltcG9ydHMoXG4gIG9wdGlvbnM6IE1ha2VIb3N0SnNJbXBvcnRzT3B0aW9ucyA9IHt9LFxuKTogUmVjb3JkPHN0cmluZywgdW5rbm93bj4ge1xuICBjb25zdCBqc3BpV3MgPSBvcHRpb25zLmpzcGlXZWJzb2NrZXRcbiAgaWYgKGpzcGlXcykge1xuICAgIGNvbnN0IG9wZW4gPSB0eXBlb2YganNwaVdzID09PSAnZnVuY3Rpb24nID8ganNwaVdzIDogZGVmYXVsdEpzcGlXZWJzb2NrZXRPcGVuXG4gICAgLy8gSlNQSSBzaGFwZTogYWRhcHRlci13YXNtLWNtJ3MgTGF5ZXItMiBpbXBsIChvciB0aGUgZnV0dXJlXG4gICAgLy8gd2l0LWpzLWJpbmRnZW4gY29uc3VtZXIgYmFnKSBleHBlY3RzIGFuIGFzeW5jIGBvcGVuYCBhdCB0aGVcbiAgICAvLyB0b3Agb2YgdGhlIGludGVyZmFjZSBiYWcuIFNlbmQvcmVjdi9jbG9zZSBsaXZlIG9uIHRoZSByZXR1cm5lZFxuICAgIC8vIEpzcGlDb25uZWN0aW9uIHZhbHVlIGFuZCBhcmUgY29uc3VtZWQgdmlhIHRoZSByZXNvdXJjZS1yZXR1cm5cbiAgICAvLyBjb252ZW50aW9uIHdpdC1qcy1iaW5kZ2VuIGVtaXRzIOKAlCBubyBzZXBhcmF0ZSBiYWcgZW50cnkgbmVlZGVkLlxuICAgIHJldHVybiB7IG9wZW4sICdjb25uZWN0aW9uLm9wZW4nOiBvcGVuIH1cbiAgfVxuICAvLyBTQUIgc2hhcGU6IGV4cG9zZSB0aGUgQ29ubmVjdGlvbiBjbGFzcyBqY28gcmVzb2x2ZXMgdGhlXG4gIC8vIGByZXNvdXJjZSBjb25uZWN0aW9uYCByZWZlcmVuY2UgYWdhaW5zdC4gV3JhcHBlZCBpbiBhIGdldHRlciBzb1xuICAvLyBgX3dlYnNvY2tldENvbm5lY3Rpb25DbHNgIGlzIHJlYWQgZnJlc2ggb24gZWFjaCBjYWxsIHJhdGhlciB0aGFuXG4gIC8vIHNuYXBzaG90dGVkIGF0IGJ1bmRsZS1idWlsZCB0aW1lIChtYXRjaGVzIF9odHRwRmV0Y2hJbXBsKS5cbiAgcmV0dXJuIHtcbiAgICBnZXQgQ29ubmVjdGlvbigpOiBIb3N0V2Vic29ja2V0Q29ubmVjdGlvbkNscyB7XG4gICAgICByZXR1cm4gX3dlYnNvY2tldENvbm5lY3Rpb25DbHNcbiAgICB9LFxuICAgIC8vIEFsc28gZXhwb3NlIGFuIGBvcGVuYCBhbGlhcyDigJQgc29tZSB3aXQtYmluZGdlbiBzaGFwZXMgZW1pdCB0aGVcbiAgICAvLyBzdGF0aWMgYXMgYSB0b3AtbGV2ZWwgZnVuY3Rpb24gcmF0aGVyIHRoYW4gYSBjbGFzcyBtZW1iZXIuXG4gICAgb3BlbjogKFxuICAgICAgdXJsOiBzdHJpbmcsXG4gICAgICBzdWJwcm90b2NvbHM/OiByZWFkb25seSBzdHJpbmdbXSxcbiAgICAgIGhlYWRlcnM/OiBSZWFkb25seUFycmF5PHJlYWRvbmx5IFtzdHJpbmcsIFVpbnQ4QXJyYXldPixcbiAgICApID0+IF93ZWJzb2NrZXRDb25uZWN0aW9uQ2xzLm9wZW4odXJsLCBzdWJwcm90b2NvbHMsIGhlYWRlcnMpLFxuICB9XG59XG5cbi8qKlxuICogTWluaW1hbCBkZWZhdWx0IEpTUEkgYG9wZW5gIOKAlCB3cmFwcyBgZ2xvYmFsVGhpcy5XZWJTb2NrZXRgIGFuZFxuICogcmV0dXJucyBhIFByb21pc2U8SnNwaUNvbm5lY3Rpb24+LiBDYWxsZXJzIHdhbnRpbmcgcmVqZWN0T3BlbiAvIGFcbiAqIGN1c3RvbSBjdG9yIHNob3VsZCB1c2UgYGVuYWJsZVdlYnNvY2tldEZvckpzcGkoKWAgZnJvbSBgLi9qc3BpYC5cbiAqL1xuYXN5bmMgZnVuY3Rpb24gZGVmYXVsdEpzcGlXZWJzb2NrZXRPcGVuKFxuICB1cmw6IHN0cmluZyxcbiAgc3VicHJvdG9jb2xzPzogcmVhZG9ubHkgc3RyaW5nW10sXG4pOiBQcm9taXNlPHVua25vd24+IHtcbiAgY29uc3QgQ3RvciA9IChnbG9iYWxUaGlzIGFzIHVua25vd24gYXMgeyBXZWJTb2NrZXQ/OiB1bmtub3duIH0pLldlYlNvY2tldCBhc1xuICAgIHwgKG5ldyAoXG4gICAgICAgIHVybDogc3RyaW5nLFxuICAgICAgICBwcm90b2NvbHM/OiBzdHJpbmcgfCByZWFkb25seSBzdHJpbmdbXSxcbiAgICAgICkgPT4gdW5rbm93bilcbiAgICB8IHVuZGVmaW5lZFxuICBpZiAodHlwZW9mIEN0b3IgIT09ICdmdW5jdGlvbicpIHtcbiAgICB0aHJvdyBuZXcgRXJyb3IoXG4gICAgICAnd2FzbW9zOmhvc3Qvd2Vic29ja2V0OiBKU1BJIGRlZmF1bHQgb3BlbiByZXF1aXJlcyBnbG9iYWxUaGlzLldlYlNvY2tldDsgJyArXG4gICAgICAgIFwicGFzcyBvcHRpb25zLldlYlNvY2tldCB0byBgZW5hYmxlV2Vic29ja2V0Rm9ySnNwaSgpYCBpZiB0aGUgcnVudGltZSBsYWNrcyBvbmUuXCIsXG4gICAgKVxuICB9XG4gIGNvbnN0IHdzID0gbmV3IEN0b3IoXG4gICAgdXJsLFxuICAgIHN1YnByb3RvY29scyAmJiBzdWJwcm90b2NvbHMubGVuZ3RoID4gMCA/IFsuLi5zdWJwcm90b2NvbHNdIDogdW5kZWZpbmVkLFxuICApIGFzIHtcbiAgICBiaW5hcnlUeXBlPzogc3RyaW5nXG4gICAgYWRkRXZlbnRMaXN0ZW5lcjogKHQ6IHN0cmluZywgZjogKGV2OiB1bmtub3duKSA9PiB2b2lkKSA9PiB2b2lkXG4gICAgcmVtb3ZlRXZlbnRMaXN0ZW5lcjogKHQ6IHN0cmluZywgZjogKGV2OiB1bmtub3duKSA9PiB2b2lkKSA9PiB2b2lkXG4gICAgc2VuZDogKGQ6IHVua25vd24pID0+IHZvaWRcbiAgICBjbG9zZTogKGNvZGU/OiBudW1iZXIsIHJlYXNvbj86IHN0cmluZykgPT4gdm9pZFxuICB9XG4gIHRyeSB7XG4gICAgd3MuYmluYXJ5VHlwZSA9ICdhcnJheWJ1ZmZlcidcbiAgfSBjYXRjaCB7XG4gICAgLyogaWdub3JlICovXG4gIH1cbiAgYXdhaXQgbmV3IFByb21pc2U8dm9pZD4oKHJlcywgcmVqKSA9PiB7XG4gICAgY29uc3Qgb25PcGVuID0gKCk6IHZvaWQgPT4ge1xuICAgICAgd3MucmVtb3ZlRXZlbnRMaXN0ZW5lcignb3BlbicsIG9uT3BlbilcbiAgICAgIHdzLnJlbW92ZUV2ZW50TGlzdGVuZXIoJ2Vycm9yJywgb25FcnJvcilcbiAgICAgIHJlcygpXG4gICAgfVxuICAgIGNvbnN0IG9uRXJyb3IgPSAoZXY6IHVua25vd24pOiB2b2lkID0+IHtcbiAgICAgIHdzLnJlbW92ZUV2ZW50TGlzdGVuZXIoJ29wZW4nLCBvbk9wZW4pXG4gICAgICB3cy5yZW1vdmVFdmVudExpc3RlbmVyKCdlcnJvcicsIG9uRXJyb3IpXG4gICAgICByZWooXG4gICAgICAgIG5ldyBFcnJvcihcbiAgICAgICAgICBgd2FzbW9zOmhvc3Qvd2Vic29ja2V0OiBuZXR3b3JrIGVycm9yOiAke1xuICAgICAgICAgICAgZXYgaW5zdGFuY2VvZiBFcnJvciA/IGV2Lm1lc3NhZ2UgOiBTdHJpbmcoZXYpXG4gICAgICAgICAgfWAsXG4gICAgICAgICksXG4gICAgICApXG4gICAgfVxuICAgIHdzLmFkZEV2ZW50TGlzdGVuZXIoJ29wZW4nLCBvbk9wZW4pXG4gICAgd3MuYWRkRXZlbnRMaXN0ZW5lcignZXJyb3InLCBvbkVycm9yKVxuICB9KVxuICAvLyBSZXR1cm4gYSBtaW5pbWFsIEpzcGlDb25uZWN0aW9uIHN1cmZhY2Ug4oCUIHRoZSBzYW1lIHNoYXBlIGFzXG4gIC8vIHdlYnNvY2tldC1qc3BpLnRzIHByb2R1Y2VzLCBidXQgd2l0aG91dCB0aGUgcGVyLWNvbm5lY3Rpb24gc3RhdGVcbiAgLy8gbWFjaGluZSAodGhlIGRlZmF1bHQgaXMgaW50ZW50aW9uYWxseSBiYXJlOyB1c2VycyB3YW50aW5nIHF1ZXVlXG4gIC8vIHNlbWFudGljcyByZWFjaCBmb3IgYGVuYWJsZVdlYnNvY2tldEZvckpzcGkoKWApLlxuICByZXR1cm4ge1xuICAgIHNlbmQ6IGFzeW5jIChmcmFtZTogeyB0YWc6ICd0ZXh0JyB8ICdiaW5hcnknOyB2YWw6IHN0cmluZyB8IFVpbnQ4QXJyYXkgfSkgPT4ge1xuICAgICAgd3Muc2VuZChmcmFtZS52YWwgYXMgc3RyaW5nIHwgVWludDhBcnJheSlcbiAgICB9LFxuICAgIHJlY3Y6ICgpID0+XG4gICAgICBuZXcgUHJvbWlzZSgocmVzLCByZWopID0+IHtcbiAgICAgICAgY29uc3Qgb25Nc2cgPSAoZXY6IHVua25vd24pOiB2b2lkID0+IHtcbiAgICAgICAgICBjb25zdCBkYXRhID1cbiAgICAgICAgICAgIHR5cGVvZiBldiA9PT0gJ29iamVjdCcgJiYgZXYgIT09IG51bGwgJiYgJ2RhdGEnIGluIChldiBhcyBvYmplY3QpXG4gICAgICAgICAgICAgID8gKGV2IGFzIHsgZGF0YTogdW5rbm93biB9KS5kYXRhXG4gICAgICAgICAgICAgIDogZXZcbiAgICAgICAgICB3cy5yZW1vdmVFdmVudExpc3RlbmVyKCdtZXNzYWdlJywgb25Nc2cpXG4gICAgICAgICAgd3MucmVtb3ZlRXZlbnRMaXN0ZW5lcignY2xvc2UnLCBvbkNsb3NlKVxuICAgICAgICAgIHdzLnJlbW92ZUV2ZW50TGlzdGVuZXIoJ2Vycm9yJywgb25FcnIpXG4gICAgICAgICAgaWYgKHR5cGVvZiBkYXRhID09PSAnc3RyaW5nJykgcmVzKHsgdGFnOiAndGV4dCcsIHZhbDogZGF0YSB9KVxuICAgICAgICAgIGVsc2UgaWYgKGRhdGEgaW5zdGFuY2VvZiBVaW50OEFycmF5KSByZXMoeyB0YWc6ICdiaW5hcnknLCB2YWw6IGRhdGEgfSlcbiAgICAgICAgICBlbHNlIGlmIChkYXRhIGluc3RhbmNlb2YgQXJyYXlCdWZmZXIpXG4gICAgICAgICAgICByZXMoeyB0YWc6ICdiaW5hcnknLCB2YWw6IG5ldyBVaW50OEFycmF5KGRhdGEpIH0pXG4gICAgICAgICAgZWxzZSByZWoobmV3IEVycm9yKCd3YXNtb3M6aG9zdC93ZWJzb2NrZXQ6IHVuc3VwcG9ydGVkIG1lc3NhZ2Ugc2hhcGUnKSlcbiAgICAgICAgfVxuICAgICAgICBjb25zdCBvbkNsb3NlID0gKCk6IHZvaWQgPT4ge1xuICAgICAgICAgIHdzLnJlbW92ZUV2ZW50TGlzdGVuZXIoJ21lc3NhZ2UnLCBvbk1zZylcbiAgICAgICAgICB3cy5yZW1vdmVFdmVudExpc3RlbmVyKCdjbG9zZScsIG9uQ2xvc2UpXG4gICAgICAgICAgd3MucmVtb3ZlRXZlbnRMaXN0ZW5lcignZXJyb3InLCBvbkVycilcbiAgICAgICAgICByZWoobmV3IEVycm9yKCd3YXNtb3M6aG9zdC93ZWJzb2NrZXQ6IGNvbm5lY3Rpb24gY2xvc2VkJykpXG4gICAgICAgIH1cbiAgICAgICAgY29uc3Qgb25FcnIgPSAoZXY6IHVua25vd24pOiB2b2lkID0+IHtcbiAgICAgICAgICB3cy5yZW1vdmVFdmVudExpc3RlbmVyKCdtZXNzYWdlJywgb25Nc2cpXG4gICAgICAgICAgd3MucmVtb3ZlRXZlbnRMaXN0ZW5lcignY2xvc2UnLCBvbkNsb3NlKVxuICAgICAgICAgIHdzLnJlbW92ZUV2ZW50TGlzdGVuZXIoJ2Vycm9yJywgb25FcnIpXG4gICAgICAgICAgcmVqKFxuICAgICAgICAgICAgbmV3IEVycm9yKFxuICAgICAgICAgICAgICBgd2FzbW9zOmhvc3Qvd2Vic29ja2V0OiBuZXR3b3JrIGVycm9yOiAke1xuICAgICAgICAgICAgICAgIGV2IGluc3RhbmNlb2YgRXJyb3IgPyBldi5tZXNzYWdlIDogU3RyaW5nKGV2KVxuICAgICAgICAgICAgICB9YCxcbiAgICAgICAgICAgICksXG4gICAgICAgICAgKVxuICAgICAgICB9XG4gICAgICAgIHdzLmFkZEV2ZW50TGlzdGVuZXIoJ21lc3NhZ2UnLCBvbk1zZylcbiAgICAgICAgd3MuYWRkRXZlbnRMaXN0ZW5lcignY2xvc2UnLCBvbkNsb3NlKVxuICAgICAgICB3cy5hZGRFdmVudExpc3RlbmVyKCdlcnJvcicsIG9uRXJyKVxuICAgICAgfSksXG4gICAgY2xvc2U6IGFzeW5jIChjb2RlPzogbnVtYmVyLCByZWFzb24/OiBzdHJpbmcpID0+IHtcbiAgICAgIHdzLmNsb3NlKGNvZGUsIHJlYXNvbilcbiAgICB9LFxuICB9XG59XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyB3YXNtb3M6aG9zdC9rdiDigJQgTGF5ZXItMSBLViBwcmltaXRpdmUgKGluLW1lbW9yeSByZWZlcmVuY2UgaW1wbCkuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy9cbi8vIExheWVyLTEgcHJpbWl0aXZlIHBlciBBRFItMDAwNC4gRXZlcnkgSlMgaG9zdCBwcm92aWRlcyB0aGlzXG4vLyBpbnRlcmZhY2UgdW5pZm9ybWx5OyBhZGFwdGVyLXdhc20tY20ncyBMYXllci0yIGNvbnRpbnVpdHktS1Zcbi8vIHByb2ZpbGUgY2FsbHMgaW4gaGVyZSBhcyBpdHMgdW5kZXJseWluZyBzdG9yZS4gVW5saWtlIGh0dHAgL1xuLy8gd2Vic29ja2V0IHRoZSBpbnRlcmZhY2UgaXMgcHVyZWx5IHN5bmMgKGluLW1lbW9yeSBNYXA8PiDigJQgbm9cbi8vIEkvTyksIHNvIHRoZXJlIGlzIG5vIFNBQiAvIEpTUEkgdHJhbnNwb3J0IHNwbGl0OyB0aGUgc2FtZVxuLy8gaW1wbGVtZW50YXRpb24gd29ya3MgdmVyYmF0aW0gb24gZXZlcnkgcnVudGltZS5cbi8vXG4vLyBBIG1vZHVsZS1sZXZlbCBzbG90IGhvbGRzIHRoZSBhY3RpdmUgYEt2UHJvdG9jb2xgIOKAlCBtaXJyb3JzIHRoZVxuLy8gYF9odHRwRmV0Y2hJbXBsYCBwYXR0ZXJuIHNvIGNhbGxlcnMgY2FuIHN3YXAgaW4gYW4gYWx0ZXJuYXRlXG4vLyBiYWNrZW5kIChkdXJhYmxlLCByZW1vdGUsIGh5YnJpZCkgdmlhIGBzZXRIb3N0S3ZQcm90b2NvbGAgd2l0aG91dFxuLy8gcmVidWlsZGluZyB0aGUgb3V0ZXIgaW1wb3J0cyBidW5kbGUuIERlZmF1bHQgaXMgYSBmcmVzaCBpbi1tZW1vcnlcbi8vIGluc3RhbmNlIGVhZ2VybHkgY29uc3RydWN0ZWQgYXQgZmlyc3QtdXNlLlxuXG5sZXQgX2hvc3RLdlByb3RvY29sOiBLdlByb3RvY29sIHwgdW5kZWZpbmVkXG5cbi8qKlxuICogUmVwbGFjZSB0aGUgYHdhc21vczpob3N0L2t2YCBwcm90b2NvbCBpbXBsZW1lbnRhdGlvbi4gSWRlbXBvdGVudFxuICog4oCUIHRoZSBsYXN0IGNhbGwgd2lucy4gUGFzcyBgdW5kZWZpbmVkYCB0byByZXNldCB0byBhIGZyZXNoXG4gKiBpbi1tZW1vcnkgcmVmZXJlbmNlIGltcGxlbWVudGF0aW9uLlxuICpcbiAqIFRoZSBidW5kbGUgcmV0dXJuZWQgYnkgYG1ha2VIb3N0S3ZJbXBvcnRzKClgIHJlYWRzIHRoaXMgc2xvdFxuICogZnJlc2ggb24gZWFjaCBndWVzdCBjYWxsLCBtYXRjaGluZyB0aGUgYHNldEh0dHBGZXRjaEltcGxgIHBhdHRlcm4uXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBzZXRIb3N0S3ZQcm90b2NvbChwcm90b2NvbDogS3ZQcm90b2NvbCB8IHVuZGVmaW5lZCk6IHZvaWQge1xuICBfaG9zdEt2UHJvdG9jb2wgPSBwcm90b2NvbFxufVxuXG4vKiogQWNjZXNzIHRoZSBjdXJyZW50bHktaW5zdGFsbGVkIGB3YXNtb3M6aG9zdC9rdmAgcHJvdG9jb2wuIENvbnN0cnVjdHNcbiAqIGEgZnJlc2ggaW4tbWVtb3J5IGluc3RhbmNlIG9uIGZpcnN0IHVzZSBpZiBubyBzd2FwIGhhcyBvY2N1cnJlZC4gKi9cbmV4cG9ydCBmdW5jdGlvbiBnZXRIb3N0S3ZQcm90b2NvbCgpOiBLdlByb3RvY29sIHtcbiAgaWYgKF9ob3N0S3ZQcm90b2NvbCA9PT0gdW5kZWZpbmVkKSB7XG4gICAgX2hvc3RLdlByb3RvY29sID0gbmV3IEt2UHJvdG9jb2woKVxuICB9XG4gIHJldHVybiBfaG9zdEt2UHJvdG9jb2xcbn1cblxuLyoqXG4gKiBCdWlsZCB0aGUgYHdhc21vczpob3N0L2t2YCBpbXBvcnQgYnVuZGxlLiBSZWFkcyB0aGUgbW9kdWxlLWxldmVsXG4gKiBzbG90IGZyZXNoIG9uIGVhY2ggY2FsbCBzbyBhIHBvc3QtYnVuZGxlIGBzZXRIb3N0S3ZQcm90b2NvbGAgc3dhcFxuICogaXMgcGlja2VkIHVwIHdpdGhvdXQgcmVidWlsZGluZyB0aGUgb3V0ZXIgaW1wb3J0cy5cbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIG1ha2VIb3N0S3ZJbXBvcnRzKCk6IFJlY29yZDxzdHJpbmcsIHVua25vd24+IHtcbiAgLy8gR2V0dGVycyBvdmVyIHRoZSByYXcgYnVuZGxlIHNvIGVhY2ggZ3Vlc3QgY2FsbCByZS1yZWFkcyB0aGVcbiAgLy8gc2xvdCDigJQgbWF0Y2hlcyBob3cgYF93ZWJzb2NrZXRDb25uZWN0aW9uQ2xzYCBpcyBleHBvc2VkIGFib3ZlLlxuICByZXR1cm4ge1xuICAgICdjcmVhdGUtbmFtZXNwYWNlJzogKG5hbWVzcGFjZTogc3RyaW5nKSA9PlxuICAgICAgZ2V0SG9zdEt2UHJvdG9jb2woKS5jcmVhdGVOYW1lc3BhY2UobmFtZXNwYWNlKSxcbiAgICBnZXQ6IChcbiAgICAgIG5hbWVzcGFjZTogc3RyaW5nLFxuICAgICAga2V5OiBzdHJpbmcsXG4gICAgICBvcGVyYXRpb25JZDogc3RyaW5nLFxuICAgICAgaWRlbXBvdGVuY3lLZXk/OiBzdHJpbmcsXG4gICAgKSA9PiBnZXRIb3N0S3ZQcm90b2NvbCgpLmdldChuYW1lc3BhY2UsIGtleSwgb3BlcmF0aW9uSWQsIGlkZW1wb3RlbmN5S2V5KSxcbiAgICBwdXQ6IChcbiAgICAgIG5hbWVzcGFjZTogc3RyaW5nLFxuICAgICAga2V5OiBzdHJpbmcsXG4gICAgICB2YWx1ZTogVWludDhBcnJheSxcbiAgICAgIG9wZXJhdGlvbklkOiBzdHJpbmcsXG4gICAgICBpZGVtcG90ZW5jeUtleT86IHN0cmluZyxcbiAgICApID0+IGdldEhvc3RLdlByb3RvY29sKCkucHV0KG5hbWVzcGFjZSwga2V5LCB2YWx1ZSwgb3BlcmF0aW9uSWQsIGlkZW1wb3RlbmN5S2V5KSxcbiAgICBkZWxldGU6IChcbiAgICAgIG5hbWVzcGFjZTogc3RyaW5nLFxuICAgICAga2V5OiBzdHJpbmcsXG4gICAgICBvcGVyYXRpb25JZDogc3RyaW5nLFxuICAgICAgaWRlbXBvdGVuY3lLZXk/OiBzdHJpbmcsXG4gICAgKSA9PlxuICAgICAgZ2V0SG9zdEt2UHJvdG9jb2woKS5kZWxldGUobmFtZXNwYWNlLCBrZXksIG9wZXJhdGlvbklkLCBpZGVtcG90ZW5jeUtleSksXG4gICAgJ2xvb2t1cC1vcCc6IChvcGVyYXRpb25JZDogc3RyaW5nKSA9PlxuICAgICAgZ2V0SG9zdEt2UHJvdG9jb2woKS5sb29rdXBPcChvcGVyYXRpb25JZCksXG4gICAgJ3NuYXBzaG90LW5hbWVzcGFjZSc6IChuYW1lc3BhY2U6IHN0cmluZykgPT5cbiAgICAgIGdldEhvc3RLdlByb3RvY29sKCkuc25hcHNob3ROYW1lc3BhY2UobmFtZXNwYWNlKSxcbiAgICAncmVzdG9yZS1uYW1lc3BhY2UnOiAobmFtZXNwYWNlOiBzdHJpbmcsIHNuYXBzaG90OiBVaW50OEFycmF5KSA9PlxuICAgICAgZ2V0SG9zdEt2UHJvdG9jb2woKS5yZXN0b3JlTmFtZXNwYWNlKG5hbWVzcGFjZSwgc25hcHNob3QpLFxuICB9XG59XG5cbi8vIFJlLWV4cG9ydCB0aGUgbWFrZXIgdXNlZCBieSB0aGUgc2V0dGVyLWFnbm9zdGljIHBhdGggc28gY2FsbGVycyB3aG9cbi8vIHdhbnQgdG8gZWFnZXJseSBiaW5kIGEgc3BlY2lmaWMgS3ZQcm90b2NvbCBpbnRvIHRoZWlyIG93biBpbXBvcnRzXG4vLyBidW5kbGUgKGJ5cGFzc2luZyB0aGUgbW9kdWxlLWxldmVsIHNsb3QpIGNhbiBkbyBzby5cbmV4cG9ydCB7IF9tYWtlS3ZJbXBvcnRzRnJvbVByb3RvY29sIGFzIG1ha2VLdkltcG9ydHMgfVxuZXhwb3J0IHsgS3ZQcm90b2NvbCB9IGZyb20gJy4va3YtcHJvdG9jb2wuanMnXG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyB3YXNtb3M6Y29udGludWl0eS9zdWJzdHJhdGUg4oCUIHZlcmlmeS1hY3RpdmUgKyBlbWl0LWF1ZGl0LWV2ZW50LlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vXG4vLyBTdWJzdHJhdGUtZmFjaW5nIGNvbnRpbnVpdHkgaW50ZXJmYWNlLiBCYWNrZWQgYnkgYSBgRmVuY2VHdWFyZGBcbi8vIChmb3IgYHZlcmlmeS1hY3RpdmVgKSBhbmQgYW4gaW4tbWVtb3J5IGF1ZGl0IGFycmF5IChmb3Jcbi8vIGBlbWl0LWF1ZGl0LWV2ZW50YCkuIEJvdGggYXJlIGhlbGQgb24gYSBgU3Vic3RyYXRlUHJvdG9jb2xgXG4vLyBpbnN0YW5jZSB0aGUgY2FsbGVyIGluamVjdHMgdmlhIGBzZXRDb250aW51aXR5U3Vic3RyYXRlUHJvdG9jb2xgLlxuLy9cbi8vIFRoZSBkZWZhdWx0IHByb3RvY29sIGNvbnN0cnVjdHMgYSBGZW5jZUd1YXJkIGF0IHRoZSBjYWxsZXItXG4vLyB1bnNwZWNpZmllZCB6ZXJvIHdvcmtsb2FkLWlkIC8gemVybyBnZW5lcmF0aW9uLiBDb25zdW1lcnMgd2lyaW5nXG4vLyBhIHJlYWwgd29ya2xvYWQgTVVTVCByZXBsYWNlIGl0IHZpYSBgc2V0Q29udGludWl0eVN1YnN0cmF0ZVByb3RvY29sYFxuLy8gYmVmb3JlIGFueSBndWVzdCBjYWxsIOKAlCBvdGhlcndpc2UgdmVyaWZ5LWFjdGl2ZSByZXBvcnRzIHRoZSB3cm9uZ1xuLy8gZ2VuZXJhdGlvbiBhbmQgYW55IGhhbmRvZmYtdGltZSByZWNvbmNpbGlhdGlvbiB3b3VsZCBmYWlsLiBSYXRoZXJcbi8vIHRoYW4gaW5zdGFudGlhdGUgYSBkZWZhdWx0IHRoYXQgc2lsZW50bHkgcmV0dXJucyB3cm9uZyBkYXRhLCB0aGVcbi8vIGRlZmF1bHQgcHJvdG9jb2wgcmVwb3J0cyBldmVyeSB2ZXJpZnktYWN0aXZlIGFzIGFuIGludGVybmFsIGVycm9yXG4vLyBuYW1pbmcgdGhlIG1pc3Npbmcgc2V0dXAgc3RlcC5cblxubGV0IF9jb250aW51aXR5U3Vic3RyYXRlUHJvdG9jb2w6IFN1YnN0cmF0ZVByb3RvY29sIHwgdW5kZWZpbmVkXG5cbi8qKlxuICogUmVwbGFjZSB0aGUgYHdhc21vczpjb250aW51aXR5L3N1YnN0cmF0ZWAgcHJvdG9jb2wgaW1wbGVtZW50YXRpb24uXG4gKiBJZGVtcG90ZW50IOKAlCB0aGUgbGFzdCBjYWxsIHdpbnMuIFBhc3MgYHVuZGVmaW5lZGAgdG8gcmVzZXQgdG8gdGhlXG4gKiBcIm5vdCBjb25maWd1cmVkXCIgZGVmYXVsdCAod2hvc2UgdmVyaWZ5LWFjdGl2ZSBhbHdheXMgZXJyb3JzKS5cbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIHNldENvbnRpbnVpdHlTdWJzdHJhdGVQcm90b2NvbChcbiAgcHJvdG9jb2w6IFN1YnN0cmF0ZVByb3RvY29sIHwgdW5kZWZpbmVkLFxuKTogdm9pZCB7XG4gIF9jb250aW51aXR5U3Vic3RyYXRlUHJvdG9jb2wgPSBwcm90b2NvbFxufVxuXG4vKipcbiAqIEFjY2VzcyB0aGUgY3VycmVudGx5LWluc3RhbGxlZCBjb250aW51aXR5IHN1YnN0cmF0ZSBwcm90b2NvbC5cbiAqIENvbnN0cnVjdHMgYSBcIm5vdCBjb25maWd1cmVkXCIgcGxhY2Vob2xkZXIgb24gZmlyc3QgdXNlIGlmIG5vXG4gKiBjYWxsZXItc3VwcGxpZWQgcHJvdG9jb2wgaGFzIGJlZW4gaW5zdGFsbGVkIOKAlCBldmVyeSBtZXRob2Qgb25cbiAqIHRoZSBwbGFjZWhvbGRlciBzdXJmYWNlcyBgY29udGludWl0eS1lcnJvcjo6aW50ZXJuYWxgIG5hbWluZyB0aGVcbiAqIG1pc3Npbmcgc2V0dXAgc3RlcCwgc28gYSBtaXNjb25maWd1cmVkIGd1ZXN0IGZhaWxzIGxvdWRseSByYXRoZXJcbiAqIHRoYW4gc2lsZW50bHkgc2VlaW5nIHdyb25nIGdlbmVyYXRpb25zLlxuICovXG5leHBvcnQgZnVuY3Rpb24gZ2V0Q29udGludWl0eVN1YnN0cmF0ZVByb3RvY29sKCk6IFN1YnN0cmF0ZVByb3RvY29sIHtcbiAgaWYgKF9jb250aW51aXR5U3Vic3RyYXRlUHJvdG9jb2wgPT09IHVuZGVmaW5lZCkge1xuICAgIF9jb250aW51aXR5U3Vic3RyYXRlUHJvdG9jb2wgPSBuZXcgU3Vic3RyYXRlUHJvdG9jb2woe1xuICAgICAgZmVuY2U6IG5ldyBGZW5jZUd1YXJkKFxuICAgICAgICBfcGxhY2Vob2xkZXJXb3JrbG9hZElkKCksXG4gICAgICAgIF9wbGFjZWhvbGRlckdlbmVyYXRpb24oKSxcbiAgICAgICksXG4gICAgfSlcbiAgfVxuICByZXR1cm4gX2NvbnRpbnVpdHlTdWJzdHJhdGVQcm90b2NvbFxufVxuXG5mdW5jdGlvbiBfcGxhY2Vob2xkZXJXb3JrbG9hZElkKCk6IFdvcmtsb2FkSWQge1xuICAvLyBBbGwtemVybyBpZCDigJQgdmlzaWJseSBhIHBsYWNlaG9sZGVyIGluIGFuIGF1ZGl0IGxvZzsgYWxzbyBsZXRzXG4gIC8vIGEgY2FsbGVyIGFzc2VydC1lcSBhZ2FpbnN0IGl0IGluIHRlc3RzIHdoZW4gdGhleSBESUROJ1QgaW50ZW5kXG4gIC8vIHRvIGNvbmZpZ3VyZSBhIHJlYWwgd29ya2xvYWQuXG4gIHJldHVybiB7IGhpZ2g6IDBuLCBsb3c6IDBuIH1cbn1cblxuZnVuY3Rpb24gX3BsYWNlaG9sZGVyR2VuZXJhdGlvbigpOiBHZW5lcmF0aW9uIHtcbiAgcmV0dXJuIHsgdmFsdWU6IDBuIH1cbn1cblxuLyoqXG4gKiBCdWlsZCB0aGUgYHdhc21vczpjb250aW51aXR5L3N1YnN0cmF0ZWAgaW1wb3J0IGJ1bmRsZS4gUmVhZHMgdGhlXG4gKiBtb2R1bGUtbGV2ZWwgc2xvdCBmcmVzaCBvbiBlYWNoIGNhbGwgc28gYSBwb3N0LWJ1bmRsZVxuICogYHNldENvbnRpbnVpdHlTdWJzdHJhdGVQcm90b2NvbGAgc3dhcCBpcyBwaWNrZWQgdXAgd2l0aG91dFxuICogcmVidWlsZGluZyB0aGUgb3V0ZXIgaW1wb3J0cy5cbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIG1ha2VDb250aW51aXR5U3Vic3RyYXRlSW1wb3J0cygpOiBSZWNvcmQ8c3RyaW5nLCB1bmtub3duPiB7XG4gIHJldHVybiB7XG4gICAgJ2VtaXQtYXVkaXQtZXZlbnQnOiAoZXZlbnQ6IHVua25vd24pID0+XG4gICAgICAvLyBDYXN0OiB0aGUgZ3Vlc3QgaGFuZHMgdXMgdGhlIFdJVCB2YXJpYW50IHNoYXBlIHdoaWNoIG1hdGNoZXNcbiAgICAgIC8vIENvbnRpbnVpdHlFdmVudCBieSBjb25zdHJ1Y3Rpb247IGFkYXB0ZXItd2FzbS1jbSdzIExheWVyLTIgaXNcbiAgICAgIC8vIHJlc3BvbnNpYmxlIGZvciB0aGUgd2lyZS1zaWRlIHNoYXBlLlxuICAgICAgZ2V0Q29udGludWl0eVN1YnN0cmF0ZVByb3RvY29sKCkuZW1pdEF1ZGl0RXZlbnQoXG4gICAgICAgIGV2ZW50IGFzIFBhcmFtZXRlcnM8U3Vic3RyYXRlUHJvdG9jb2xbJ2VtaXRBdWRpdEV2ZW50J10+WzBdLFxuICAgICAgKSxcbiAgICAndmVyaWZ5LWFjdGl2ZSc6ICgpID0+IGdldENvbnRpbnVpdHlTdWJzdHJhdGVQcm90b2NvbCgpLnZlcmlmeUFjdGl2ZSgpLFxuICB9XG59XG5cbi8vIFJlLWV4cG9ydCB0aGUgbWFrZXIgdXNlZCBieSB0aGUgc2V0dGVyLWFnbm9zdGljIHBhdGguXG5leHBvcnQgeyBfbWFrZVN1YnN0cmF0ZUltcG9ydHNGcm9tUHJvdG9jb2wgYXMgbWFrZVN1YnN0cmF0ZUltcG9ydHMgfVxuZXhwb3J0IHsgU3Vic3RyYXRlUHJvdG9jb2wgfSBmcm9tICcuL2NvbnRpbnVpdHktcHJvdG9jb2wuanMnXG5leHBvcnQgeyBGZW5jZUVycm9yLCBGZW5jZUd1YXJkLCB0eXBlIEZlbmNlU3RhdGUgfSBmcm9tICcuL2NvbnRpbnVpdHktZmVuY2UuanMnXG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyB3YXNtb3M6Y29udGludWl0eS9rdiDigJQgTGF5ZXItMiBjb250aW51aXR5LUtWIHByb2ZpbGUuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy9cbi8vIEd1ZXN0LWZhY2luZyBwcm9maWxlIHRoYXQgdHJhbnNsYXRlcyB0aGUgcHJpbWl0aXZlJ3Mgb3V0Y29tZXNcbi8vIGludG8gYEVmZmVjdFN0YXR1czo6SW5kZXRlcm1pbmF0ZWAgYXQgdGhlIGhpZ2hlciBsYXllci4gQmFja2VkXG4vLyBieSBhIGBDb250aW51aXR5S3ZQcm90b2NvbGAgd2hpY2ggaXRzZWxmIGRlbGVnYXRlcyB0byBhXG4vLyBgS3ZQcm90b2NvbGAg4oCUIHRoZSBkZWZhdWx0IGJpbmRzIHRoZSBwcm9maWxlIHRvIHRoZSBtb2R1bGUtbGV2ZWxcbi8vIGB3YXNtb3M6aG9zdC9rdmAgcHJpbWl0aXZlIHNvIGEgY2FsbGVyIHdobyByZWdpc3RlcnMgYSBzaW5nbGVcbi8vIHByaW1pdGl2ZSBhdXRvbWF0aWNhbGx5IGdldHMgYSBjb2hlcmVudCBwcm9maWxlIHZpZXcgb2YgdGhlIHNhbWVcbi8vIHN0b3JlLlxuXG5sZXQgX2NvbnRpbnVpdHlLdlByb3RvY29sOiBDb250aW51aXR5S3ZQcm90b2NvbCB8IHVuZGVmaW5lZFxuXG4vKipcbiAqIFJlcGxhY2UgdGhlIGB3YXNtb3M6Y29udGludWl0eS9rdmAgcHJvZmlsZSBwcm90b2NvbC4gSWRlbXBvdGVudFxuICog4oCUIHBhc3MgYHVuZGVmaW5lZGAgdG8gcmVzZXQgdG8gdGhlIGRlZmF1bHQgKGJvdW5kIHRvIHRoZVxuICogY3VycmVudGx5LWluc3RhbGxlZCBob3N0LUtWIHByaW1pdGl2ZSkuXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBzZXRDb250aW51aXR5S3ZQcm90b2NvbChcbiAgcHJvdG9jb2w6IENvbnRpbnVpdHlLdlByb3RvY29sIHwgdW5kZWZpbmVkLFxuKTogdm9pZCB7XG4gIF9jb250aW51aXR5S3ZQcm90b2NvbCA9IHByb3RvY29sXG59XG5cbi8qKlxuICogQWNjZXNzIHRoZSBjdXJyZW50bHktaW5zdGFsbGVkIGNvbnRpbnVpdHkgS1YgcHJvZmlsZSBwcm90b2NvbC5cbiAqIENvbnN0cnVjdHMgYSBkZWZhdWx0IG9uIGZpcnN0IHVzZSBib3VuZCB0byB0aGUgc2hhcmVkXG4gKiBgd2FzbW9zOmhvc3Qva3ZgIHByaW1pdGl2ZSDigJQgc3dhcCBlaXRoZXIgdGhlIHByb2ZpbGUgb3IgdGhlXG4gKiBwcmltaXRpdmUgdmlhIHRoZSBjb3JyZXNwb25kaW5nIHNldHRlciB0byByZWNvbmZpZ3VyZS5cbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIGdldENvbnRpbnVpdHlLdlByb3RvY29sKCk6IENvbnRpbnVpdHlLdlByb3RvY29sIHtcbiAgaWYgKF9jb250aW51aXR5S3ZQcm90b2NvbCA9PT0gdW5kZWZpbmVkKSB7XG4gICAgX2NvbnRpbnVpdHlLdlByb3RvY29sID0gbmV3IENvbnRpbnVpdHlLdlByb3RvY29sKHtcbiAgICAgIGt2OiBnZXRIb3N0S3ZQcm90b2NvbCgpLFxuICAgIH0pXG4gIH1cbiAgcmV0dXJuIF9jb250aW51aXR5S3ZQcm90b2NvbFxufVxuXG4vKipcbiAqIEJ1aWxkIHRoZSBgd2FzbW9zOmNvbnRpbnVpdHkva3ZgIGltcG9ydCBidW5kbGUuIFJlYWRzIHRoZVxuICogbW9kdWxlLWxldmVsIHNsb3QgZnJlc2ggb24gZWFjaCBjYWxsIHNvIGEgcG9zdC1idW5kbGVcbiAqIGBzZXRDb250aW51aXR5S3ZQcm90b2NvbGAgc3dhcCBpcyBwaWNrZWQgdXAgd2l0aG91dCByZWJ1aWxkaW5nXG4gKiB0aGUgb3V0ZXIgaW1wb3J0cy5cbiAqL1xuZXhwb3J0IGZ1bmN0aW9uIG1ha2VDb250aW51aXR5S3ZJbXBvcnRzKCk6IFJlY29yZDxzdHJpbmcsIHVua25vd24+IHtcbiAgcmV0dXJuIHtcbiAgICAnY3JlYXRlLW5hbWVzcGFjZSc6IChuYW1lc3BhY2U6IHN0cmluZykgPT5cbiAgICAgIGdldENvbnRpbnVpdHlLdlByb3RvY29sKCkuY3JlYXRlTmFtZXNwYWNlKG5hbWVzcGFjZSksXG4gICAgYXBwbHk6IChvcDogdW5rbm93bikgPT5cbiAgICAgIGdldENvbnRpbnVpdHlLdlByb3RvY29sKCkuYXBwbHkoXG4gICAgICAgIG9wIGFzIFBhcmFtZXRlcnM8Q29udGludWl0eUt2UHJvdG9jb2xbJ2FwcGx5J10+WzBdLFxuICAgICAgKSxcbiAgICAnbG9va3VwLW9wJzogKG9wSWQ6IHN0cmluZykgPT4gZ2V0Q29udGludWl0eUt2UHJvdG9jb2woKS5sb29rdXBPcChvcElkKSxcbiAgfVxufVxuXG4vLyBSZS1leHBvcnQgdGhlIG1ha2VyIHVzZWQgYnkgdGhlIHNldHRlci1hZ25vc3RpYyBwYXRoLlxuZXhwb3J0IHsgX21ha2VDb250aW51aXR5S3ZJbXBvcnRzRnJvbVByb3RvY29sIGFzIG1ha2VDb250aW51aXR5S3ZJbXBvcnRzQm91bmQgfVxuZXhwb3J0IHsgQ29udGludWl0eUt2UHJvdG9jb2wgfSBmcm9tICcuL2NvbnRpbnVpdHktcHJvdG9jb2wuanMnXG4iLCAiLy8gQ29tcG9uZW50VmFsdWUgY29kZWMgZm9yIHRoZSB3YXNtY20tcnVudGltZS1ndWVzdCBcdTIxOTQgSlMgaG9zdC1wcm92aWRlclxuLy8gd2lyZSAoYHdhc21vczpob3N0L2VtYmVkZGVyLWNhbGxiYWNrc0AwLjEuMDo6aG9zdC1jYWxsYCkuXG4vL1xuLy8gQnl0ZS1mb3ItYnl0ZSBtaXJyb3Igb2Zcbi8vIGB+L2dpdC93YXNtLWNtL2NyYXRlcy93YXNtY20tcnVudGltZS1ndWVzdC9zcmMvY29kZWMucnNgIFx1MjAxNCB0aGUgQ01cbi8vIGludGVycHJldGVyIGluc2lkZSB0aGUgcnVudGltZS1ndWVzdCBlbmNvZGVzIGEgY2FsbCdzIGFyZ3VtZW50cyBhc1xuLy8gdGhpcyBjb2RlYyBmcmFtZSwgaW52b2tlcyBob3N0LWNhbGwsIGFuZCBkZWNvZGVzIHRoZSBob3N0J3MgcmVzdWx0XG4vLyBmcmFtZSBiYWNrIGludG8gYENvbXBvbmVudFZhbHVlYHMgdG8gbGlmdCB0byBXSVQgdmFsdWVzLlxuLy9cbi8vIFRoaXMgaXMgTk9UIHRoZSBjYW5vbmljYWwgQUJJLiBDYW5vbmljYWwgQUJJIHBhc3NlcyBwdHIrbGVuIGludG8gYVxuLy8gc2hhcmVkIGxpbmVhciBtZW1vcnk7IGhlcmUgZXZlcnl0aGluZyBpcyBhIHNlbGYtY29udGFpbmVkXG4vLyBgVWludDhBcnJheWAuIHdpdC1qcy1iaW5kZ2VuIGVtaXRzIGNhbm9uaWNhbC1BQkkgbWFyc2hhbGluZyBjb2RlXG4vLyAoc2VlIGAuLi9nZW5lcmF0ZWQvY291bnRlci13b3JrbG9hZC5pbXBsLm1qc2ApLCB3aGljaCBkb2VzIG5vdCBhcHBseVxuLy8gb24gdGhlIGhvc3QtcHJvdmlkZXIgcGF0aCBcdTIwMTQgdGhhdCBnZW5lcmF0ZWQgY29kZSBpcyByZXRhaW5lZCBhcyBhXG4vLyBzaGFwZSBjaGVjayAvIGRvY3VtZW50YXRpb24gcmVmZXJlbmNlLCBidXQgY29udGludWl0eS1wcm92aWRlci5tanNcbi8vIHNwZWFrcyBUSElTIGNvZGVjIGRpcmVjdGx5LlxuLy9cbi8vIEZyYW1lIGxheW91dCAobWF0Y2hlcyBlbmNvZGVfZnJhbWUgLyBkZWNvZGVfZnJhbWUgaW4gdGhlIFJ1c3QgY29kZWMpOlxuLy8gICBbdTMyIHRvdGFsX2J5dGVzXSBbdTMyIGNvdW50XSBbZW5jb2RlZF92YWx1ZSAqIGNvdW50XVxuLy9cbi8vIFBlci10YWcgcGF5bG9hZCAoc2VlIHRoZSB0YWJsZSBpbiBjb2RlYy5ycyBcdTIwMTQga2VwdCBoZXJlIGZvclxuLy8gbGVnaWJpbGl0eSBuZXh0IHRvIHRoZSBjb2RlKTpcbi8vICAgMCAgYm9vbCAgICAgdThcbi8vICAgMSAgczggICAgICAgaThcbi8vICAgMiAgdTggICAgICAgdThcbi8vICAgMyAgczE2IC8gNCB1MTZcbi8vICAgNSAgczMyIC8gNiB1MzJcbi8vICAgNyAgczY0IC8gOCB1NjRcbi8vICAgOSAgZjMyIGJpdHMgLyAxMCBmNjQgYml0c1xuLy8gICAxMSBjaGFyICAgICB1MzIgY29kZXBvaW50XG4vLyAgIDEyIHN0cmluZyAgIHUzMiBsZW4gKyB1dGY4IGJ5dGVzXG4vLyAgIDEzIGxpc3QgICAgIHUzMiBjb3VudCArIHZhbHVlKlxuLy8gICAxNCByZWNvcmQgICB1MzIgY291bnQgKyAoc3RyaW5nX25hbWUgKyB2YWx1ZSkqXG4vLyAgIDE1IHR1cGxlICAgIHUzMiBjb3VudCArIHZhbHVlKlxuLy8gICAxNiB2YXJpYW50ICB1MzIgY2FzZV9pbmRleCArIHN0cmluZ19jYXNlICsgdTggaGFzX3BheWxvYWQgKyB2YWx1ZT9cbi8vICAgMTcgb3B0aW9uICAgdTggaGFzX3ZhbHVlICsgdmFsdWU/XG4vLyAgIDE4IHJlc3VsdCAgIHU4IGlzX29rICsgdTggaGFzX3BheWxvYWQgKyB2YWx1ZT9cbi8vICAgMTkgZmxhZ3MgICAgdTMyIGNvdW50ICsgc3RyaW5nKlxuLy8gICAyMCBlbnVtICAgICB1MzIgY2FzZV9pbmRleCArIHN0cmluZ19jYXNlXG4vLyAgIDIxIG93biAvIDIyIGJvcnJvdyAgdTMyIGhhbmRsZVxuLy9cbi8vIFRoaXMgbW9kdWxlIHN1cmZhY2VzIENvbXBvbmVudFZhbHVlcyBhcyBKUyBvYmplY3RzIG9mIHNoYXBlXG4vLyBgeyB0YWc6IFwia2luZFwiLCAuLi4gfWAsIGUuZy4gYHsgdGFnOiBcInU2NFwiLCB2YWw6IDVuIH1gLFxuLy8gYHsgdGFnOiBcInJlY29yZFwiLCBmaWVsZHM6IFtbbmFtZSwgdmFsdWVdLCAuLi5dIH1gLFxuLy8gYHsgdGFnOiBcInZhcmlhbnRcIiwgY2FzZSwgY2FzZUluZGV4LCBwYXlsb2FkIH1gLiBIaWdoZXIgbGF5ZXJzXG4vLyAoY29udGludWl0eS1wcm92aWRlci5tanMpIHRyYW5zbGF0ZSB0aGVzZSB0by9mcm9tIFdJVC10eXBlZFxuLy8gYXBwbGljYXRpb24gdmFsdWVzLlxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gVGFnIGNvbnN0YW50cyBcdTIwMTQgTVVTVCBzdGF5IGluIHN5bmMgd2l0aCB3YXNtLWNtL2NyYXRlcy93YXNtY20tcnVudGltZS1ndWVzdC9zcmMvY29kZWMucnMuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG5leHBvcnQgY29uc3QgVEFHX0JPT0wgPSAwO1xuZXhwb3J0IGNvbnN0IFRBR19TOCA9IDE7XG5leHBvcnQgY29uc3QgVEFHX1U4ID0gMjtcbmV4cG9ydCBjb25zdCBUQUdfUzE2ID0gMztcbmV4cG9ydCBjb25zdCBUQUdfVTE2ID0gNDtcbmV4cG9ydCBjb25zdCBUQUdfUzMyID0gNTtcbmV4cG9ydCBjb25zdCBUQUdfVTMyID0gNjtcbmV4cG9ydCBjb25zdCBUQUdfUzY0ID0gNztcbmV4cG9ydCBjb25zdCBUQUdfVTY0ID0gODtcbmV4cG9ydCBjb25zdCBUQUdfRjMyID0gOTtcbmV4cG9ydCBjb25zdCBUQUdfRjY0ID0gMTA7XG5leHBvcnQgY29uc3QgVEFHX0NIQVIgPSAxMTtcbmV4cG9ydCBjb25zdCBUQUdfU1RSSU5HID0gMTI7XG5leHBvcnQgY29uc3QgVEFHX0xJU1QgPSAxMztcbmV4cG9ydCBjb25zdCBUQUdfUkVDT1JEID0gMTQ7XG5leHBvcnQgY29uc3QgVEFHX1RVUExFID0gMTU7XG5leHBvcnQgY29uc3QgVEFHX1ZBUklBTlQgPSAxNjtcbmV4cG9ydCBjb25zdCBUQUdfT1BUSU9OID0gMTc7XG5leHBvcnQgY29uc3QgVEFHX1JFU1VMVCA9IDE4O1xuZXhwb3J0IGNvbnN0IFRBR19GTEFHUyA9IDE5O1xuZXhwb3J0IGNvbnN0IFRBR19FTlVNID0gMjA7XG5leHBvcnQgY29uc3QgVEFHX09XTiA9IDIxO1xuZXhwb3J0IGNvbnN0IFRBR19CT1JST1cgPSAyMjtcblxuY29uc3QgdXRmOEVuY29kZXIgPSBuZXcgVGV4dEVuY29kZXIoKTtcbmNvbnN0IHV0ZjhEZWNvZGVyID0gbmV3IFRleHREZWNvZGVyKFwidXRmLThcIiwgeyBmYXRhbDogdHJ1ZSB9KTtcblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIEZyYW1lIGNvZGVjLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuLyoqXG4gKiBFbmNvZGUgYSBsaXN0IG9mIENvbXBvbmVudFZhbHVlcyBhcyBhIHRvcC1sZXZlbCBmcmFtZS5cbiAqIFJldHVybnMgVWludDhBcnJheTsgZW1wdHkgaW5wdXQgcmV0dXJucyBhbiBlbXB0eSBidWZmZXIgKG1hdGNoZXNcbiAqIHRoZSBSdXN0IGVuY29kZXIncyBjb250cmFjdCkuXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiBlbmNvZGVGcmFtZSh2YWx1ZXMpIHtcbiAgaWYgKCFBcnJheS5pc0FycmF5KHZhbHVlcykpIHtcbiAgICB0aHJvdyBuZXcgVHlwZUVycm9yKGBlbmNvZGVGcmFtZTogdmFsdWVzIG11c3QgYmUgYW4gYXJyYXksIGdvdCAke3R5cGVvZiB2YWx1ZXN9YCk7XG4gIH1cbiAgaWYgKHZhbHVlcy5sZW5ndGggPT09IDApIHJldHVybiBuZXcgVWludDhBcnJheSgwKTtcbiAgY29uc3QgdyA9IG5ldyBXcml0ZXIoKTtcbiAgdy5yZXNlcnZlSGVhZGVyKCk7IC8vIDRCIHRvdGFsX2J5dGVzIHBsYWNlaG9sZGVyXG4gIHcud3JpdGVVMzIodmFsdWVzLmxlbmd0aCk7XG4gIGZvciAoY29uc3QgdiBvZiB2YWx1ZXMpIGVuY29kZVZhbHVlKHcsIHYpO1xuICByZXR1cm4gdy5maW5pc2goKTtcbn1cblxuLyoqXG4gKiBEZWNvZGUgYSB0b3AtbGV2ZWwgZnJhbWUuIEVtcHR5IGlucHV0IHlpZWxkcyBgW11gIChtYXRjaGVzIHRoZVxuICogUnVzdCBkZWNvZGVyJ3MgY29udHJhY3QgZm9yIHRoZSBlbXB0eS1mcmFtZSBvcHRpbWlzYXRpb24pLlxuICovXG5leHBvcnQgZnVuY3Rpb24gZGVjb2RlRnJhbWUoYnl0ZXMpIHtcbiAgaWYgKCEoYnl0ZXMgaW5zdGFuY2VvZiBVaW50OEFycmF5KSkge1xuICAgIHRocm93IG5ldyBUeXBlRXJyb3IoXCJkZWNvZGVGcmFtZTogZXhwZWN0ZWQgVWludDhBcnJheVwiKTtcbiAgfVxuICBpZiAoYnl0ZXMuYnl0ZUxlbmd0aCA9PT0gMCkgcmV0dXJuIFtdO1xuICBpZiAoYnl0ZXMuYnl0ZUxlbmd0aCA8IDgpIHtcbiAgICB0aHJvdyBuZXcgQ29kZWNFcnJvcihgZnJhbWUgc21hbGxlciB0aGFuIDgtYnl0ZSBoZWFkZXI6ICR7Ynl0ZXMuYnl0ZUxlbmd0aH1gKTtcbiAgfVxuICBjb25zdCByID0gbmV3IFJlYWRlcihieXRlcyk7XG4gIGNvbnN0IHRvdGFsID0gci5yZWFkVTMyKCk7XG4gIGlmICh0b3RhbCA+IGJ5dGVzLmJ5dGVMZW5ndGgpIHtcbiAgICB0aHJvdyBuZXcgQ29kZWNFcnJvcihgZnJhbWUgdG90YWxfYnl0ZXM9JHt0b3RhbH0gZXhjZWVkcyBidWZmZXIgbGVuPSR7Ynl0ZXMuYnl0ZUxlbmd0aH1gKTtcbiAgfVxuICBjb25zdCBjb3VudCA9IHIucmVhZFUzMigpO1xuICBjb25zdCBvdXQgPSBuZXcgQXJyYXkoY291bnQpO1xuICBmb3IgKGxldCBpID0gMDsgaSA8IGNvdW50OyBpKyspIG91dFtpXSA9IGRlY29kZVZhbHVlKHIpO1xuICByZXR1cm4gb3V0O1xufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gVmFsdWUgY29kZWMuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG5leHBvcnQgZnVuY3Rpb24gZW5jb2RlVmFsdWUodywgdikge1xuICBpZiAoIXYgfHwgdHlwZW9mIHYgIT09IFwib2JqZWN0XCIgfHwgdHlwZW9mIHYudGFnICE9PSBcInN0cmluZ1wiKSB7XG4gICAgdGhyb3cgbmV3IFR5cGVFcnJvcihgZW5jb2RlVmFsdWU6IGV4cGVjdGVkIHt0YWcsIC4uLn0gb2JqZWN0LCBnb3QgJHtKU09OLnN0cmluZ2lmeSh2KX1gKTtcbiAgfVxuICBzd2l0Y2ggKHYudGFnKSB7XG4gICAgY2FzZSBcImJvb2xcIjpcbiAgICAgIHcud3JpdGVVMzIoVEFHX0JPT0wpO1xuICAgICAgdy53cml0ZVU4KHYudmFsID8gMSA6IDApO1xuICAgICAgcmV0dXJuO1xuICAgIGNhc2UgXCJzOFwiOlxuICAgICAgdy53cml0ZVUzMihUQUdfUzgpO1xuICAgICAgdy53cml0ZVU4KHYudmFsICYgMHhmZik7XG4gICAgICByZXR1cm47XG4gICAgY2FzZSBcInU4XCI6XG4gICAgICB3LndyaXRlVTMyKFRBR19VOCk7XG4gICAgICB3LndyaXRlVTgodi52YWwgJiAweGZmKTtcbiAgICAgIHJldHVybjtcbiAgICBjYXNlIFwiczE2XCI6XG4gICAgICB3LndyaXRlVTMyKFRBR19TMTYpO1xuICAgICAgdy53cml0ZUkxNih2LnZhbCk7XG4gICAgICByZXR1cm47XG4gICAgY2FzZSBcInUxNlwiOlxuICAgICAgdy53cml0ZVUzMihUQUdfVTE2KTtcbiAgICAgIHcud3JpdGVVMTYodi52YWwpO1xuICAgICAgcmV0dXJuO1xuICAgIGNhc2UgXCJzMzJcIjpcbiAgICAgIHcud3JpdGVVMzIoVEFHX1MzMik7XG4gICAgICB3LndyaXRlSTMyKHYudmFsKTtcbiAgICAgIHJldHVybjtcbiAgICBjYXNlIFwidTMyXCI6XG4gICAgICB3LndyaXRlVTMyKFRBR19VMzIpO1xuICAgICAgdy53cml0ZVUzMih2LnZhbCk7XG4gICAgICByZXR1cm47XG4gICAgY2FzZSBcInM2NFwiOlxuICAgICAgdy53cml0ZVUzMihUQUdfUzY0KTtcbiAgICAgIHcud3JpdGVJNjQoQmlnSW50KHYudmFsKSk7XG4gICAgICByZXR1cm47XG4gICAgY2FzZSBcInU2NFwiOlxuICAgICAgdy53cml0ZVUzMihUQUdfVTY0KTtcbiAgICAgIHcud3JpdGVVNjQoQmlnSW50KHYudmFsKSk7XG4gICAgICByZXR1cm47XG4gICAgY2FzZSBcImYzMlwiOlxuICAgICAgdy53cml0ZVUzMihUQUdfRjMyKTtcbiAgICAgIHcud3JpdGVGMzIodi52YWwpO1xuICAgICAgcmV0dXJuO1xuICAgIGNhc2UgXCJmNjRcIjpcbiAgICAgIHcud3JpdGVVMzIoVEFHX0Y2NCk7XG4gICAgICB3LndyaXRlRjY0KHYudmFsKTtcbiAgICAgIHJldHVybjtcbiAgICBjYXNlIFwiY2hhclwiOlxuICAgICAgdy53cml0ZVUzMihUQUdfQ0hBUik7XG4gICAgICB3LndyaXRlVTMyKHR5cGVvZiB2LnZhbCA9PT0gXCJzdHJpbmdcIiA/IHYudmFsLmNvZGVQb2ludEF0KDApID8/IDAgOiB2LnZhbCA+Pj4gMCk7XG4gICAgICByZXR1cm47XG4gICAgY2FzZSBcInN0cmluZ1wiOlxuICAgICAgdy53cml0ZVUzMihUQUdfU1RSSU5HKTtcbiAgICAgIHcud3JpdGVTdHJpbmcodi52YWwpO1xuICAgICAgcmV0dXJuO1xuICAgIGNhc2UgXCJsaXN0XCI6XG4gICAgICB3LndyaXRlVTMyKFRBR19MSVNUKTtcbiAgICAgIHcud3JpdGVVMzIodi5pdGVtcy5sZW5ndGgpO1xuICAgICAgZm9yIChjb25zdCBpdGVtIG9mIHYuaXRlbXMpIGVuY29kZVZhbHVlKHcsIGl0ZW0pO1xuICAgICAgcmV0dXJuO1xuICAgIGNhc2UgXCJyZWNvcmRcIjpcbiAgICAgIHcud3JpdGVVMzIoVEFHX1JFQ09SRCk7XG4gICAgICB3LndyaXRlVTMyKHYuZmllbGRzLmxlbmd0aCk7XG4gICAgICBmb3IgKGNvbnN0IFtuYW1lLCB2YWx1ZV0gb2Ygdi5maWVsZHMpIHtcbiAgICAgICAgdy53cml0ZVN0cmluZyhuYW1lKTtcbiAgICAgICAgZW5jb2RlVmFsdWUodywgdmFsdWUpO1xuICAgICAgfVxuICAgICAgcmV0dXJuO1xuICAgIGNhc2UgXCJ0dXBsZVwiOlxuICAgICAgdy53cml0ZVUzMihUQUdfVFVQTEUpO1xuICAgICAgdy53cml0ZVUzMih2Lml0ZW1zLmxlbmd0aCk7XG4gICAgICBmb3IgKGNvbnN0IGl0ZW0gb2Ygdi5pdGVtcykgZW5jb2RlVmFsdWUodywgaXRlbSk7XG4gICAgICByZXR1cm47XG4gICAgY2FzZSBcInZhcmlhbnRcIjpcbiAgICAgIHcud3JpdGVVMzIoVEFHX1ZBUklBTlQpO1xuICAgICAgdy53cml0ZVUzMih2LmNhc2VJbmRleCA+Pj4gMCk7XG4gICAgICB3LndyaXRlU3RyaW5nKHYuY2FzZSk7XG4gICAgICBpZiAodi5wYXlsb2FkID09PSB1bmRlZmluZWQgfHwgdi5wYXlsb2FkID09PSBudWxsKSB7XG4gICAgICAgIHcud3JpdGVVOCgwKTtcbiAgICAgIH0gZWxzZSB7XG4gICAgICAgIHcud3JpdGVVOCgxKTtcbiAgICAgICAgZW5jb2RlVmFsdWUodywgdi5wYXlsb2FkKTtcbiAgICAgIH1cbiAgICAgIHJldHVybjtcbiAgICBjYXNlIFwib3B0aW9uXCI6XG4gICAgICB3LndyaXRlVTMyKFRBR19PUFRJT04pO1xuICAgICAgaWYgKHYucGF5bG9hZCA9PT0gdW5kZWZpbmVkIHx8IHYucGF5bG9hZCA9PT0gbnVsbCkge1xuICAgICAgICB3LndyaXRlVTgoMCk7XG4gICAgICB9IGVsc2Uge1xuICAgICAgICB3LndyaXRlVTgoMSk7XG4gICAgICAgIGVuY29kZVZhbHVlKHcsIHYucGF5bG9hZCk7XG4gICAgICB9XG4gICAgICByZXR1cm47XG4gICAgY2FzZSBcInJlc3VsdFwiOlxuICAgICAgdy53cml0ZVUzMihUQUdfUkVTVUxUKTtcbiAgICAgIHcud3JpdGVVOCh2Lm9rID8gMSA6IDApO1xuICAgICAgaWYgKHYucGF5bG9hZCA9PT0gdW5kZWZpbmVkIHx8IHYucGF5bG9hZCA9PT0gbnVsbCkge1xuICAgICAgICB3LndyaXRlVTgoMCk7XG4gICAgICB9IGVsc2Uge1xuICAgICAgICB3LndyaXRlVTgoMSk7XG4gICAgICAgIGVuY29kZVZhbHVlKHcsIHYucGF5bG9hZCk7XG4gICAgICB9XG4gICAgICByZXR1cm47XG4gICAgY2FzZSBcImZsYWdzXCI6XG4gICAgICB3LndyaXRlVTMyKFRBR19GTEFHUyk7XG4gICAgICB3LndyaXRlVTMyKHYubGFiZWxzLmxlbmd0aCk7XG4gICAgICBmb3IgKGNvbnN0IGxhYmVsIG9mIHYubGFiZWxzKSB3LndyaXRlU3RyaW5nKGxhYmVsKTtcbiAgICAgIHJldHVybjtcbiAgICBjYXNlIFwiZW51bVwiOlxuICAgICAgdy53cml0ZVUzMihUQUdfRU5VTSk7XG4gICAgICB3LndyaXRlVTMyKHYuY2FzZUluZGV4ID4+PiAwKTtcbiAgICAgIHcud3JpdGVTdHJpbmcodi5jYXNlKTtcbiAgICAgIHJldHVybjtcbiAgICBjYXNlIFwib3duXCI6XG4gICAgICB3LndyaXRlVTMyKFRBR19PV04pO1xuICAgICAgdy53cml0ZVUzMih2LmhhbmRsZSA+Pj4gMCk7XG4gICAgICByZXR1cm47XG4gICAgY2FzZSBcImJvcnJvd1wiOlxuICAgICAgdy53cml0ZVUzMihUQUdfQk9SUk9XKTtcbiAgICAgIHcud3JpdGVVMzIodi5oYW5kbGUgPj4+IDApO1xuICAgICAgcmV0dXJuO1xuICAgIGRlZmF1bHQ6XG4gICAgICB0aHJvdyBuZXcgQ29kZWNFcnJvcihgZW5jb2RlVmFsdWU6IHVua25vd24gdmFsdWUgdGFnICR7SlNPTi5zdHJpbmdpZnkodi50YWcpfWApO1xuICB9XG59XG5cbmV4cG9ydCBmdW5jdGlvbiBkZWNvZGVWYWx1ZShyKSB7XG4gIGNvbnN0IHRhZyA9IHIucmVhZFUzMigpO1xuICBzd2l0Y2ggKHRhZykge1xuICAgIGNhc2UgVEFHX0JPT0w6IHtcbiAgICAgIGNvbnN0IGIgPSByLnJlYWRVOCgpO1xuICAgICAgaWYgKGIgIT09IDAgJiYgYiAhPT0gMSkgdGhyb3cgbmV3IENvZGVjRXJyb3IoYGJhZCBib29sIGRpc2MgJHtifWApO1xuICAgICAgcmV0dXJuIHsgdGFnOiBcImJvb2xcIiwgdmFsOiBiID09PSAxIH07XG4gICAgfVxuICAgIGNhc2UgVEFHX1M4OlxuICAgICAgcmV0dXJuIHsgdGFnOiBcInM4XCIsIHZhbDogKHIucmVhZFU4KCkgPDwgMjQpID4+IDI0IH07XG4gICAgY2FzZSBUQUdfVTg6XG4gICAgICByZXR1cm4geyB0YWc6IFwidThcIiwgdmFsOiByLnJlYWRVOCgpIH07XG4gICAgY2FzZSBUQUdfUzE2OlxuICAgICAgcmV0dXJuIHsgdGFnOiBcInMxNlwiLCB2YWw6IHIucmVhZEkxNigpIH07XG4gICAgY2FzZSBUQUdfVTE2OlxuICAgICAgcmV0dXJuIHsgdGFnOiBcInUxNlwiLCB2YWw6IHIucmVhZFUxNigpIH07XG4gICAgY2FzZSBUQUdfUzMyOlxuICAgICAgcmV0dXJuIHsgdGFnOiBcInMzMlwiLCB2YWw6IHIucmVhZEkzMigpIH07XG4gICAgY2FzZSBUQUdfVTMyOlxuICAgICAgcmV0dXJuIHsgdGFnOiBcInUzMlwiLCB2YWw6IHIucmVhZFUzMigpIH07XG4gICAgY2FzZSBUQUdfUzY0OlxuICAgICAgcmV0dXJuIHsgdGFnOiBcInM2NFwiLCB2YWw6IHIucmVhZEk2NCgpIH07XG4gICAgY2FzZSBUQUdfVTY0OlxuICAgICAgcmV0dXJuIHsgdGFnOiBcInU2NFwiLCB2YWw6IHIucmVhZFU2NCgpIH07XG4gICAgY2FzZSBUQUdfRjMyOlxuICAgICAgcmV0dXJuIHsgdGFnOiBcImYzMlwiLCB2YWw6IHIucmVhZEYzMigpIH07XG4gICAgY2FzZSBUQUdfRjY0OlxuICAgICAgcmV0dXJuIHsgdGFnOiBcImY2NFwiLCB2YWw6IHIucmVhZEY2NCgpIH07XG4gICAgY2FzZSBUQUdfQ0hBUjpcbiAgICAgIHJldHVybiB7IHRhZzogXCJjaGFyXCIsIHZhbDogU3RyaW5nLmZyb21Db2RlUG9pbnQoci5yZWFkVTMyKCkpIH07XG4gICAgY2FzZSBUQUdfU1RSSU5HOlxuICAgICAgcmV0dXJuIHsgdGFnOiBcInN0cmluZ1wiLCB2YWw6IHIucmVhZFN0cmluZygpIH07XG4gICAgY2FzZSBUQUdfTElTVDoge1xuICAgICAgY29uc3QgY291bnQgPSByLnJlYWRVMzIoKTtcbiAgICAgIGNvbnN0IGl0ZW1zID0gbmV3IEFycmF5KGNvdW50KTtcbiAgICAgIGZvciAobGV0IGkgPSAwOyBpIDwgY291bnQ7IGkrKykgaXRlbXNbaV0gPSBkZWNvZGVWYWx1ZShyKTtcbiAgICAgIHJldHVybiB7IHRhZzogXCJsaXN0XCIsIGl0ZW1zIH07XG4gICAgfVxuICAgIGNhc2UgVEFHX1JFQ09SRDoge1xuICAgICAgY29uc3QgY291bnQgPSByLnJlYWRVMzIoKTtcbiAgICAgIGNvbnN0IGZpZWxkcyA9IG5ldyBBcnJheShjb3VudCk7XG4gICAgICBmb3IgKGxldCBpID0gMDsgaSA8IGNvdW50OyBpKyspIHtcbiAgICAgICAgY29uc3QgbmFtZSA9IHIucmVhZFN0cmluZygpO1xuICAgICAgICBjb25zdCB2YWx1ZSA9IGRlY29kZVZhbHVlKHIpO1xuICAgICAgICBmaWVsZHNbaV0gPSBbbmFtZSwgdmFsdWVdO1xuICAgICAgfVxuICAgICAgcmV0dXJuIHsgdGFnOiBcInJlY29yZFwiLCBmaWVsZHMgfTtcbiAgICB9XG4gICAgY2FzZSBUQUdfVFVQTEU6IHtcbiAgICAgIGNvbnN0IGNvdW50ID0gci5yZWFkVTMyKCk7XG4gICAgICBjb25zdCBpdGVtcyA9IG5ldyBBcnJheShjb3VudCk7XG4gICAgICBmb3IgKGxldCBpID0gMDsgaSA8IGNvdW50OyBpKyspIGl0ZW1zW2ldID0gZGVjb2RlVmFsdWUocik7XG4gICAgICByZXR1cm4geyB0YWc6IFwidHVwbGVcIiwgaXRlbXMgfTtcbiAgICB9XG4gICAgY2FzZSBUQUdfVkFSSUFOVDoge1xuICAgICAgY29uc3QgY2FzZUluZGV4ID0gci5yZWFkVTMyKCk7XG4gICAgICBjb25zdCBjYXNlTmFtZSA9IHIucmVhZFN0cmluZygpO1xuICAgICAgY29uc3QgaGFzUGF5bG9hZCA9IHIucmVhZFU4KCk7XG4gICAgICBsZXQgcGF5bG9hZDtcbiAgICAgIGlmIChoYXNQYXlsb2FkID09PSAwKSBwYXlsb2FkID0gdW5kZWZpbmVkO1xuICAgICAgZWxzZSBpZiAoaGFzUGF5bG9hZCA9PT0gMSkgcGF5bG9hZCA9IGRlY29kZVZhbHVlKHIpO1xuICAgICAgZWxzZSB0aHJvdyBuZXcgQ29kZWNFcnJvcihgdmFyaWFudCBoYXNfcGF5bG9hZCBiYWQgZGlzYyAke2hhc1BheWxvYWR9YCk7XG4gICAgICByZXR1cm4geyB0YWc6IFwidmFyaWFudFwiLCBjYXNlOiBjYXNlTmFtZSwgY2FzZUluZGV4LCBwYXlsb2FkIH07XG4gICAgfVxuICAgIGNhc2UgVEFHX09QVElPTjoge1xuICAgICAgY29uc3QgZGlzYyA9IHIucmVhZFU4KCk7XG4gICAgICBpZiAoZGlzYyA9PT0gMCkgcmV0dXJuIHsgdGFnOiBcIm9wdGlvblwiLCBwYXlsb2FkOiB1bmRlZmluZWQgfTtcbiAgICAgIGlmIChkaXNjID09PSAxKSByZXR1cm4geyB0YWc6IFwib3B0aW9uXCIsIHBheWxvYWQ6IGRlY29kZVZhbHVlKHIpIH07XG4gICAgICB0aHJvdyBuZXcgQ29kZWNFcnJvcihgb3B0aW9uIGhhc192YWx1ZSBiYWQgZGlzYyAke2Rpc2N9YCk7XG4gICAgfVxuICAgIGNhc2UgVEFHX1JFU1VMVDoge1xuICAgICAgY29uc3QgaXNPayA9IHIucmVhZFU4KCk7XG4gICAgICBjb25zdCBoYXNQYXlsb2FkID0gci5yZWFkVTgoKTtcbiAgICAgIGxldCBwYXlsb2FkO1xuICAgICAgaWYgKGhhc1BheWxvYWQgPT09IDApIHBheWxvYWQgPSB1bmRlZmluZWQ7XG4gICAgICBlbHNlIGlmIChoYXNQYXlsb2FkID09PSAxKSBwYXlsb2FkID0gZGVjb2RlVmFsdWUocik7XG4gICAgICBlbHNlIHRocm93IG5ldyBDb2RlY0Vycm9yKGByZXN1bHQgaGFzX3BheWxvYWQgYmFkIGRpc2MgJHtoYXNQYXlsb2FkfWApO1xuICAgICAgaWYgKGlzT2sgIT09IDAgJiYgaXNPayAhPT0gMSkgdGhyb3cgbmV3IENvZGVjRXJyb3IoYHJlc3VsdCBpc19vayBiYWQgZGlzYyAke2lzT2t9YCk7XG4gICAgICByZXR1cm4geyB0YWc6IFwicmVzdWx0XCIsIG9rOiBpc09rID09PSAxLCBwYXlsb2FkIH07XG4gICAgfVxuICAgIGNhc2UgVEFHX0ZMQUdTOiB7XG4gICAgICBjb25zdCBjb3VudCA9IHIucmVhZFUzMigpO1xuICAgICAgY29uc3QgbGFiZWxzID0gbmV3IEFycmF5KGNvdW50KTtcbiAgICAgIGZvciAobGV0IGkgPSAwOyBpIDwgY291bnQ7IGkrKykgbGFiZWxzW2ldID0gci5yZWFkU3RyaW5nKCk7XG4gICAgICByZXR1cm4geyB0YWc6IFwiZmxhZ3NcIiwgbGFiZWxzIH07XG4gICAgfVxuICAgIGNhc2UgVEFHX0VOVU06IHtcbiAgICAgIGNvbnN0IGNhc2VJbmRleCA9IHIucmVhZFUzMigpO1xuICAgICAgY29uc3QgY2FzZU5hbWUgPSByLnJlYWRTdHJpbmcoKTtcbiAgICAgIHJldHVybiB7IHRhZzogXCJlbnVtXCIsIGNhc2U6IGNhc2VOYW1lLCBjYXNlSW5kZXggfTtcbiAgICB9XG4gICAgY2FzZSBUQUdfT1dOOlxuICAgICAgcmV0dXJuIHsgdGFnOiBcIm93blwiLCBoYW5kbGU6IHIucmVhZFUzMigpIH07XG4gICAgY2FzZSBUQUdfQk9SUk9XOlxuICAgICAgcmV0dXJuIHsgdGFnOiBcImJvcnJvd1wiLCBoYW5kbGU6IHIucmVhZFUzMigpIH07XG4gICAgZGVmYXVsdDpcbiAgICAgIHRocm93IG5ldyBDb2RlY0Vycm9yKGB1bmtub3duIHZhbHVlIHRhZyAke3RhZ31gKTtcbiAgfVxufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gUmVhZGVyIC8gV3JpdGVyLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuZXhwb3J0IGNsYXNzIENvZGVjRXJyb3IgZXh0ZW5kcyBFcnJvciB7XG4gIGNvbnN0cnVjdG9yKG1lc3NhZ2UpIHtcbiAgICBzdXBlcihgY29kZWM6ICR7bWVzc2FnZX1gKTtcbiAgICB0aGlzLm5hbWUgPSBcIkNvZGVjRXJyb3JcIjtcbiAgfVxufVxuXG5jbGFzcyBSZWFkZXIge1xuICBjb25zdHJ1Y3RvcihieXRlcykge1xuICAgIHRoaXMuYnl0ZXMgPSBieXRlcztcbiAgICB0aGlzLnBvcyA9IDA7XG4gIH1cbiAgI2R2KCkge1xuICAgIHJldHVybiBuZXcgRGF0YVZpZXcodGhpcy5ieXRlcy5idWZmZXIsIHRoaXMuYnl0ZXMuYnl0ZU9mZnNldCwgdGhpcy5ieXRlcy5ieXRlTGVuZ3RoKTtcbiAgfVxuICAjbmVlZChuKSB7XG4gICAgaWYgKHRoaXMucG9zICsgbiA+IHRoaXMuYnl0ZXMuYnl0ZUxlbmd0aCkge1xuICAgICAgdGhyb3cgbmV3IENvZGVjRXJyb3IoYHRydW5jYXRlZDogbmVlZCAke259IGF0IHBvcyAke3RoaXMucG9zfSwgaGF2ZSAke3RoaXMuYnl0ZXMuYnl0ZUxlbmd0aH1gKTtcbiAgICB9XG4gIH1cbiAgcmVhZFU4KCkge1xuICAgIHRoaXMuI25lZWQoMSk7XG4gICAgY29uc3QgdiA9IHRoaXMuYnl0ZXNbdGhpcy5wb3NdO1xuICAgIHRoaXMucG9zICs9IDE7XG4gICAgcmV0dXJuIHY7XG4gIH1cbiAgcmVhZFUxNigpIHtcbiAgICB0aGlzLiNuZWVkKDIpO1xuICAgIGNvbnN0IHYgPSB0aGlzLiNkdigpLmdldFVpbnQxNih0aGlzLnBvcywgdHJ1ZSk7XG4gICAgdGhpcy5wb3MgKz0gMjtcbiAgICByZXR1cm4gdjtcbiAgfVxuICByZWFkSTE2KCkge1xuICAgIHRoaXMuI25lZWQoMik7XG4gICAgY29uc3QgdiA9IHRoaXMuI2R2KCkuZ2V0SW50MTYodGhpcy5wb3MsIHRydWUpO1xuICAgIHRoaXMucG9zICs9IDI7XG4gICAgcmV0dXJuIHY7XG4gIH1cbiAgcmVhZFUzMigpIHtcbiAgICB0aGlzLiNuZWVkKDQpO1xuICAgIGNvbnN0IHYgPSB0aGlzLiNkdigpLmdldFVpbnQzMih0aGlzLnBvcywgdHJ1ZSk7XG4gICAgdGhpcy5wb3MgKz0gNDtcbiAgICByZXR1cm4gdjtcbiAgfVxuICByZWFkSTMyKCkge1xuICAgIHRoaXMuI25lZWQoNCk7XG4gICAgY29uc3QgdiA9IHRoaXMuI2R2KCkuZ2V0SW50MzIodGhpcy5wb3MsIHRydWUpO1xuICAgIHRoaXMucG9zICs9IDQ7XG4gICAgcmV0dXJuIHY7XG4gIH1cbiAgcmVhZFU2NCgpIHtcbiAgICB0aGlzLiNuZWVkKDgpO1xuICAgIGNvbnN0IHYgPSB0aGlzLiNkdigpLmdldEJpZ1VpbnQ2NCh0aGlzLnBvcywgdHJ1ZSk7XG4gICAgdGhpcy5wb3MgKz0gODtcbiAgICByZXR1cm4gdjtcbiAgfVxuICByZWFkSTY0KCkge1xuICAgIHRoaXMuI25lZWQoOCk7XG4gICAgY29uc3QgdiA9IHRoaXMuI2R2KCkuZ2V0QmlnSW50NjQodGhpcy5wb3MsIHRydWUpO1xuICAgIHRoaXMucG9zICs9IDg7XG4gICAgcmV0dXJuIHY7XG4gIH1cbiAgcmVhZEYzMigpIHtcbiAgICB0aGlzLiNuZWVkKDQpO1xuICAgIGNvbnN0IHYgPSB0aGlzLiNkdigpLmdldEZsb2F0MzIodGhpcy5wb3MsIHRydWUpO1xuICAgIHRoaXMucG9zICs9IDQ7XG4gICAgcmV0dXJuIHY7XG4gIH1cbiAgcmVhZEY2NCgpIHtcbiAgICB0aGlzLiNuZWVkKDgpO1xuICAgIGNvbnN0IHYgPSB0aGlzLiNkdigpLmdldEZsb2F0NjQodGhpcy5wb3MsIHRydWUpO1xuICAgIHRoaXMucG9zICs9IDg7XG4gICAgcmV0dXJuIHY7XG4gIH1cbiAgcmVhZFN0cmluZygpIHtcbiAgICBjb25zdCBsZW4gPSB0aGlzLnJlYWRVMzIoKTtcbiAgICB0aGlzLiNuZWVkKGxlbik7XG4gICAgY29uc3QgcyA9IGxlbiA9PT0gMCA/IFwiXCIgOiB1dGY4RGVjb2Rlci5kZWNvZGUodGhpcy5ieXRlcy5zdWJhcnJheSh0aGlzLnBvcywgdGhpcy5wb3MgKyBsZW4pKTtcbiAgICB0aGlzLnBvcyArPSBsZW47XG4gICAgcmV0dXJuIHM7XG4gIH1cbn1cblxuY2xhc3MgV3JpdGVyIHtcbiAgY29uc3RydWN0b3IoKSB7XG4gICAgLy8gU2ltcGxlIGdyb3dhYmxlIGJ1ZmZlciBcdTIwMTQgdGhlIGZyYW1lcyB3ZSBwcm9kdWNlIGFyZSBzbWFsbC5cbiAgICB0aGlzLmNodW5rcyA9IFtdO1xuICAgIHRoaXMubGVuZ3RoID0gMDtcbiAgICB0aGlzLmhlYWRlclJlc2VydmVkID0gZmFsc2U7XG4gIH1cbiAgcmVzZXJ2ZUhlYWRlcigpIHtcbiAgICAvLyBSZXNlcnZlIDQgYnl0ZXMgYXQgdGhlIHN0YXJ0IGZvciB0b3RhbF9ieXRlczsgcGF0Y2hlZCBpbiBmaW5pc2goKS5cbiAgICB0aGlzLmNodW5rcy5wdXNoKG5ldyBVaW50OEFycmF5KDQpKTtcbiAgICB0aGlzLmxlbmd0aCArPSA0O1xuICAgIHRoaXMuaGVhZGVyUmVzZXJ2ZWQgPSB0cnVlO1xuICB9XG4gICNwdXNoKGJ5dGVzKSB7XG4gICAgdGhpcy5jaHVua3MucHVzaChieXRlcyk7XG4gICAgdGhpcy5sZW5ndGggKz0gYnl0ZXMuYnl0ZUxlbmd0aDtcbiAgfVxuICB3cml0ZVU4KHYpIHtcbiAgICBjb25zdCBiID0gbmV3IFVpbnQ4QXJyYXkoMSk7XG4gICAgYlswXSA9IHYgJiAweGZmO1xuICAgIHRoaXMuI3B1c2goYik7XG4gIH1cbiAgd3JpdGVVMTYodikge1xuICAgIGNvbnN0IGIgPSBuZXcgVWludDhBcnJheSgyKTtcbiAgICBuZXcgRGF0YVZpZXcoYi5idWZmZXIpLnNldFVpbnQxNigwLCB2ICYgMHhmZmZmLCB0cnVlKTtcbiAgICB0aGlzLiNwdXNoKGIpO1xuICB9XG4gIHdyaXRlSTE2KHYpIHtcbiAgICBjb25zdCBiID0gbmV3IFVpbnQ4QXJyYXkoMik7XG4gICAgbmV3IERhdGFWaWV3KGIuYnVmZmVyKS5zZXRJbnQxNigwLCB2LCB0cnVlKTtcbiAgICB0aGlzLiNwdXNoKGIpO1xuICB9XG4gIHdyaXRlVTMyKHYpIHtcbiAgICBjb25zdCBiID0gbmV3IFVpbnQ4QXJyYXkoNCk7XG4gICAgbmV3IERhdGFWaWV3KGIuYnVmZmVyKS5zZXRVaW50MzIoMCwgdiA+Pj4gMCwgdHJ1ZSk7XG4gICAgdGhpcy4jcHVzaChiKTtcbiAgfVxuICB3cml0ZUkzMih2KSB7XG4gICAgY29uc3QgYiA9IG5ldyBVaW50OEFycmF5KDQpO1xuICAgIG5ldyBEYXRhVmlldyhiLmJ1ZmZlcikuc2V0SW50MzIoMCwgdiB8IDAsIHRydWUpO1xuICAgIHRoaXMuI3B1c2goYik7XG4gIH1cbiAgd3JpdGVVNjQodikge1xuICAgIGNvbnN0IGIgPSBuZXcgVWludDhBcnJheSg4KTtcbiAgICBuZXcgRGF0YVZpZXcoYi5idWZmZXIpLnNldEJpZ1VpbnQ2NCgwLCBCaWdJbnQuYXNVaW50Tig2NCwgdiksIHRydWUpO1xuICAgIHRoaXMuI3B1c2goYik7XG4gIH1cbiAgd3JpdGVJNjQodikge1xuICAgIGNvbnN0IGIgPSBuZXcgVWludDhBcnJheSg4KTtcbiAgICBuZXcgRGF0YVZpZXcoYi5idWZmZXIpLnNldEJpZ0ludDY0KDAsIEJpZ0ludC5hc0ludE4oNjQsIHYpLCB0cnVlKTtcbiAgICB0aGlzLiNwdXNoKGIpO1xuICB9XG4gIHdyaXRlRjMyKHYpIHtcbiAgICBjb25zdCBiID0gbmV3IFVpbnQ4QXJyYXkoNCk7XG4gICAgbmV3IERhdGFWaWV3KGIuYnVmZmVyKS5zZXRGbG9hdDMyKDAsIHYsIHRydWUpO1xuICAgIHRoaXMuI3B1c2goYik7XG4gIH1cbiAgd3JpdGVGNjQodikge1xuICAgIGNvbnN0IGIgPSBuZXcgVWludDhBcnJheSg4KTtcbiAgICBuZXcgRGF0YVZpZXcoYi5idWZmZXIpLnNldEZsb2F0NjQoMCwgdiwgdHJ1ZSk7XG4gICAgdGhpcy4jcHVzaChiKTtcbiAgfVxuICB3cml0ZVN0cmluZyhzKSB7XG4gICAgY29uc3QgYnl0ZXMgPSB1dGY4RW5jb2Rlci5lbmNvZGUocyk7XG4gICAgdGhpcy53cml0ZVUzMihieXRlcy5ieXRlTGVuZ3RoKTtcbiAgICBpZiAoYnl0ZXMuYnl0ZUxlbmd0aCA+IDApIHRoaXMuI3B1c2goYnl0ZXMpO1xuICB9XG4gIGZpbmlzaCgpIHtcbiAgICBjb25zdCBvdXQgPSBuZXcgVWludDhBcnJheSh0aGlzLmxlbmd0aCk7XG4gICAgbGV0IG9mZiA9IDA7XG4gICAgZm9yIChjb25zdCBjIG9mIHRoaXMuY2h1bmtzKSB7XG4gICAgICBvdXQuc2V0KGMsIG9mZik7XG4gICAgICBvZmYgKz0gYy5ieXRlTGVuZ3RoO1xuICAgIH1cbiAgICBpZiAodGhpcy5oZWFkZXJSZXNlcnZlZCkge1xuICAgICAgbmV3IERhdGFWaWV3KG91dC5idWZmZXIpLnNldFVpbnQzMigwLCB0aGlzLmxlbmd0aCA+Pj4gMCwgdHJ1ZSk7XG4gICAgfVxuICAgIHJldHVybiBvdXQ7XG4gIH1cbn1cblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIENvbnZlbmllbmNlIGhlbHBlcnMgZm9yIHRoZSBjb21tb24gc2hhcGVzIGNvbnRpbnVpdHktcHJvdmlkZXIubWpzIG5lZWRzLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuLyoqIEVuY29kZSBhIHNpbmdsZSB2YWx1ZSBhcyBhIHRvcC1sZXZlbCBmcmFtZS4gKi9cbmV4cG9ydCBmdW5jdGlvbiBlbmNvZGVTaW5nbGVWYWx1ZUZyYW1lKHZhbHVlKSB7XG4gIHJldHVybiBlbmNvZGVGcmFtZShbdmFsdWVdKTtcbn1cblxuLyoqIEVuY29kZSBhbiBlbXB0eSAobm8tYXJnIC8gbm8tcmVzdWx0KSBmcmFtZS4gKi9cbmV4cG9ydCBmdW5jdGlvbiBlbmNvZGVFbXB0eUZyYW1lKCkge1xuICByZXR1cm4gbmV3IFVpbnQ4QXJyYXkoMCk7XG59XG4iLCAiLy8gSG9zdC1wcm92aWRlciByZWdpc3RyYXRpb24gZm9yIHRoZSBjb3VudGVyIGd1ZXN0J3MgY29udGludWl0eSArIEtWXG4vLyBpbXBvcnRzLlxuLy9cbi8vICMgU2ltcGxpZmllZCBXSVQgcmV0dXJucyAoZGVtbyBjb21wcm9taXNlKVxuLy9cbi8vIFRoZSBob3N0LWltcG9ydCByZXR1cm4gc2lnbmF0dXJlcyBpblxuLy8gYHdpdC9kZXBzL3dhc21vcy1jb250aW51aXR5L3tzdWJzdHJhdGUsa3Z9LndpdGAgYXJlIGN1cnJlbnRseSBgdTMyYFxuLy8gLyBgdTY0YCBzdGF0dXMgY29kZXMgcmF0aGVyIHRoYW4gYWdncmVnYXRlIGByZXN1bHQ8VCxFPmAgL1xuLy8gYG9wdGlvbjxUPmAgc2hhcGVzLiBTZWUgdGhvc2UgZmlsZXMgZm9yIHRoZSBjb2RlIHNlbWFudGljcyBhbmQgdGhlXG4vLyB3YXNtLWNtIGxpbWl0YXRpb24gbW90aXZhdGluZyB0aGUgY29sbGFwc2UuIFRoZSBjb25jcmV0ZSBlZmZlY3Rcbi8vIGhlcmUgaXMgdGhhdCB0aGlzIHJvdXRlcidzIHJldHVybiBjb2RlYyBpcyBtdWNoIHNpbXBsZXIgdGhhbiB0aGVcbi8vIG9yaWdpbmFsOiBubyBgVi5va2AgLyBgVi5lcnJgIC8gYFYuc29tZWAgLyBgVi5ub25lYCB3cmFwcGluZywgbm9cbi8vIEtWIHZhcmlhbnQgcmVjb3JkIG1hcnNoYWxsaW5nLiBFYWNoIHJvdXRlciBjYXNlIGp1c3QgY29uc3RydWN0cyBhXG4vLyBwcmltaXRpdmUgdTMyL3U2NCBDb21wb25lbnRWYWx1ZSBhbmQgcmV0dXJucyBpdC5cbi8vXG4vLyBUaGUgd2FzbWNtLXJ1bnRpbWUtZ3Vlc3QgQ00gaW50ZXJwcmV0ZXIsIHdoZW4gdGhlIGNvbXBvbmVudGl6ZWRcbi8vIGNvdW50ZXIgZ3Vlc3QgY2FsbHMgaW50byBhIFdJVC1pbXBvcnRlZCBob3N0IGZ1bmN0aW9uXG4vLyAoZS5nLiBgd2FzbW9zOmNvbnRpbnVpdHkvc3Vic3RyYXRlLnZlcmlmeS1hY3RpdmVgKSwgZW5jb2RlcyB0aGVcbi8vIGNhbGwncyBhcmd1bWVudHMgYXMgYSBjb2RlYyBgQ29tcG9uZW50VmFsdWVgIGZyYW1lIChzZWVcbi8vIGBzcmMvY29kZWMubWpzYCkgYW5kIGludm9rZXMgdGhlIEpTIGNsb3N1cmUgYm91bmQgdG9cbi8vIGB3YXNtb3M6aG9zdC9lbWJlZGRlci1jYWxsYmFja3NAMC4xLjA6Omhvc3QtY2FsbGAgd2l0aFxuLy8gICAgKHByb3ZpZGVySGFuZGxlLCBmdW5jSWR4LCBhcmdCeXRlcykgLT4gVWludDhBcnJheVxuLy8gVGhlIGBwcm92aWRlckhhbmRsZWAgY29tZXMgZnJvbSBgd2FzbWNtX3JlZ2lzdGVyX2hvc3RfcHJvdmlkZXJgXG4vLyAodmlhIGBkcml2ZXIucmVnaXN0ZXJIb3N0UHJvdmlkZXIoXCJ3YXNtb3M6Y29udGludWl0eS9zdWJzdHJhdGVAMC4xLjBcIiwgMSlgKTtcbi8vIGBmdW5jSWR4YCBpcyB0aGUgV0lULW9yZGVyIGluZGV4IG9mIHRoZSBmdW5jdGlvbiBvbiB0aGF0IGludGVyZmFjZS5cbi8vXG4vLyBUaGlzIG1vZHVsZSB3aXJlcyB0aGUgcHJvdmlkZXIgaGFuZGxlcyB0byBhIHJvdXRlciB0aGF0XG4vLyAgIDEuIGRlY29kZXMgYGFyZ0J5dGVzYCBpbnRvIENvbXBvbmVudFZhbHVlcyxcbi8vICAgMi4gdHJhbnNsYXRlcyB0aGVtIGludG8gdGhlIHNoYXBlIHRoZSB3YXNtb3MtaG9zdC1qcyBwcm90b2NvbFxuLy8gICAgICBjbGFzc2VzIGV4cGVjdCAoa2ViYWItY2FzZSBcdTIxOTIgY2FtZWxDYXNlLCBge3RhZyx2YWx9YCB2YXJpYW50cyksXG4vLyAgIDMuIGNhbGxzIHRoZSBpbXBsIG1ldGhvZCxcbi8vICAgNC4gY2xhc3NpZmllcyB0aGUgaW1wbCdzIHJldHVybiBpbnRvIHRoZSBhcHByb3ByaWF0ZSBzdGF0dXMgY29kZVxuLy8gICAgICBhbmQgZW5jb2RlcyBpdCBhcyBhIHByaW1pdGl2ZSB1MzIvdTY0IENvbXBvbmVudFZhbHVlLlxuLy9cbi8vIFRoaXMgaXMgdGhlIGNvZGVjLWZvcm1hdCBhbmFsb2d1ZSBvZiB3aGF0IHdpdC1qcy1iaW5kZ2VuJ3Ncbi8vIGBjcmVhdGVJbXBvcnRCYWdgIGRvZXMgZm9yIHRoZSBjYW5vbmljYWwtQUJJIHBhdGguIFRoZVxuLy8gd2l0LWpzLWJpbmRnZW4tZ2VuZXJhdGVkIGJpbmRpbmdzIHVuZGVyIGAuL2dlbmVyYXRlZC9gIHN0aWxsIHJpZGVcbi8vIGFsb25nIGZvciB0aGUgc2hhcGUtY2hlY2sgdGVzdCBhbmQgYXMgdHlwZS1yZWZlcmVuY2UgZG9jdW1lbnRhdGlvblxuLy8gKHRoZXkgc2hvdyB0aGUgV0lUIHByaW1pdGl2ZSByZXR1cm5zIGluIEpTIHRlcm1zKSwgYnV0IHRoZXkgZG9uJ3Rcbi8vIGdldCBpbnZva2VkIGF0IHJ1bnRpbWUgXHUyMDE0IHRoZSBydW50aW1lLWd1ZXN0IG5ldmVyIHNwZWFrcyBjYW5vbmljYWxcbi8vIEFCSSB0byB1cy5cbi8vXG4vLyBGdW5jdGlvbi1pbmRleCBvcmRlcmluZyBcdTIwMTQgTVVTVCBtYXRjaCB0aGUgdHJlZS1zaGFrZW4gcHJvamVjdGlvbiB0aGVcbi8vIHJ1bnRpbWUtZ3Vlc3QncyBDTSBpbnRlcnByZXRlciBhc3NpZ25zOyB0aGUgdHdvIG11c3QgYWdyZWUgYmVjYXVzZVxuLy8gYSBgcmVnaXN0ZXJIb3N0UHJvdmlkZXJgIGJpbmRzIGEgYmFnIG9mIE4gY2FsbGFibGUgc2xvdHMgcmVmZXJyZWRcbi8vIHRvIGJ5IG51bWVyaWMgaW5kZXggb25seSwgbm8gbmFtZS4gR3Vlc3QncyB0cmVlLXNoYWtlbiBpbXBvcnRzIChwZXJcbi8vIGB3YXNtLXRvb2xzIGNvbXBvbmVudCB3aXRgIG9uIHRoZSBjb3VudGVyIGNvbXBvbmVudCk6XG4vL1xuLy8gICB3YXNtb3M6Y29udGludWl0eS9zdWJzdHJhdGVAMC4xLjAgKDEgZnVuYyk6XG4vLyAgICAgMCA9IHZlcmlmeS1hY3RpdmVcbi8vXG4vLyAgIHdhc21vczpjb250aW51aXR5L2t2QDAuMS4wICgyIGZ1bmNzKTpcbi8vICAgICAwID0gY3JlYXRlLW5hbWVzcGFjZVxuLy8gICAgIDEgPSBhcHBseVxuLy9cbi8vIFRoZSBndWVzdCBkb2VzIE5PVCBpbXBvcnQgYGxvb2t1cC1vcGAgKHRoYXQgcGF0aCBpcyBob3N0LXNpZGVcbi8vIHJlY29uY2lsaWF0aW9uLCBub3QgZ3Vlc3Qtc2lkZSkuXG5cbmltcG9ydCB7XG4gIENvbnRpbnVpdHlLdlByb3RvY29sLFxuICBGZW5jZUd1YXJkLFxuICBLdlByb3RvY29sLFxuICBTdWJzdHJhdGVQcm90b2NvbCxcbn0gZnJvbSBcIkB0ZWdtZW50dW0vd2FzbW9zLWhvc3QtanMvbm9kZVwiO1xuXG5pbXBvcnQge1xuICBkZWNvZGVGcmFtZSxcbiAgZW5jb2RlRnJhbWUsXG59IGZyb20gXCIuL2NvZGVjLm1qc1wiO1xuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gRnVsbHktcXVhbGlmaWVkIFdJVCBpbnRlcmZhY2UgaWRlbnRpZmllcnMuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG5jb25zdCBTVUJTVFJBVEVfSUZBQ0UgPSBcIndhc21vczpjb250aW51aXR5L3N1YnN0cmF0ZUAwLjEuMFwiO1xuY29uc3QgS1ZfSUZBQ0UgPSBcIndhc21vczpjb250aW51aXR5L2t2QDAuMS4wXCI7XG4vLyBgdHlwZXNgIGlzIGEgdHlwZS1vbmx5IGludGVyZmFjZSAocmVjb3Jkcy92YXJpYW50cy9lbnVtcyksIG5vXG4vLyBmdW5jdGlvbnMuIFRoZSBydW50aW1lLWd1ZXN0IENNIGxpbmtlciBzdGlsbCByZXF1aXJlcyBpdCB0byBhcHBlYXJcbi8vIG9uIHRoZSBpbXBvcnRzIGZyYW1lIFx1MjAxNCB3ZSByZWdpc3RlciBhIHplcm8tZnVuY3Rpb24gcHJvdmlkZXIgdGhhdFxuLy8gdGhlIGd1ZXN0IG5ldmVyIGRpc3BhdGNoZXMgaW50byAocGFyaXR5IHdpdGggdGhlIHNhbmR3aWNoIGZpeHR1cmUnc1xuLy8gYHdhc2k6aW8vcG9sbEAwLjIuM2Agc2xvdCwgd2hpY2ggaXMgYWxzbyBhIG1hcmtlciByZWdpc3RyYXRpb24pLlxuY29uc3QgVFlQRVNfSUZBQ0UgPSBcIndhc21vczpjb250aW51aXR5L3R5cGVzQDAuMS4wXCI7XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBTdGF0dXMtY29kZSB0YWJsZXMgXHUyMDE0IE1VU1QgbWF0Y2ggdGhlIFdJVCBgLy8vYCBkb2MtY29tbWVudHMgaW5cbi8vIGB3aXQvZGVwcy93YXNtb3MtY29udGludWl0eS97c3Vic3RyYXRlLGt2fS53aXRgLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuLy8gd2FzbW9zOmNvbnRpbnVpdHkva3YjY3JlYXRlLW5hbWVzcGFjZVxuY29uc3QgQ05TX09LID0gMDtcbmNvbnN0IENOU19VTktOT1dOX05BTUVTUEFDRSA9IDE7XG5jb25zdCBDTlNfSU5URVJOQUwgPSAyO1xuXG4vLyB3YXNtb3M6Y29udGludWl0eS9rdiNhcHBseVxuY29uc3QgQVBQTFlfQ09NTUlUVEVEID0gMDtcbmNvbnN0IEFQUExZX1JFSkVDVEVEID0gMTtcbmNvbnN0IEFQUExZX1VOQ0VSVEFJTiA9IDI7XG5jb25zdCBBUFBMWV9FUlJPUiA9IDM7XG5cbi8vIHdhc21vczpjb250aW51aXR5L3N1YnN0cmF0ZSN2ZXJpZnktYWN0aXZlXG4vLyAwID0gbm90LWFjdGl2ZTsgbm9uLXplcm8gPSByYXcgZ2VuZXJhdGlvbiArIDEgKHRoZSBob3N0IG9mZnNldHMgYnlcbi8vIDEgc28gYSBib290c3RyYXBwZWQgZ2VuZXJhdGlvbiB2YWx1ZSBvZiAwIGlzIGRpc3Rpbmd1aXNoYWJsZSBmcm9tXG4vLyB0aGUgZmF1bHQgc2VudGluZWwpLiBUaGUgZ3Vlc3Qgc3VidHJhY3RzIDEgb24gcmVjZWlwdC5cbmNvbnN0IFZBX05PVF9BQ1RJVkUgPSAwbjtcblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIENvbXBvbmVudFZhbHVlIGhlbHBlcnMuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG5jb25zdCBWID0ge1xuICB1MzI6IChuKSA9PiAoeyB0YWc6IFwidTMyXCIsIHZhbDogbiA+Pj4gMCB9KSxcbiAgdTY0OiAobikgPT4gKHsgdGFnOiBcInU2NFwiLCB2YWw6IHR5cGVvZiBuID09PSBcImJpZ2ludFwiID8gbiA6IEJpZ0ludChuKSB9KSxcbiAgc3RyaW5nOiAocykgPT4gKHsgdGFnOiBcInN0cmluZ1wiLCB2YWw6IHMgfSksXG4gIGxpc3Q6IChpdGVtcykgPT4gKHsgdGFnOiBcImxpc3RcIiwgaXRlbXMgfSksXG4gIG9wdGlvbjogKHBheWxvYWQpID0+ICh7IHRhZzogXCJvcHRpb25cIiwgcGF5bG9hZCB9KSxcbiAgcmVjb3JkOiAoZmllbGRzKSA9PiAoeyB0YWc6IFwicmVjb3JkXCIsIGZpZWxkcyB9KSxcbiAgdmFyaWFudDogKGNhc2VzLCBjYXNlTmFtZSwgcGF5bG9hZCkgPT4ge1xuICAgIGNvbnN0IGNhc2VJbmRleCA9IGNhc2VzLmluZGV4T2YoY2FzZU5hbWUpO1xuICAgIGlmIChjYXNlSW5kZXggPCAwKSB0aHJvdyBuZXcgRXJyb3IoYHZhcmlhbnQ6IHVua25vd24gY2FzZSAnJHtjYXNlTmFtZX0nIChjYXNlczogJHtjYXNlcy5qb2luKFwiLCBcIil9KWApO1xuICAgIHJldHVybiB7IHRhZzogXCJ2YXJpYW50XCIsIGNhc2U6IGNhc2VOYW1lLCBjYXNlSW5kZXgsIHBheWxvYWQgfTtcbiAgfSxcbn07XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBEZWNvZGVkLWZyYW1lIGhlbHBlcnMgKGFyZy1zaWRlIG9ubHkgXHUyMDE0IHRoZSBzb2xlIHNpZGUgdGhhdCBzdGlsbFxuLy8gbmVlZHMgdG8gbG9vayBpbnNpZGUgY29tcG91bmQgdmFsdWVzIHVuZGVyIHRoZSBzaW1wbGlmaWVkIHJldHVyblxuLy8gc2hhcGUpLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuZnVuY3Rpb24gZXhwZWN0KHYsIHRhZykge1xuICBpZiAoIXYgfHwgdi50YWcgIT09IHRhZykge1xuICAgIHRocm93IG5ldyBFcnJvcihgZXhwZWN0ZWQgdmFsdWUgdGFnICcke3RhZ30nLCBnb3QgJHtKU09OLnN0cmluZ2lmeSh2Py50YWcpfWApO1xuICB9XG4gIHJldHVybiB2O1xufVxuXG5mdW5jdGlvbiBnZXRSZWNvcmRGaWVsZChyZWNvcmRWYWwsIG5hbWUpIHtcbiAgY29uc3QgcmVjID0gZXhwZWN0KHJlY29yZFZhbCwgXCJyZWNvcmRcIik7XG4gIGNvbnN0IGVudHJ5ID0gcmVjLmZpZWxkcy5maW5kKChbbl0pID0+IG4gPT09IG5hbWUpO1xuICBpZiAoIWVudHJ5KSB0aHJvdyBuZXcgRXJyb3IoYHJlY29yZCBtaXNzaW5nIGZpZWxkICcke25hbWV9JyAoaGF2ZTogJHtyZWMuZmllbGRzLm1hcCgoW25dKSA9PiBuKS5qb2luKFwiLCBcIil9KWApO1xuICByZXR1cm4gZW50cnlbMV07XG59XG5cbmZ1bmN0aW9uIHJlYWRPcHRpb24ob3B0VmFsKSB7XG4gIGNvbnN0IG9wdCA9IGV4cGVjdChvcHRWYWwsIFwib3B0aW9uXCIpO1xuICByZXR1cm4gb3B0LnBheWxvYWQ7IC8vIHVuZGVmaW5lZCBmb3Igbm9uZTsgdGhlIGlubmVyIHZhbHVlIGZvciBzb21lXG59XG5cbmZ1bmN0aW9uIHJlYWRTdHJpbmcodikge1xuICByZXR1cm4gZXhwZWN0KHYsIFwic3RyaW5nXCIpLnZhbDtcbn1cblxuZnVuY3Rpb24gcmVhZExpc3RPZlU4KHYpIHtcbiAgY29uc3QgbCA9IGV4cGVjdCh2LCBcImxpc3RcIik7XG4gIGNvbnN0IG91dCA9IG5ldyBVaW50OEFycmF5KGwuaXRlbXMubGVuZ3RoKTtcbiAgZm9yIChsZXQgaSA9IDA7IGkgPCBsLml0ZW1zLmxlbmd0aDsgaSsrKSB7XG4gICAgY29uc3QgaXRlbSA9IGwuaXRlbXNbaV07XG4gICAgaWYgKGl0ZW0udGFnID09PSBcInU4XCIpIG91dFtpXSA9IGl0ZW0udmFsICYgMHhmZjtcbiAgICBlbHNlIGlmIChpdGVtLnRhZyA9PT0gXCJzOFwiKSBvdXRbaV0gPSBpdGVtLnZhbCAmIDB4ZmY7XG4gICAgZWxzZSB0aHJvdyBuZXcgRXJyb3IoYGxpc3Q8dTg+OiBpdGVtICR7aX0gdGFnPSR7aXRlbS50YWd9LCBleHBlY3RlZCAndTgnYCk7XG4gIH1cbiAgcmV0dXJuIG91dDtcbn1cblxuZnVuY3Rpb24gZGVjb2RlS3ZPcChvcFZhbCkge1xuICBjb25zdCByZWMgPSBleHBlY3Qob3BWYWwsIFwicmVjb3JkXCIpO1xuICBjb25zdCBpZCA9IHJlYWRTdHJpbmcoZ2V0UmVjb3JkRmllbGQocmVjLCBcImlkXCIpKTtcbiAgY29uc3QgaWRlbXBvdGVuY3lPcHQgPSByZWFkT3B0aW9uKGdldFJlY29yZEZpZWxkKHJlYywgXCJpZGVtcG90ZW5jeS1rZXlcIikpO1xuICBjb25zdCBpZGVtcG90ZW5jeUtleSA9IGlkZW1wb3RlbmN5T3B0ID09PSB1bmRlZmluZWQgPyB1bmRlZmluZWQgOiByZWFkU3RyaW5nKGlkZW1wb3RlbmN5T3B0KTtcbiAgY29uc3Qga2luZFZhciA9IGV4cGVjdChnZXRSZWNvcmRGaWVsZChyZWMsIFwia2luZFwiKSwgXCJ2YXJpYW50XCIpO1xuICBsZXQga2luZDtcbiAgc3dpdGNoIChraW5kVmFyLmNhc2UpIHtcbiAgICBjYXNlIFwiZ2V0XCI6XG4gICAgICBraW5kID0ge1xuICAgICAgICB0YWc6IFwiZ2V0XCIsXG4gICAgICAgIHZhbDoge1xuICAgICAgICAgIG5hbWVzcGFjZTogcmVhZFN0cmluZyhnZXRSZWNvcmRGaWVsZChraW5kVmFyLnBheWxvYWQsIFwibmFtZXNwYWNlXCIpKSxcbiAgICAgICAgICBrZXk6IHJlYWRTdHJpbmcoZ2V0UmVjb3JkRmllbGQoa2luZFZhci5wYXlsb2FkLCBcImtleVwiKSksXG4gICAgICAgIH0sXG4gICAgICB9O1xuICAgICAgYnJlYWs7XG4gICAgY2FzZSBcInB1dFwiOlxuICAgICAga2luZCA9IHtcbiAgICAgICAgdGFnOiBcInB1dFwiLFxuICAgICAgICB2YWw6IHtcbiAgICAgICAgICBuYW1lc3BhY2U6IHJlYWRTdHJpbmcoZ2V0UmVjb3JkRmllbGQoa2luZFZhci5wYXlsb2FkLCBcIm5hbWVzcGFjZVwiKSksXG4gICAgICAgICAga2V5OiByZWFkU3RyaW5nKGdldFJlY29yZEZpZWxkKGtpbmRWYXIucGF5bG9hZCwgXCJrZXlcIikpLFxuICAgICAgICAgIHZhbHVlOiByZWFkTGlzdE9mVTgoZ2V0UmVjb3JkRmllbGQoa2luZFZhci5wYXlsb2FkLCBcInZhbHVlXCIpKSxcbiAgICAgICAgfSxcbiAgICAgIH07XG4gICAgICBicmVhaztcbiAgICBjYXNlIFwiZGVsZXRlXCI6XG4gICAgICBraW5kID0ge1xuICAgICAgICB0YWc6IFwiZGVsZXRlXCIsXG4gICAgICAgIHZhbDoge1xuICAgICAgICAgIG5hbWVzcGFjZTogcmVhZFN0cmluZyhnZXRSZWNvcmRGaWVsZChraW5kVmFyLnBheWxvYWQsIFwibmFtZXNwYWNlXCIpKSxcbiAgICAgICAgICBrZXk6IHJlYWRTdHJpbmcoZ2V0UmVjb3JkRmllbGQoa2luZFZhci5wYXlsb2FkLCBcImtleVwiKSksXG4gICAgICAgIH0sXG4gICAgICB9O1xuICAgICAgYnJlYWs7XG4gICAgZGVmYXVsdDpcbiAgICAgIHRocm93IG5ldyBFcnJvcihga3Ytb3Aua2luZDogdW5rbm93biBjYXNlICcke2tpbmRWYXIuY2FzZX0nYCk7XG4gIH1cbiAgcmV0dXJuIHsgaWQsIGlkZW1wb3RlbmN5S2V5LCBraW5kIH07XG59XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBSZXR1cm4tc3RhdHVzIGNsYXNzaWZpZXJzLiBUaGUgd2FzbW9zLWhvc3QtanMgcHJvdG9jb2wgY2xhc3NlcyBzdGlsbFxuLy8gcmV0dXJuIHRoZWlyIHJpY2ggYHsgdGFnLCB2YWwgfWAgdmFyaWFudCBzaGFwZXMgaW50ZXJuYWxseTsgd2Vcbi8vIGNsYXNzaWZ5IGF0IHRoaXMgcm91dGVyIGJvdW5kYXJ5IGludG8gdGhlIHByaW1pdGl2ZSB1MzIvdTY0XG4vLyBDb21wb25lbnRWYWx1ZSB0aGUgV0lUIG5vdyBkZWNsYXJlcy4gV2hlbiB0aGUgbmF0dXJhbCBzaWduYXR1cmVzXG4vLyBhcmUgcmVzdG9yZWQsIHRoaXMgcm91dGVyIHJlZ2FpbnMgdGhlIGFnZ3JlZ2F0ZSBlbmNvZGVycyBcdTIwMTQgbm9uZSBvZlxuLy8gdGhlIGltcGwgY29kZSBuZWVkcyB0byBjaGFuZ2UuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG4vKiogQ2xhc3NpZnkgYSBgY3JlYXRlTmFtZXNwYWNlYCByZXR1cm4gaW50byB0aGUgV0lUIHUzMiBjb2RlLiAqL1xuZnVuY3Rpb24gY2xhc3NpZnlDcmVhdGVOYW1lc3BhY2UocmVzdWx0KSB7XG4gIGlmIChyZXN1bHQudGFnID09PSBcIm9rXCIpIHJldHVybiBDTlNfT0s7XG4gIGlmIChyZXN1bHQudmFsPy50YWcgPT09IFwidW5rbm93bi1uYW1lc3BhY2VcIikgcmV0dXJuIENOU19VTktOT1dOX05BTUVTUEFDRTtcbiAgcmV0dXJuIENOU19JTlRFUk5BTDtcbn1cblxuLyoqIENsYXNzaWZ5IGFuIGBhcHBseWAgcmV0dXJuIGludG8gdGhlIFdJVCB1MzIgY29kZS4gKi9cbmZ1bmN0aW9uIGNsYXNzaWZ5QXBwbHkocmVzdWx0KSB7XG4gIGlmIChyZXN1bHQudGFnID09PSBcImVyclwiKSByZXR1cm4gQVBQTFlfRVJST1I7XG4gIGNvbnN0IG91dGNvbWUgPSByZXN1bHQudmFsO1xuICBzd2l0Y2ggKG91dGNvbWUudGFnKSB7XG4gICAgY2FzZSBcImNvbW1pdHRlZFwiOiByZXR1cm4gQVBQTFlfQ09NTUlUVEVEO1xuICAgIGNhc2UgXCJyZWplY3RlZFwiOiAgcmV0dXJuIEFQUExZX1JFSkVDVEVEO1xuICAgIGNhc2UgXCJ1bmNlcnRhaW5cIjogcmV0dXJuIEFQUExZX1VOQ0VSVEFJTjtcbiAgICBkZWZhdWx0OiByZXR1cm4gQVBQTFlfRVJST1I7XG4gIH1cbn1cblxuLyoqXG4gKiBFbmNvZGUgYSBgdmVyaWZ5QWN0aXZlYCByZXR1cm4gaW50byB0aGUgV0lUIHU2NC5cbiAqXG4gKiBUaGUgaW1wbCBzdGlsbCByZXR1cm5zIGB7IHRhZzogJ29rJyB8ICdlcnInLCB2YWw6IC4uLiB9YC4gQ29udHJhY3Q6XG4gKiAgIGVyciAgICAgICAgICAgICAgICAgICAgICAgICAgIC0+IDBuXG4gKiAgIG9rKEdlbmVyYXRpb257dmFsdWU6IHJhd30pICAgIC0+IHJhdyArIDEgKHRoZSBvZmZzZXQgdGhlIGd1ZXN0XG4gKiAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgIHN1YnRyYWN0cyB0byByZWNvdmVyIHJhdylcbiAqIGByYXcgPT09IHU2NDo6TUFYYCAoYXN0cm9ub21pY2FsbHkgdW5yZWFjaGFibGUpIGNvbGxhcHNlcyB0byAwblxuICogcmF0aGVyIHRoYW4gd3JhcHBpbmcgYXJvdW5kLlxuICovXG5mdW5jdGlvbiBlbmNvZGVWZXJpZnlBY3RpdmUocmVzdWx0KSB7XG4gIGlmIChyZXN1bHQudGFnICE9PSBcIm9rXCIpIHJldHVybiBWQV9OT1RfQUNUSVZFO1xuICBjb25zdCByYXcgPSBCaWdJbnQocmVzdWx0LnZhbC52YWx1ZSk7XG4gIGNvbnN0IE1BWF9VNjQgPSAoMW4gPDwgNjRuKSAtIDFuO1xuICBpZiAocmF3ID09PSBNQVhfVTY0KSByZXR1cm4gVkFfTk9UX0FDVElWRTtcbiAgcmV0dXJuIHJhdyArIDFuO1xufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gUm91dGVyIGZhY3Rvcmllcy5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG5cbmZ1bmN0aW9uIG1ha2VTdWJzdHJhdGVSb3V0ZXIoc3Vic3RyYXRlKSB7XG4gIC8vIFRyZWUtc2hha2VuIHNsb3Q6IDA9dmVyaWZ5LWFjdGl2ZVxuICByZXR1cm4gKGZ1bmNJZHgsIGFyZ0J5dGVzKSA9PiB7XG4gICAgY29uc3QgYXJncyA9IGRlY29kZUZyYW1lKGFyZ0J5dGVzKTtcbiAgICBzd2l0Y2ggKGZ1bmNJZHgpIHtcbiAgICAgIGNhc2UgMDoge1xuICAgICAgICAvLyB2ZXJpZnktYWN0aXZlKCkgLT4gdTY0XG4gICAgICAgIHZvaWQgYXJncztcbiAgICAgICAgY29uc3QgcmVzdWx0ID0gc3Vic3RyYXRlLnZlcmlmeUFjdGl2ZSgpO1xuICAgICAgICByZXR1cm4gZW5jb2RlRnJhbWUoW1YudTY0KGVuY29kZVZlcmlmeUFjdGl2ZShyZXN1bHQpKV0pO1xuICAgICAgfVxuICAgICAgZGVmYXVsdDpcbiAgICAgICAgdGhyb3cgbmV3IEVycm9yKGBzdWJzdHJhdGU6IG5vIGZ1bmN0aW9uIGF0IHNsb3QgJHtmdW5jSWR4fWApO1xuICAgIH1cbiAgfTtcbn1cblxuZnVuY3Rpb24gbWFrZUNvbnRpbnVpdHlLdlJvdXRlcihrdlByb3RvY29sKSB7XG4gIC8vIFRyZWUtc2hha2VuIHNsb3RzOiAwPWNyZWF0ZS1uYW1lc3BhY2UsIDE9YXBwbHlcbiAgcmV0dXJuIChmdW5jSWR4LCBhcmdCeXRlcykgPT4ge1xuICAgIGNvbnN0IGFyZ3MgPSBkZWNvZGVGcmFtZShhcmdCeXRlcyk7XG4gICAgc3dpdGNoIChmdW5jSWR4KSB7XG4gICAgICBjYXNlIDA6IHtcbiAgICAgICAgLy8gY3JlYXRlLW5hbWVzcGFjZShuYW1lc3BhY2U6IHN0cmluZykgLT4gdTMyXG4gICAgICAgIGNvbnN0IG5zID0gcmVhZFN0cmluZyhhcmdzWzBdKTtcbiAgICAgICAgY29uc3QgcmVzdWx0ID0ga3ZQcm90b2NvbC5jcmVhdGVOYW1lc3BhY2UobnMpO1xuICAgICAgICByZXR1cm4gZW5jb2RlRnJhbWUoW1YudTMyKGNsYXNzaWZ5Q3JlYXRlTmFtZXNwYWNlKHJlc3VsdCkpXSk7XG4gICAgICB9XG4gICAgICBjYXNlIDE6IHtcbiAgICAgICAgLy8gYXBwbHkob3A6IGt2LW9wKSAtPiB1MzJcbiAgICAgICAgY29uc3Qgb3AgPSBkZWNvZGVLdk9wKGFyZ3NbMF0pO1xuICAgICAgICBjb25zdCByZXN1bHQgPSBrdlByb3RvY29sLmFwcGx5KG9wKTtcbiAgICAgICAgcmV0dXJuIGVuY29kZUZyYW1lKFtWLnUzMihjbGFzc2lmeUFwcGx5KHJlc3VsdCkpXSk7XG4gICAgICB9XG4gICAgICBkZWZhdWx0OlxuICAgICAgICB0aHJvdyBuZXcgRXJyb3IoYGNvbnRpbnVpdHkva3Y6IG5vIGZ1bmN0aW9uIGF0IHNsb3QgJHtmdW5jSWR4fWApO1xuICAgIH1cbiAgfTtcbn1cblxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cbi8vIEhvbGRvdXQtMy41IG1lbW9yeS1tb2RlIGF0dGFjaCBcdTIwMTQgZGlyZWN0IHJhdy1leHRlcm4gY2FsbC4gVGhlIGxvYWRlclxuLy8gYXQgfi9naXQvd2l0LWpzLWJpbmRnZW4vZXhhbXBsZXMvd2FzbW9zLWVtYmVkZGVyL3NyYy93YXNtY20tcnVudGltZS1ndWVzdC1sb2FkZXIubWpzXG4vLyBkb2VzIG5vdCBleHBvc2UgYSB3cmFwcGVyIGZvciBgd2FzbWNtX2hvc3RfcHJvdmlkZXJfYXR0YWNoX21lbW9yeWBcbi8vIHlldDsgY2FsbCB0aGUgdW5kZXJseWluZyBDLUFCSSBleHBvcnQgZGlyZWN0bHkgdmlhIGBkcml2ZXIuZXhgLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuY29uc3QgU1RSSU5HX0VOQ09ESU5HX1VURjggPSAwO1xuXG4vLyBTZW50aW5lbCBoYW5kbGVzIFx1MjAxNCBvcGFxdWUgdG8gdGhlIHJ1bnRpbWUtZ3Vlc3QuIFRoZSByb3V0ZXJzIHJlZ2lzdGVyZWRcbi8vIHZpYSBgZW1iZWRkZXJDYWxsYmFja3MucmVnaXN0ZXJSb3V0ZXJgIGRvbid0IGRpc2FtYmlndWF0ZSBtZW1vcnkgL1xuLy8gcmVhbGxvYyBieSBoYW5kbGUgdmFsdWUgdG9kYXkgKHRoZXJlJ3MgZXhhY3RseSBvbmUgZ3Vlc3QgaW5zdGFuY2UgaW5cbi8vIHRoaXMgZml4dHVyZSksIHNvIGFueSBub24temVybyB1NjQgc2F0aXNmaWVzIHRoZSBndWVzdCdzIHN0YXNoLlxuY29uc3QgU0VOVElORUxfTUVNT1JZX0hBTkRMRSA9IDFuO1xuY29uc3QgU0VOVElORUxfUkVBTExPQ19IQU5ETEUgPSAxbjtcblxuZnVuY3Rpb24gYXR0YWNoSG9zdFByb3ZpZGVyTWVtb3J5KGRyaXZlciwgcHJvdmlkZXJIYW5kbGUpIHtcbiAgY29uc3QgZXJyUHRyID0gZHJpdmVyLmFsbG9jKDE2LCA0KTtcbiAgdHJ5IHtcbiAgICBuZXcgVWludDhBcnJheShkcml2ZXIubWVtLm1lbW9yeS5idWZmZXIsIGVyclB0ciwgMTYpLmZpbGwoMCk7XG4gICAgY29uc3Qgb2sgPSBkcml2ZXIuZXgud2FzbWNtX2hvc3RfcHJvdmlkZXJfYXR0YWNoX21lbW9yeShcbiAgICAgIHByb3ZpZGVySGFuZGxlID4+PiAwLFxuICAgICAgU0VOVElORUxfTUVNT1JZX0hBTkRMRSxcbiAgICAgIFNFTlRJTkVMX1JFQUxMT0NfSEFORExFLFxuICAgICAgU1RSSU5HX0VOQ09ESU5HX1VURjgsXG4gICAgICBlcnJQdHIsXG4gICAgKTtcbiAgICBpZiAob2sgPT09IDApIHtcbiAgICAgIGNvbnN0IGR2ID0gbmV3IERhdGFWaWV3KGRyaXZlci5tZW0ubWVtb3J5LmJ1ZmZlcik7XG4gICAgICBjb25zdCB0YWcgPSBkdi5nZXRVaW50MzIoZXJyUHRyLCB0cnVlKTtcbiAgICAgIGNvbnN0IG1zZ0xlbiA9IGR2LmdldFVpbnQzMihlcnJQdHIgKyA0LCB0cnVlKTtcbiAgICAgIGNvbnN0IG1zZ1B0ciA9IGR2LmdldFVpbnQzMihlcnJQdHIgKyA4LCB0cnVlKTtcbiAgICAgIGNvbnN0IG1zZyA9IG1zZ0xlbiA+IDAgJiYgbXNnUHRyICE9PSAwXG4gICAgICAgID8gbmV3IFRleHREZWNvZGVyKFwidXRmLThcIikuZGVjb2RlKG5ldyBVaW50OEFycmF5KGRyaXZlci5tZW0ubWVtb3J5LmJ1ZmZlciwgbXNnUHRyLCBtc2dMZW4pKVxuICAgICAgICA6IFwiKG5vIG1lc3NhZ2UpXCI7XG4gICAgICB0aHJvdyBuZXcgRXJyb3IoYHdhc21jbV9ob3N0X3Byb3ZpZGVyX2F0dGFjaF9tZW1vcnkgZmFpbGVkICh0YWc9JHt0YWd9KTogJHttc2d9YCk7XG4gICAgfVxuICB9IGZpbmFsbHkge1xuICAgIGRyaXZlci5mcmVlKGVyclB0ciwgMTYpO1xuICB9XG59XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBQdWJsaWMgZW50cnkuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuXG4vKipcbiAqIFJlZ2lzdGVyIHRoZSBjb3VudGVyIGd1ZXN0J3MgY29udGludWl0eSArIEtWIGhvc3QgcHJvdmlkZXJzIHdpdGggYVxuICogYm9vdGVkIHJ1bnRpbWUtZ3Vlc3QgZHJpdmVyLiBSZXR1cm5zIHRoZSByYXcgcHJvdmlkZXIgaGFuZGxlcyArIHRoZVxuICogdW5kZXJseWluZyBwcm90b2NvbCBpbnN0YW5jZXMgc28gdGhlIGhhcm5lc3MgY2FuIGRyaXZlIHRoZW0uXG4gKlxuICogQHBhcmFtIHtvYmplY3R9IHBhcmFtc1xuICogQHBhcmFtIHtpbXBvcnQoXCIuL3dhc21jbS1ydW50aW1lLWd1ZXN0LWxvYWRlci5tanNcIikuUnVudGltZUd1ZXN0RHJpdmVyfSBwYXJhbXMuZHJpdmVyXG4gKiBAcGFyYW0ge29iamVjdH0gcGFyYW1zLmVtYmVkZGVyQ2FsbGJhY2tzIC0gYC4uLy4uLy4uLi9lbWJlZGRlci1jYWxsYmFja3MtaW1wbC5tanNgXG4gKiBAcGFyYW0ge29iamVjdH0gcGFyYW1zLndvcmtsb2FkSWQgLSBgeyBoaWdoOiBiaWdpbnQsIGxvdzogYmlnaW50IH1gIG1hdGNoaW5nIHRoZSBndWVzdCdzIGhhcmRjb2RlZCBpZFxuICogQHBhcmFtIHtvYmplY3R9IFtwYXJhbXMuaW5pdGlhbEdlbmVyYXRpb25dIC0gYHsgdmFsdWU6IGJpZ2ludCB9YDsgZGVmYXVsdHMgdG8gYHsgdmFsdWU6IDBuIH1gXG4gKi9cbmV4cG9ydCBmdW5jdGlvbiByZWdpc3RlckNvbnRpbnVpdHlQcm92aWRlcnMoe1xuICBkcml2ZXIsXG4gIGVtYmVkZGVyQ2FsbGJhY2tzLFxuICB3b3JrbG9hZElkLFxuICBpbml0aWFsR2VuZXJhdGlvbiA9IHsgdmFsdWU6IDBuIH0sXG59KSB7XG4gIGNvbnN0IGt2QmFja2VuZCA9IG5ldyBLdlByb3RvY29sKCk7XG4gIGNvbnN0IGZlbmNlID0gbmV3IEZlbmNlR3VhcmQod29ya2xvYWRJZCwgaW5pdGlhbEdlbmVyYXRpb24pO1xuICBjb25zdCBzdWJzdHJhdGUgPSBuZXcgU3Vic3RyYXRlUHJvdG9jb2woeyBmZW5jZSB9KTtcbiAgY29uc3Qga3ZQcm90b2NvbCA9IG5ldyBDb250aW51aXR5S3ZQcm90b2NvbCh7IGt2OiBrdkJhY2tlbmQgfSk7XG5cbiAgLy8gRnVuYyBjb3VudHMgcmVmbGVjdCB0aGUgZ3Vlc3QncyB0cmVlLXNoYWtlbiBpbXBvcnRzIChzZWUgcm91dGVyXG4gIC8vIGNvbW1lbnRzIGFib3ZlKTogc3Vic3RyYXRlPXt2ZXJpZnktYWN0aXZlfSwga3Y9e2NyZWF0ZS1uYW1lc3BhY2UsIGFwcGx5fS5cbiAgY29uc3Qgc3Vic3RyYXRlSGFuZGxlID0gZHJpdmVyLnJlZ2lzdGVySG9zdFByb3ZpZGVyKFNVQlNUUkFURV9JRkFDRSwgMSk7XG4gIGNvbnN0IGt2SGFuZGxlID0gZHJpdmVyLnJlZ2lzdGVySG9zdFByb3ZpZGVyKEtWX0lGQUNFLCAyKTtcbiAgY29uc3QgdHlwZXNIYW5kbGUgPSBkcml2ZXIucmVnaXN0ZXJIb3N0UHJvdmlkZXIoVFlQRVNfSUZBQ0UsIDApO1xuXG4gIC8vIEhvbGRvdXQtMy41IG1lbW9yeS1tb2RlOiBhdHRhY2ggbWVtb3J5IGNvbnRleHQgdG8gYW55IHByb3ZpZGVyXG4gIC8vIHRoYXQgc3BlYWtzIG1lbW9yeS1tb2RlIGxlYXZlcyAoc3RyaW5ncywgbGlzdHMpLiBTdWJzdHJhdGUncyBzb2xlXG4gIC8vIHJlbWFpbmluZyBmdW5jICh2ZXJpZnktYWN0aXZlKSBpcyBzY2FsYXItb25seSwgc28gaXQgZG9lc24ndCBuZWVkXG4gIC8vIG9uZS4gS1YncyBjcmVhdGUtbmFtZXNwYWNlKHN0cmluZykgYW5kIGFwcGx5KGt2LW9wIHdpdGggc3RyaW5nXG4gIC8vIGZpZWxkcykgYm90aCB0cmlwIHRoZSB0cmFtcG9saW5lJ3MgbWVtb3J5LW1vZGUgd2FsbCB3aXRob3V0IHRoaXMuXG4gIC8vIFRoZSB1NjQgaGFuZGxlcyBhcmUgb3BhcXVlIHRvIHRoZSBydW50aW1lLWd1ZXN0IFx1MjAxNCBpdCBzdGFzaGVzIHRoZW1cbiAgLy8gYW5kIGhhbmRzIHRoZW0gYmFjayB0aHJvdWdoIGhvc3QtY2FsbCBzbyB0aGUgSlMgcm91dGVyIGNhbiBsb29rXG4gIC8vIHVwIFwid2hpY2ggbWVtb3J5IC8gd2hpY2ggcmVhbGxvY1wiIGl0IHNob3VsZCByZWFkIGZyb20gLyBjYWxsLlxuICAvLyBTaW5jZSB3ZSBvcGVyYXRlIGluIHRoZSBydW50aW1lLWd1ZXN0J3Mgb3duIGxpbmVhciBtZW1vcnksIHVzaW5nXG4gIC8vIGEgc2VudGluZWwgaGFuZGxlIHZhbHVlIG9mIDEgaXMgZmluZSBcdTIwMTQgdGhlIHJvdXRlciBkb2Vzbid0XG4gIC8vIGRpc2FtYmlndWF0ZS5cbiAgYXR0YWNoSG9zdFByb3ZpZGVyTWVtb3J5KGRyaXZlciwga3ZIYW5kbGUpO1xuXG4gIGVtYmVkZGVyQ2FsbGJhY2tzLnJlZ2lzdGVyUm91dGVyKHN1YnN0cmF0ZUhhbmRsZSwgbWFrZVN1YnN0cmF0ZVJvdXRlcihzdWJzdHJhdGUpKTtcbiAgZW1iZWRkZXJDYWxsYmFja3MucmVnaXN0ZXJSb3V0ZXIoa3ZIYW5kbGUsIG1ha2VDb250aW51aXR5S3ZSb3V0ZXIoa3ZQcm90b2NvbCkpO1xuXG4gIHJldHVybiB7XG4gICAgaW1wb3J0czogW1xuICAgICAgeyBpbnRlcmZhY2VOYW1lOiBTVUJTVFJBVEVfSUZBQ0UsIHByb3ZpZGVySGFuZGxlOiBzdWJzdHJhdGVIYW5kbGUgfSxcbiAgICAgIHsgaW50ZXJmYWNlTmFtZTogS1ZfSUZBQ0UsIHByb3ZpZGVySGFuZGxlOiBrdkhhbmRsZSB9LFxuICAgICAgeyBpbnRlcmZhY2VOYW1lOiBUWVBFU19JRkFDRSwgcHJvdmlkZXJIYW5kbGU6IHR5cGVzSGFuZGxlIH0sXG4gICAgXSxcbiAgICBzdWJzdHJhdGUsXG4gICAga3ZQcm90b2NvbCxcbiAgICBrdkJhY2tlbmQsXG4gICAgZmVuY2UsXG4gICAgc3Vic3RyYXRlSGFuZGxlLFxuICAgIGt2SGFuZGxlLFxuICAgIHR5cGVzSGFuZGxlLFxuICB9O1xufVxuIiwgIi8vIEJyb3dzZXIgKGNocm9taXVtKSBzb3VyY2Utc2lkZSBoYXJuZXNzIGZvciB0aGUgUGhhc2UgNCBjcm9zcy1ydW50aW1lXG4vLyBmcmVlemUvcmVzdG9yZSBoYW5kb2ZmIGRlbW8uIFRoZSBkZWx0YSBmcm9tIHRoZSBOb2RlIGZpeHR1cmUgaXNcbi8vIGludGVudGlvbmFsbHkgdGlueSBcdTIwMTQgb25seSB0aGUgZmlsZS1sb2FkIGFuZCBsaWZlY3ljbGUtc3RhdHVzIHN1cmZhY2Vcbi8vIGNoYW5nZSBoZXJlOyBldmVyeSBvdGhlciBtb2R1bGUgaXMgaW1wb3J0ZWQgdmVyYmF0aW0uXG4vL1xuLy8gU2VlIHRoZSBzaWJsaW5nIGAuLi9lMmUtbm9kZS10by13YXNtdGltZS9zcmMvc291cmNlLm1qc2AgZm9yIHRoZSBmdWxsXG4vLyBhcmNoaXRlY3R1cmFsIG5hcnJhdGl2ZSAoamNvLWZyZWUsIHJhdyBydW50aW1lLWd1ZXN0LCBwcm92aWRlclxuLy8gcmVnaXN0cmF0aW9uICsgbWVtb3J5IGF0dGFjaCwgZnJlZXplL1BPU1QvYWNrKS4gVGhpcyBmaWxlIGlzIHRoZVxuLy8gYnJvd3NlciBsYW5lIG9mIHRoZSBzYW1lIHNjcmlwdDpcbi8vXG4vLyAgIDEuIFJlYWQgYGhhbmRvZmZgL2BleHBlY3RlZGAgcXVlcnkgcGFyYW1zIG9mZiBgbG9jYXRpb24uc2VhcmNoYC5cbi8vICAgMi4gYGZldGNoKClgIHRoZSByYXcgd2FzbWNtX3J1bnRpbWVfZ3Vlc3Qud2FzbSArIGNvdW50ZXIgZ3Vlc3QgLndhc21cbi8vICAgICAgKGJvdGggc2VydmVkIG92ZXIgSFRUUCBieSB0aGUgUnVzdCBvcmNoZXN0cmF0b3IncyBzdGF0aWMgc2VydmVyKS5cbi8vICAgMy4gSW1wb3J0IHRoZSBydW50aW1lLWd1ZXN0IGxvYWRlciwgZW1iZWRkZXItY2FsbGJhY2tzLCBhbmQgdGhlXG4vLyAgICAgIGNvbnRpbnVpdHktcHJvdmlkZXIgcmVnaXN0cmF0aW9uICsgY29kZWMgdmlhIHJlbGF0aXZlIHBhdGggZnJvbVxuLy8gICAgICB0aGUgTm9kZSBmaXh0dXJlIHNvIGJvdGggZml4dHVyZXMgc3RheSBpbiBsb2Nrc3RlcC5cbi8vICAgNC4gQm9vdCArIHJlZ2lzdGVyIHByb3ZpZGVycyArIHBhcnNlQ29tcG9uZW50ICh3aXRoIHRoZSBzYW1lXG4vLyAgICAgIGNhYmlfcmVhbGxvYyBsYXJnZS1ieXRlcyBwYXRoIHNvdXJjZS5tanMgZG9jdW1lbnRzKSArXG4vLyAgICAgIGluc3RhbnRpYXRlICsgZHJpdmUgY291bnRlciBpbmNyZW1lbnRzICsgZnJlZXplLlxuLy8gICA1LiBQT1NUIHRoZSB3aXJlIGVudmVsb3BlLiBBc3NlcnQgYGFjdGl2YXRlZF9nZW5lcmF0aW9uID09PSAxYC5cbi8vICAgNi4gUHVibGlzaCBET05FIC8gRkFJTEVEIGludG8gYDxkaXYgaWQ9XCJzdGF0dXNcIj5gIGFuZCBvblxuLy8gICAgICBgd2luZG93Ll9fZGVtb1N0YXR1c2Agc28gdGhlIFBsYXl3cmlnaHQgZHJpdmVyIGNhbiBvYnNlcnZlIGJvdGguXG4vL1xuLy8gIyBCdW5kbGluZyBub3Rlc1xuLy9cbi8vIFRoZSBidW5kbGVyIGVudHJ5IGlzIHRoaXMgZmlsZS4gYHNyYy9idWlsZC5tanNgIGVzYnVpbGQtYnVuZGxlcyBpdFxuLy8gd2l0aCB0aGUgZm9sbG93aW5nIGFsaWFzZXMgKHNlZSB0aGF0IGZpbGUgZm9yIHRoZSBkZWZpbml0aXZlIGxpc3QpOlxuLy9cbi8vICAgKiBgbm9kZTpmcy9wcm9taXNlc2AgICAgICAgICAgICAgLT4gc3JjL3NoaW1zL2ZzLm1qc1xuLy8gICAgICh1bnVzZWQgaW4gdGhlIGJyb3dzZXIgZmxvdzsgdGhlIGxvYWRlciBzdGF0aWNhbGx5IGltcG9ydHMgcmVhZEZpbGVcbi8vICAgICBmb3IgYSBoZWxwZXIgd2UgbmV2ZXIgY2FsbClcbi8vICAgKiBgbm9kZTpjcnlwdG9gICAgICAgICAgICAgICAgICAgLT4gc3JjL3NoaW1zL2NyeXB0by5tanNcbi8vICAgICAodW51c2VkIGluIHRoZSBjb3VudGVyIHdvcmtsb2FkOyBkaXR0byBmb3IgcmVhZFJhbmRvbSAvXG4vLyAgICAgcmFuZG9tRmlsbFN5bmMpXG4vLyAgICogYEB0ZWdtZW50dW0vd2FzbW9zLWhvc3QtanMvbm9kZWAgLT4gYEB0ZWdtZW50dW0vd2FzbW9zLWhvc3QtanMvYnJvd3NlcmBcbi8vICAgICAodGhlIHNoYXJlZCBjb250aW51aXR5LXByb3ZpZGVyLm1qcyBpbXBvcnRzIHRoZSBgL25vZGVgIHN1YnBhdGg7XG4vLyAgICAgdGhlIGV4cG9ydGVkIGNsYXNzIG5hbWVzIGFyZSBpZGVudGljYWwgYWNyb3NzIGAvbm9kZWAgYW5kXG4vLyAgICAgYC9icm93c2VyYCwgc28gdGhlIGFsaWFzIGlzIHNhZmUgYW5kIGxldHMgdXMgcmV1c2UgdGhlIGZpbGVcbi8vICAgICB2ZXJiYXRpbS4pXG4vL1xuLy8gVGhlIGJhbm5lciBlc2J1aWxkIGluamVjdHMgYWxzbyBwb2x5ZmlsbHMgYHByb2Nlc3MuaHJ0aW1lLmJpZ2ludGAgXHUyMDE0XG4vLyBuZWVkZWQgYmVjYXVzZSBlbWJlZGRlci1jYWxsYmFja3MtaW1wbC5tanMncyBgbm93TW9ub3RvbmljTnNgIHVzZXMgaXQ7XG4vLyBhZ2FpbiwgdW51c2VkIGluIHRoaXMgZmxvdywgYnV0IHN0YXRpY2FsbHkgcmVmZXJlbmNlZC5cblxuaW1wb3J0IHsgYm9vdFJ1bnRpbWVHdWVzdCB9IGZyb20gXCIuLi8uLi8uLi8uLi8uLi93aXQtanMtYmluZGdlbi9leGFtcGxlcy93YXNtb3MtZW1iZWRkZXIvc3JjL3dhc21jbS1ydW50aW1lLWd1ZXN0LWxvYWRlci5tanNcIjtcbmltcG9ydCAqIGFzIGVtYmVkZGVyQ2FsbGJhY2tzIGZyb20gXCIuLi8uLi8uLi8uLi8uLi93aXQtanMtYmluZGdlbi9leGFtcGxlcy93YXNtb3MtZW1iZWRkZXIvc3JjL2VtYmVkZGVyLWNhbGxiYWNrcy1pbXBsLm1qc1wiO1xuXG4vLyBSZXVzZSB0aGUgTm9kZSBmaXh0dXJlJ3MgcHJvdmlkZXIgcmVnaXN0cmF0aW9uICsgY29kZWMgdmVyYmF0aW0gXHUyMDE0XG4vLyB0aGV5J3JlIHdvcmtsb2FkLXNoYXBlLXNwZWNpZmljLCBub3QgcnVudGltZS1zcGVjaWZpYywgYW5kIHRoZSB3aG9sZVxuLy8gcG9pbnQgb2YgdGhlIGJyb3dzZXIgZml4dHVyZSBpcyB0byBwcm92ZSB0aGUgc2FtZSBKUyBkcml2ZXMgY3Jvc3MtXG4vLyBydW50aW1lIGhhbmRvZmYgcmVnYXJkbGVzcyBvZiB0aGUgZW1iZWRkZXIuXG5pbXBvcnQgeyByZWdpc3RlckNvbnRpbnVpdHlQcm92aWRlcnMgfSBmcm9tIFwiLi4vLi4vZTJlLW5vZGUtdG8td2FzbXRpbWUvc3JjL2NvbnRpbnVpdHktcHJvdmlkZXIubWpzXCI7XG5pbXBvcnQgeyBkZWNvZGVGcmFtZSwgZW5jb2RlRnJhbWUgfSBmcm9tIFwiLi4vLi4vZTJlLW5vZGUtdG8td2FzbXRpbWUvc3JjL2NvZGVjLm1qc1wiO1xuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gU3RhdHVzIHN1cmZhY2UgXHUyMDE0IHRoZSBQbGF5d3JpZ2h0IHRlc3QgcG9sbHMgYm90aCBhIERPTSBub2RlIGFuZCBhIEpTXG4vLyBnbG9iYWwuIFRoZSBET00gbm9kZSBpcyBhdXRob3JpdGF0aXZlOyB0aGUgZ2xvYmFsIGNhcnJpZXMgc3RydWN0dXJlZFxuLy8gZGlhZ25vc3RpY3MgZm9yIHRoZSB0ZXN0IGhhcm5lc3MgdG8gaW5jbHVkZSBpbiBmYWlsdXJlIG91dHB1dC5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG5cbmNvbnN0IHN0YXR1c0VsID0gKCkgPT4gZG9jdW1lbnQuZ2V0RWxlbWVudEJ5SWQoXCJzdGF0dXNcIik7XG5cbmZ1bmN0aW9uIHNldFN0YXR1cyh0ZXh0LCBleHRyYSkge1xuICBjb25zdCBlbCA9IHN0YXR1c0VsKCk7XG4gIGlmIChlbCkgZWwudGV4dENvbnRlbnQgPSB0ZXh0O1xuICB3aW5kb3cuX19kZW1vU3RhdHVzID0ge1xuICAgIHRleHQsXG4gICAgYXQ6IERhdGUubm93KCksXG4gICAgLi4uKGV4dHJhIHx8IHt9KSxcbiAgfTtcbn1cblxuZnVuY3Rpb24gZmFpbChtc2csIGV4dHJhKSB7XG4gIGNvbnN0IGxpbmUgPSBgRkFJTEVEOiAke21zZ31gO1xuICAvLyBlc2xpbnQtZGlzYWJsZS1uZXh0LWxpbmUgbm8tY29uc29sZVxuICBjb25zb2xlLmVycm9yKGBbYnJvd3Nlci1tYWluXSAke2xpbmV9YCwgZXh0cmEgfHwgXCJcIik7XG4gIHNldFN0YXR1cyhsaW5lLCB7IGVycm9yOiBtc2csIC4uLihleHRyYSB8fCB7fSkgfSk7XG4gIC8vIERvIE5PVCB0aHJvdyBiZXlvbmQgdGhlIHRvcC1sZXZlbDogUGxheXdyaWdodCBkZXRlY3RzIERPTkUvRkFJTEVEIHZpYVxuICAvLyB0aGUgc3RhdHVzIGRpdjsgdW5oYW5kbGVkIHByb21pc2UgcmVqZWN0aW9ucyBzaG93IHVwIGFzIGNvbnNvbGVcbiAgLy8gZXJyb3JzIGJ1dCBkb24ndCBibG9jayB0aGUgdGVzdCBwb2xsLlxufVxuXG4vLyAtLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLVxuLy8gRml4ZWQgd29ya2xvYWQgaWQgdGhlIGd1ZXN0IGhhcmRjb2RlcyBcdTIwMTQgbXVzdCBtYXRjaCB0aGUgY291bnRlclxuLy8gZ3Vlc3QncyBgV09SS0xPQURfSURfVVVJRGAuIER1cGxpY2F0ZWQgKG5vdCBpbXBvcnRlZCkgYmVjYXVzZVxuLy8gdGhpcyBjb25zdGFudCBpcyBhIGRlbW8gaW52YXJpYW50LCBub3QgZGVyaXZlZCBzdGF0ZS5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG5cbmNvbnN0IEdVRVNUX1dPUktMT0FEX0lEX0JZVEVTID0gbmV3IFVpbnQ4QXJyYXkoW1xuICAweDAxLCAweDhmLCAweDRhLCAweDJiLCAweGM3LCAweDExLCAweDdjLCAweDBmLFxuICAweDlhLCAweDNlLCAweDFiLCAweDg4LCAweGQ0LCAweDVlLCAweDYwLCAweGFiLFxuXSk7XG5cbmZ1bmN0aW9uIHdvcmtsb2FkSWRGcm9tQnl0ZXMoYnl0ZXMpIHtcbiAgaWYgKGJ5dGVzLmxlbmd0aCAhPT0gMTYpIHRocm93IG5ldyBFcnJvcihcIndvcmtsb2FkLWlkIG11c3QgYmUgMTYgYnl0ZXNcIik7XG4gIGNvbnN0IGR2ID0gbmV3IERhdGFWaWV3KGJ5dGVzLmJ1ZmZlciwgYnl0ZXMuYnl0ZU9mZnNldCwgYnl0ZXMuYnl0ZUxlbmd0aCk7XG4gIHJldHVybiB7XG4gICAgaGlnaDogZHYuZ2V0QmlnVWludDY0KDAsIGZhbHNlKSxcbiAgICBsb3c6IGR2LmdldEJpZ1VpbnQ2NCg4LCBmYWxzZSksXG4gIH07XG59XG5cbi8vIC0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tXG4vLyBNYWluLlxuLy8gLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS1cblxuYXN5bmMgZnVuY3Rpb24gbWFpbigpIHtcbiAgc2V0U3RhdHVzKFwiQk9PVElOR1wiKTtcblxuICBjb25zdCBwYXJhbXMgPSBuZXcgVVJMU2VhcmNoUGFyYW1zKGxvY2F0aW9uLnNlYXJjaCk7XG4gIGNvbnN0IGhhbmRvZmZVcmwgPSBwYXJhbXMuZ2V0KFwiaGFuZG9mZlwiKTtcbiAgY29uc3QgZXhwZWN0ZWRSYXcgPSBwYXJhbXMuZ2V0KFwiZXhwZWN0ZWRcIik7XG4gIGlmICghaGFuZG9mZlVybCkgcmV0dXJuIGZhaWwoXCJtaXNzaW5nICdoYW5kb2ZmJyBxdWVyeSBwYXJhbVwiKTtcbiAgaWYgKCFleHBlY3RlZFJhdykgcmV0dXJuIGZhaWwoXCJtaXNzaW5nICdleHBlY3RlZCcgcXVlcnkgcGFyYW1cIik7XG4gIGNvbnN0IGV4cGVjdGVkVmFsdWUgPSBOdW1iZXIoZXhwZWN0ZWRSYXcpO1xuICBpZiAoIU51bWJlci5pc0ludGVnZXIoZXhwZWN0ZWRWYWx1ZSkgfHwgZXhwZWN0ZWRWYWx1ZSA8IDApIHtcbiAgICByZXR1cm4gZmFpbChgJ2V4cGVjdGVkJyBtdXN0IGJlIGEgbm9uLW5lZ2F0aXZlIGludGVnZXIsIGdvdCAnJHtleHBlY3RlZFJhd30nYCk7XG4gIH1cblxuICBjb25zdCBzdGFydGVkID0gcGVyZm9ybWFuY2Uubm93KCk7XG5cbiAgLy8gLS0gMS4gRmV0Y2ggdGhlIHJhdyB3YXNtY21fcnVudGltZV9ndWVzdC53YXNtIGFuZCBjb3VudGVyIGd1ZXN0IC53YXNtLlxuICAvL1xuICAvLyBCb3RoIGZpbGVzIGFyZSBzZXJ2ZWQgYnkgdGhlIFJ1c3Qgb3JjaGVzdHJhdG9yJ3Mgc3RhdGljIHNlcnZlciBvblxuICAvLyBwYXRocyBoYXJkLWNvZGVkIHJlbGF0aXZlIHRvIHRoZSBmaXh0dXJlIHJvb3QgKHNlZSB0aGUgLnJzIHRlc3QpLlxuICBzZXRTdGF0dXMoXCJGRVRDSF9XQVNNXCIpO1xuICBsZXQgcnVudGltZUd1ZXN0Qnl0ZXM7XG4gIGxldCBndWVzdEJ5dGVzO1xuICB0cnkge1xuICAgIGNvbnN0IFtyZywgZ10gPSBhd2FpdCBQcm9taXNlLmFsbChbXG4gICAgICBmZXRjaChcIi4vd2FzbS93YXNtY21fcnVudGltZV9ndWVzdC53YXNtXCIpLnRoZW4oYXNzZXJ0T2soXCJydW50aW1lLWd1ZXN0IC53YXNtXCIpKSxcbiAgICAgIGZldGNoKFwiLi93YXNtL2d1ZXN0X2NvbnRpbnVpdHlfY291bnRlci53YXNtXCIpLnRoZW4oYXNzZXJ0T2soXCJndWVzdCBjb3VudGVyIC53YXNtXCIpKSxcbiAgICBdKTtcbiAgICBydW50aW1lR3Vlc3RCeXRlcyA9IG5ldyBVaW50OEFycmF5KGF3YWl0IHJnLmFycmF5QnVmZmVyKCkpO1xuICAgIGd1ZXN0Qnl0ZXMgPSBuZXcgVWludDhBcnJheShhd2FpdCBnLmFycmF5QnVmZmVyKCkpO1xuICB9IGNhdGNoIChlcnIpIHtcbiAgICByZXR1cm4gZmFpbChgZmV0Y2ggd2FzbSBibG9iczogJHtlcnJUZXh0KGVycil9YCk7XG4gIH1cblxuICAvLyAtLSAyLiBCb290IHRoZSBydW50aW1lLWd1ZXN0LlxuICBzZXRTdGF0dXMoXCJCT09UX1JVTlRJTUVfR1VFU1RcIik7XG4gIGxldCBib290O1xuICB0cnkge1xuICAgIGJvb3QgPSBhd2FpdCBib290UnVudGltZUd1ZXN0KHJ1bnRpbWVHdWVzdEJ5dGVzKTtcbiAgfSBjYXRjaCAoZXJyKSB7XG4gICAgcmV0dXJuIGZhaWwoYGJvb3RSdW50aW1lR3Vlc3QgZmFpbGVkOiAke2VyclRleHQoZXJyKX1gKTtcbiAgfVxuXG4gIC8vIC0tIDMuIFJlZ2lzdGVyIGhvc3QgcHJvdmlkZXJzLlxuICBzZXRTdGF0dXMoXCJSRUdJU1RFUl9QUk9WSURFUlNcIik7XG4gIGNvbnN0IHdvcmtsb2FkSWQgPSB3b3JrbG9hZElkRnJvbUJ5dGVzKEdVRVNUX1dPUktMT0FEX0lEX0JZVEVTKTtcbiAgbGV0IHByb3ZpZGVycztcbiAgdHJ5IHtcbiAgICBwcm92aWRlcnMgPSByZWdpc3RlckNvbnRpbnVpdHlQcm92aWRlcnMoe1xuICAgICAgZHJpdmVyOiBib290LmRyaXZlcixcbiAgICAgIGVtYmVkZGVyQ2FsbGJhY2tzLFxuICAgICAgd29ya2xvYWRJZCxcbiAgICAgIGluaXRpYWxHZW5lcmF0aW9uOiB7IHZhbHVlOiAwbiB9LFxuICAgIH0pO1xuICB9IGNhdGNoIChlcnIpIHtcbiAgICByZXR1cm4gZmFpbChgcmVnaXN0ZXJDb250aW51aXR5UHJvdmlkZXJzIGZhaWxlZDogJHtlcnJUZXh0KGVycil9YCk7XG4gIH1cblxuICAvLyAtLSA0LiBQYXJzZSArIGluc3RhbnRpYXRlIHRoZSBjb3VudGVyIGNvbXBvbmVudC5cbiAgc2V0U3RhdHVzKFwiUEFSU0VfQ09NUE9ORU5UXCIpO1xuICBsZXQgY29tcG9uZW50SGFuZGxlO1xuICB0cnkge1xuICAgIGNvbXBvbmVudEhhbmRsZSA9IHBhcnNlQ29tcG9uZW50TGFyZ2UoYm9vdCwgZ3Vlc3RCeXRlcyk7XG4gIH0gY2F0Y2ggKGVycikge1xuICAgIHJldHVybiBmYWlsKGBydW50aW1lLWd1ZXN0IHBhcnNlQ29tcG9uZW50KGNvdW50ZXIpIGZhaWxlZDogJHtlcnJUZXh0KGVycil9YCk7XG4gIH1cblxuICBzZXRTdGF0dXMoXCJJTlNUQU5USUFURV9DT01QT05FTlRcIik7XG4gIGxldCBpbnN0YW5jZUhhbmRsZTtcbiAgdHJ5IHtcbiAgICBpbnN0YW5jZUhhbmRsZSA9IGJvb3QuZHJpdmVyLmluc3RhbnRpYXRlV2l0aEltcG9ydHMoXG4gICAgICBjb21wb25lbnRIYW5kbGUsXG4gICAgICBwcm92aWRlcnMuaW1wb3J0cyxcbiAgICApO1xuICB9IGNhdGNoIChlcnIpIHtcbiAgICByZXR1cm4gZmFpbChgcnVudGltZS1ndWVzdCBpbnN0YW50aWF0ZVdpdGhJbXBvcnRzKGNvdW50ZXIpIGZhaWxlZDogJHtlcnJUZXh0KGVycil9YCk7XG4gIH1cblxuICAvLyAtLSA1LiBEcml2ZSB0aGUgY291bnRlciB0byBgZXhwZWN0ZWRWYWx1ZWAuXG4gIHNldFN0YXR1cyhcIkRSSVZFX0NPVU5URVJcIik7XG4gIGNvbnN0IENPVU5URVJfSUZBQ0UgPSBcIndhc21vczpjb250aW51aXR5L2NvdW50ZXJAMC4xLjBcIjtcbiAgY29uc3QgRlJFRVpFX0lGQUNFID0gXCJ3YXNtb3M6Y29udGludWl0eS9mcmVlemVAMC4xLjBcIjtcblxuICBmdW5jdGlvbiBjYWxsRXhwb3J0KGlmYWNlLCBmbiwgYXJnVmFsdWVzKSB7XG4gICAgY29uc3QgYXJnRnJhbWUgPSBhcmdWYWx1ZXMubGVuZ3RoID09PSAwID8gZW5jb2RlRnJhbWUoW10pIDogZW5jb2RlRnJhbWUoYXJnVmFsdWVzKTtcbiAgICBjb25zdCByYXdSZXN1bHQgPSBib290LmRyaXZlci5jYWxsRXhwb3J0KGluc3RhbmNlSGFuZGxlLCBgJHtpZmFjZX0jJHtmbn1gLCBhcmdGcmFtZSk7XG4gICAgaWYgKHJhd1Jlc3VsdC5ieXRlTGVuZ3RoID09PSAwKSByZXR1cm4gW107XG4gICAgcmV0dXJuIGRlY29kZUZyYW1lKHJhd1Jlc3VsdCk7XG4gIH1cblxuICB0cnkge1xuICAgIGZvciAobGV0IGkgPSAxOyBpIDw9IGV4cGVjdGVkVmFsdWU7IGkrKykge1xuICAgICAgY29uc3Qgb3V0ID0gY2FsbEV4cG9ydChDT1VOVEVSX0lGQUNFLCBcImluY3JlbWVudFwiLCBbXSk7XG4gICAgICBpZiAob3V0Lmxlbmd0aCAhPT0gMSkgdGhyb3cgbmV3IEVycm9yKGBpbmNyZW1lbnQgc3RlcCAke2l9IGV4cGVjdGVkIDEgcmVzdWx0IHZhbHVlLCBnb3QgJHtvdXQubGVuZ3RofWApO1xuICAgICAgY29uc3QgciA9IG91dFswXTtcbiAgICAgIGlmIChyLnRhZyAhPT0gXCJyZXN1bHRcIikgdGhyb3cgbmV3IEVycm9yKGBpbmNyZW1lbnQgc3RlcCAke2l9IGV4cGVjdGVkIHJlc3VsdCwgZ290ICR7ci50YWd9YCk7XG4gICAgICBpZiAoIXIub2spIHRocm93IG5ldyBFcnJvcihgaW5jcmVtZW50IHN0ZXAgJHtpfSByZXR1cm5lZCBlcnI6ICR7SlNPTi5zdHJpbmdpZnkoci5wYXlsb2FkKX1gKTtcbiAgICAgIGNvbnN0IG9ic2VydmVkID0gci5wYXlsb2FkLnZhbDtcbiAgICAgIGlmIChvYnNlcnZlZCAhPT0gQmlnSW50KGkpKSB7XG4gICAgICAgIHRocm93IG5ldyBFcnJvcihgaW5jcmVtZW50IHN0ZXAgJHtpfSByZXR1cm5lZCAke29ic2VydmVkfSwgZXhwZWN0ZWQgJHtpfW5gKTtcbiAgICAgIH1cbiAgICB9XG4gICAgY29uc3QgdmFsT3V0ID0gY2FsbEV4cG9ydChDT1VOVEVSX0lGQUNFLCBcInZhbHVlXCIsIFtdKTtcbiAgICBpZiAodmFsT3V0Lmxlbmd0aCAhPT0gMSB8fCB2YWxPdXRbMF0udGFnICE9PSBcInU2NFwiKSB7XG4gICAgICB0aHJvdyBuZXcgRXJyb3IoYGNvdW50ZXIudmFsdWUgZXhwZWN0ZWQgdTY0LCBnb3QgJHtKU09OLnN0cmluZ2lmeSh2YWxPdXQpfWApO1xuICAgIH1cbiAgICBpZiAodmFsT3V0WzBdLnZhbCAhPT0gQmlnSW50KGV4cGVjdGVkVmFsdWUpKSB7XG4gICAgICB0aHJvdyBuZXcgRXJyb3IoYGNvdW50ZXIudmFsdWUgcmV0dXJuZWQgJHt2YWxPdXRbMF0udmFsfSwgZXhwZWN0ZWQgJHtCaWdJbnQoZXhwZWN0ZWRWYWx1ZSl9YCk7XG4gICAgfVxuICB9IGNhdGNoIChlcnIpIHtcbiAgICByZXR1cm4gZmFpbChgZHJpdmUgY291bnRlcjogJHtlcnJUZXh0KGVycil9YCk7XG4gIH1cblxuICAvLyAtLSA2LiBGcmVlemUuXG4gIHNldFN0YXR1cyhcIkZSRUVaRVwiKTtcbiAgY29uc3QgZnJlZXplQ3R4UmVjb3JkID0ge1xuICAgIHRhZzogXCJyZWNvcmRcIixcbiAgICBmaWVsZHM6IFtcbiAgICAgIFtcInJlYXNvblwiLCB7IHRhZzogXCJvcHRpb25cIiwgcGF5bG9hZDogeyB0YWc6IFwic3RyaW5nXCIsIHZhbDogXCJicm93c2VyLXRvLXdhc210aW1lLWRlbW9cIiB9IH1dLFxuICAgIF0sXG4gIH07XG4gIGxldCBmcmVlemVPdXQ7XG4gIHRyeSB7XG4gICAgZnJlZXplT3V0ID0gY2FsbEV4cG9ydChGUkVFWkVfSUZBQ0UsIFwiZnJlZXplXCIsIFtmcmVlemVDdHhSZWNvcmRdKTtcbiAgfSBjYXRjaCAoZXJyKSB7XG4gICAgcmV0dXJuIGZhaWwoYGZyZWV6ZSgpIHRocmV3OiAke2VyclRleHQoZXJyKX1gKTtcbiAgfVxuICBpZiAoZnJlZXplT3V0Lmxlbmd0aCAhPT0gMSB8fCBmcmVlemVPdXRbMF0udGFnICE9PSBcInJlc3VsdFwiKSB7XG4gICAgcmV0dXJuIGZhaWwoYGZyZWV6ZSgpIGV4cGVjdGVkIDEgcmVzdWx0IHZhbHVlLCBnb3QgJHtKU09OLnN0cmluZ2lmeShmcmVlemVPdXQpfWApO1xuICB9XG4gIGlmICghZnJlZXplT3V0WzBdLm9rKSB7XG4gICAgcmV0dXJuIGZhaWwoYGZyZWV6ZSgpIHJldHVybmVkIGVycjogJHtkZXNjcmliZUNvbnRpbnVpdHlFcnJvclBheWxvYWQoZnJlZXplT3V0WzBdLnBheWxvYWQpfWApO1xuICB9XG5cbiAgLy8gLS0gNy4gRW52ZWxvcGUgXHUyMTkyIHdpcmU7IFBPU1QuXG4gIHNldFN0YXR1cyhcIkJVSUxEX0VOVkVMT1BFXCIpO1xuICBsZXQgd2lyZUVudmVsb3BlO1xuICB0cnkge1xuICAgIGNvbnN0IHdpdEVudmVsb3BlID0gZGVjb2RlQ29udGludWl0eUVudmVsb3BlKGZyZWV6ZU91dFswXS5wYXlsb2FkKTtcbiAgICB3aXJlRW52ZWxvcGUgPSBlbnZlbG9wZVdpdFRvV2lyZSh3aXRFbnZlbG9wZSk7XG4gICAgY29uc3QgTUFYX1NBRkVfQklHSU5UID0gQmlnSW50KE51bWJlci5NQVhfU0FGRV9JTlRFR0VSKTtcbiAgICBhc3NlcnRCaWdJbnRTYWZlKHdpcmVFbnZlbG9wZSwgXCJlbnZlbG9wZVwiLCBNQVhfU0FGRV9CSUdJTlQpO1xuICB9IGNhdGNoIChlcnIpIHtcbiAgICByZXR1cm4gZmFpbChgYnVpbGQgd2lyZSBlbnZlbG9wZTogJHtlcnJUZXh0KGVycil9YCk7XG4gIH1cblxuICBzZXRTdGF0dXMoXCJQT1NUX0hBTkRPRkZcIik7XG4gIGxldCByZXNwO1xuICB0cnkge1xuICAgIHJlc3AgPSBhd2FpdCBmZXRjaChoYW5kb2ZmVXJsLCB7XG4gICAgICBtZXRob2Q6IFwiUE9TVFwiLFxuICAgICAgaGVhZGVyczogeyBcImNvbnRlbnQtdHlwZVwiOiBcImFwcGxpY2F0aW9uL2pzb25cIiB9LFxuICAgICAgYm9keTogSlNPTi5zdHJpbmdpZnkoeyBlbnZlbG9wZTogd2lyZUVudmVsb3BlIH0pLFxuICAgIH0pO1xuICB9IGNhdGNoIChlcnIpIHtcbiAgICByZXR1cm4gZmFpbChgZmV0Y2goJHtoYW5kb2ZmVXJsfSkgdGhyZXc6ICR7ZXJyVGV4dChlcnIpfWApO1xuICB9XG4gIGlmICghcmVzcC5vaykge1xuICAgIGxldCBib2R5O1xuICAgIHRyeSB7XG4gICAgICBib2R5ID0gYXdhaXQgcmVzcC50ZXh0KCk7XG4gICAgfSBjYXRjaCB7XG4gICAgICBib2R5ID0gXCI8dW5yZWFkYWJsZT5cIjtcbiAgICB9XG4gICAgcmV0dXJuIGZhaWwoYFBPU1QgL2hhbmRvZmYgLT4gSFRUUCAke3Jlc3Auc3RhdHVzfTogJHtib2R5fWApO1xuICB9XG4gIGxldCBhY2s7XG4gIHRyeSB7XG4gICAgYWNrID0gYXdhaXQgcmVzcC5qc29uKCk7XG4gIH0gY2F0Y2ggKGVycikge1xuICAgIHJldHVybiBmYWlsKGBhY2sgSlNPTiBwYXJzZTogJHtlcnJUZXh0KGVycil9YCk7XG4gIH1cbiAgaWYgKGFjay5hY2sgIT09IFwiYWN0aXZhdGVkXCIpIHtcbiAgICByZXR1cm4gZmFpbChgYWNrLmFjayAhPT0gJ2FjdGl2YXRlZCc6ICR7SlNPTi5zdHJpbmdpZnkoYWNrKX1gKTtcbiAgfVxuICBjb25zdCBhY3RpdmF0ZWQgPSBhY2suYWN0aXZhdGVkX2dlbmVyYXRpb247XG4gIGlmIChhY3RpdmF0ZWQgIT09IDEgJiYgYWN0aXZhdGVkICE9PSBcIjFcIiAmJiBhY3RpdmF0ZWQgIT09IDFuKSB7XG4gICAgcmV0dXJuIGZhaWwoYGFjdGl2YXRlZF9nZW5lcmF0aW9uICE9PSAxOiAke0pTT04uc3RyaW5naWZ5KGFjayl9YCk7XG4gIH1cblxuICBjb25zdCBlbGFwc2VkTXMgPSBNYXRoLnJvdW5kKHBlcmZvcm1hbmNlLm5vdygpIC0gc3RhcnRlZCk7XG4gIHNldFN0YXR1cyhcIkRPTkVcIiwge1xuICAgIGVsYXBzZWRNcyxcbiAgICBleHBlY3RlZFZhbHVlLFxuICAgIGFjayxcbiAgfSk7XG4gIC8vIGVzbGludC1kaXNhYmxlLW5leHQtbGluZSBuby1jb25zb2xlXG4gIGNvbnNvbGUubG9nKGBbYnJvd3Nlci1tYWluXSBoYW5kb2ZmIGFjdGl2YXRlZCBpbiAke2VsYXBzZWRNc31tc2ApO1xufVxuXG5tYWluKCkuY2F0Y2goKGVycikgPT4gZmFpbChgdW5oYW5kbGVkIHRvcC1sZXZlbDogJHtlcnJUZXh0KGVycil9YCkpO1xuXG4vLyA9PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT1cbi8vIENvbXBvbmVudC1ieXRlcyBwYXJzZSB3b3JrYXJvdW5kIFx1MjAxNCBzYW1lIDY0IEtpQiBkaXNwYXRjaC1zY3JhdGNoIGNhcCBhcyB0aGVcbi8vIE5vZGUgZml4dHVyZS4gU2VlIHRoZSBzaWJsaW5nIHNvdXJjZS5tanM6OnBhcnNlQ29tcG9uZW50TGFyZ2UgZm9yIHRoZVxuLy8gZXhwbGFuYXRpb247IHRoaXMgaXMgYSBzdHJhaWdodCBjb3B5IFx1MjAxNCB0aGUgd2lyZSBpcyBydW50aW1lLWFnbm9zdGljLlxuLy8gPT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09XG5cbmZ1bmN0aW9uIHBhcnNlQ29tcG9uZW50TGFyZ2UoYm9vdF8sIGJ5dGVzKSB7XG4gIGNvbnN0IHNyYyA9IGJ5dGVzIGluc3RhbmNlb2YgVWludDhBcnJheSA/IGJ5dGVzIDogbmV3IFVpbnQ4QXJyYXkoYnl0ZXMpO1xuICBjb25zdCBleCA9IGJvb3RfLmV4O1xuICBjb25zdCBtZW1vcnkgPSBib290Xy5tZW1vcnk7XG4gIGNvbnN0IGNhYmlSZWFsbG9jID0gZXguY2FiaV9yZWFsbG9jO1xuICBpZiAodHlwZW9mIGNhYmlSZWFsbG9jICE9PSBcImZ1bmN0aW9uXCIpIHtcbiAgICB0aHJvdyBuZXcgRXJyb3IoXCJydW50aW1lLWd1ZXN0IG1pc3NpbmcgY2FiaV9yZWFsbG9jIGV4cG9ydFwiKTtcbiAgfVxuICBjb25zdCBieXRlc1B0ciA9IHNyYy5sZW5ndGggPT09IDAgPyAwIDogY2FiaVJlYWxsb2MoMCwgMCwgMSwgc3JjLmxlbmd0aCkgPj4+IDA7XG4gIGlmIChzcmMubGVuZ3RoID4gMCAmJiBieXRlc1B0ciA9PT0gMCkge1xuICAgIHRocm93IG5ldyBFcnJvcihcImNhYmlfcmVhbGxvYyBmYWlsZWQgdG8gYWxsb2NhdGUgY29tcG9uZW50LWJ5dGVzIGJ1ZmZlclwiKTtcbiAgfVxuICBjb25zdCBlcnJQdHIgPSBleC53YXNtY21fYWxsb2MoMTYsIDQpID4+PiAwO1xuICB0cnkge1xuICAgIG5ldyBVaW50OEFycmF5KG1lbW9yeS5idWZmZXIsIGJ5dGVzUHRyLCBzcmMubGVuZ3RoKS5zZXQoc3JjKTtcbiAgICBuZXcgVWludDhBcnJheShtZW1vcnkuYnVmZmVyLCBlcnJQdHIsIDE2KS5maWxsKDApO1xuICAgIGNvbnN0IGhhbmRsZSA9IGV4Lndhc21jbV9wYXJzZV92MihieXRlc1B0ciwgc3JjLmxlbmd0aCwgZXJyUHRyKSA+Pj4gMDtcbiAgICBpZiAoaGFuZGxlID09PSAwKSB7XG4gICAgICBjb25zdCBkdiA9IG5ldyBEYXRhVmlldyhtZW1vcnkuYnVmZmVyKTtcbiAgICAgIGNvbnN0IHRhZyA9IGR2LmdldFVpbnQzMihlcnJQdHIsIHRydWUpO1xuICAgICAgY29uc3QgbXNnTGVuID0gZHYuZ2V0VWludDMyKGVyclB0ciArIDQsIHRydWUpO1xuICAgICAgY29uc3QgbXNnUHRyID0gZHYuZ2V0VWludDMyKGVyclB0ciArIDgsIHRydWUpO1xuICAgICAgbGV0IG1zZyA9IGB3YXNtY21fcGFyc2VfdjIgdGFnPSR7dGFnfWA7XG4gICAgICBpZiAobXNnTGVuID4gMCAmJiBtc2dQdHIgIT09IDApIHtcbiAgICAgICAgbXNnICs9IGA6ICR7bmV3IFRleHREZWNvZGVyKCkuZGVjb2RlKG5ldyBVaW50OEFycmF5KG1lbW9yeS5idWZmZXIsIG1zZ1B0ciwgbXNnTGVuKSl9YDtcbiAgICAgIH1cbiAgICAgIHRocm93IG5ldyBFcnJvcihtc2cpO1xuICAgIH1cbiAgICByZXR1cm4gaGFuZGxlO1xuICB9IGZpbmFsbHkge1xuICAgIGV4Lndhc21jbV9mcmVlKGVyclB0ciwgMTYpO1xuICAgIGlmIChieXRlc1B0ciAhPT0gMCkgY2FiaVJlYWxsb2MoYnl0ZXNQdHIsIHNyYy5sZW5ndGgsIDEsIDApO1xuICB9XG59XG5cbi8vID09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PVxuLy8gRW52ZWxvcGUgZGVjb2RlcnMgKyBXSVQgXHUyMTkyIHdpcmUgZW5jb2RlcnMuIFN0cmFpZ2h0IGNvcGllcyBmcm9tXG4vLyBzb3VyY2UubWpzIFx1MjAxNCBubyBydW50aW1lLXNwZWNpZmljIGJlaGF2aW91ci4gRHVwbGljYXRlZCAobm90IGltcG9ydGVkKVxuLy8gc28gdGhpcyBmaWxlIHN0YXlzIGEgc2luZ2xlIHNlbGYtY29udGFpbmVkIGVudHJ5IHBvaW50IGZvciB0aGUgYnVuZGxlci5cbi8vID09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PVxuXG5mdW5jdGlvbiBlcnJUZXh0KGUpIHtcbiAgaWYgKGUgaW5zdGFuY2VvZiBFcnJvcikge1xuICAgIGxldCBvdXQgPSBlLm1lc3NhZ2U7XG4gICAgaWYgKGUuc3RhY2spIG91dCArPSBgXFxuJHtlLnN0YWNrfWA7XG4gICAgaWYgKFwicGF5bG9hZFwiIGluIGUpIG91dCArPSBgXFxucGF5bG9hZD0ke0pTT04uc3RyaW5naWZ5KGUucGF5bG9hZCl9YDtcbiAgICByZXR1cm4gb3V0O1xuICB9XG4gIHJldHVybiBTdHJpbmcoZSk7XG59XG5cbmZ1bmN0aW9uIGFzc2VydE9rKHdoYXQpIHtcbiAgcmV0dXJuIChyZXNwKSA9PiB7XG4gICAgaWYgKCFyZXNwLm9rKSB7XG4gICAgICB0aHJvdyBuZXcgRXJyb3IoYGZldGNoICR7d2hhdH06IEhUVFAgJHtyZXNwLnN0YXR1c30gJHtyZXNwLnN0YXR1c1RleHR9YCk7XG4gICAgfVxuICAgIHJldHVybiByZXNwO1xuICB9O1xufVxuXG5mdW5jdGlvbiBkZXNjcmliZUNvbnRpbnVpdHlFcnJvclBheWxvYWQocGF5bG9hZFZhbCkge1xuICB0cnkge1xuICAgIHJldHVybiBKU09OLnN0cmluZ2lmeShwYXlsb2FkVmFsLCAoXywgdikgPT4gKHR5cGVvZiB2ID09PSBcImJpZ2ludFwiID8gdi50b1N0cmluZygpICsgXCJuXCIgOiB2KSk7XG4gIH0gY2F0Y2gge1xuICAgIHJldHVybiBTdHJpbmcocGF5bG9hZFZhbCk7XG4gIH1cbn1cblxuZnVuY3Rpb24gd29ya2xvYWRJZFRvVXVpZCh3KSB7XG4gIGNvbnN0IGJ5dGVzID0gbmV3IFVpbnQ4QXJyYXkoMTYpO1xuICBjb25zdCBkdiA9IG5ldyBEYXRhVmlldyhieXRlcy5idWZmZXIpO1xuICBkdi5zZXRCaWdVaW50NjQoMCwgQmlnSW50KHcuaGlnaCksIGZhbHNlKTtcbiAgZHYuc2V0QmlnVWludDY0KDgsIEJpZ0ludCh3LmxvdyksIGZhbHNlKTtcbiAgcmV0dXJuIGJ5dGVzVG9VdWlkKGJ5dGVzKTtcbn1cblxuZnVuY3Rpb24gYnl0ZXNUb1V1aWQoYnl0ZXMpIHtcbiAgY29uc3QgaGV4ID0gQXJyYXkuZnJvbShieXRlcylcbiAgICAubWFwKChiKSA9PiBiLnRvU3RyaW5nKDE2KS5wYWRTdGFydCgyLCBcIjBcIikpXG4gICAgLmpvaW4oXCJcIik7XG4gIHJldHVybiBgJHtoZXguc2xpY2UoMCwgOCl9LSR7aGV4LnNsaWNlKDgsIDEyKX0tJHtoZXguc2xpY2UoMTIsIDE2KX0tJHtoZXguc2xpY2UoMTYsIDIwKX0tJHtoZXguc2xpY2UoMjAsIDMyKX1gO1xufVxuXG5mdW5jdGlvbiBieXRlc1RvSGV4KGJ5dGVzKSB7XG4gIHJldHVybiBBcnJheS5mcm9tKGJ5dGVzKVxuICAgIC5tYXAoKGIpID0+IGIudG9TdHJpbmcoMTYpLnBhZFN0YXJ0KDIsIFwiMFwiKSlcbiAgICAuam9pbihcIlwiKTtcbn1cblxuZnVuY3Rpb24gZGVjb2RlQ29udGludWl0eUVudmVsb3BlKGVudikge1xuICBleHBlY3RUYWcoZW52LCBcInJlY29yZFwiKTtcbiAgcmV0dXJuIHtcbiAgICBib2R5OiBkZWNvZGVFbnZlbG9wZUJvZHkoZ2V0RmllbGQoZW52LCBcImJvZHlcIikpLFxuICAgIGludGVncml0eTogZGVjb2RlSW50ZWdyaXR5KGdldEZpZWxkKGVudiwgXCJpbnRlZ3JpdHlcIikpLFxuICB9O1xufVxuXG5mdW5jdGlvbiBkZWNvZGVFbnZlbG9wZUJvZHkoYm9keSkge1xuICBleHBlY3RUYWcoYm9keSwgXCJyZWNvcmRcIik7XG4gIHJldHVybiB7XG4gICAgZW52ZWxvcGVWZXJzaW9uOiByZWFkVTMyKGdldEZpZWxkKGJvZHksIFwiZW52ZWxvcGUtdmVyc2lvblwiKSksXG4gICAgcHJvZmlsZVZlcnNpb246IHsgdmFsdWU6IHJlYWRVMzIoZ2V0RmllbGQoZ2V0RmllbGQoYm9keSwgXCJwcm9maWxlLXZlcnNpb25cIiksIFwidmFsdWVcIikpIH0sXG4gICAgd29ya2xvYWRJZDogZGVjb2RlV29ya2xvYWRJZChnZXRGaWVsZChib2R5LCBcIndvcmtsb2FkLWlkXCIpKSxcbiAgICBzb3VyY2VHZW5lcmF0aW9uOiB7IHZhbHVlOiByZWFkVTY0KGdldEZpZWxkKGdldEZpZWxkKGJvZHksIFwic291cmNlLWdlbmVyYXRpb25cIiksIFwidmFsdWVcIikpIH0sXG4gICAgY29tcG9uZW50OiBkZWNvZGVDb21wb25lbnRJZGVudGl0eShnZXRGaWVsZChib2R5LCBcImNvbXBvbmVudFwiKSksXG4gICAgZ3JhcGhJZDogZGVjb2RlT3B0aW9uU3RyaW5nKGdldEZpZWxkKGJvZHksIFwiZ3JhcGgtaWRcIikpLFxuICAgIGxvZ2ljYWxTdGF0ZTogZGVjb2RlTG9naWNhbFN0YXRlKGdldEZpZWxkKGJvZHksIFwibG9naWNhbC1zdGF0ZVwiKSksXG4gICAgcmVzb3VyY2VTdGF0ZTogZGVjb2RlTGlzdE9mKGdldEZpZWxkKGJvZHksIFwicmVzb3VyY2Utc3RhdGVcIiksIGRlY29kZVJlc291cmNlU3RhdGUpLFxuICAgIGVmZmVjdFN0YXRlOiBkZWNvZGVMaXN0T2YoZ2V0RmllbGQoYm9keSwgXCJlZmZlY3Qtc3RhdGVcIiksIGRlY29kZUVmZmVjdFN0YXRlKSxcbiAgICBjYXBhYmlsaXR5UmVxdWlyZW1lbnRzOiBkZWNvZGVMaXN0T2YoZ2V0RmllbGQoYm9keSwgXCJjYXBhYmlsaXR5LXJlcXVpcmVtZW50c1wiKSwgZGVjb2RlQ2FwYWJpbGl0eVJlcXVpcmVtZW50KSxcbiAgICBjb21wYXRpYmlsaXR5UmVxdWlyZW1lbnRzOiBkZWNvZGVMaXN0T2YoZ2V0RmllbGQoYm9keSwgXCJjb21wYXRpYmlsaXR5LXJlcXVpcmVtZW50c1wiKSwgZGVjb2RlQ29tcGF0aWJpbGl0eVJlcXVpcmVtZW50KSxcbiAgfTtcbn1cblxuZnVuY3Rpb24gZGVjb2RlV29ya2xvYWRJZCh2KSB7XG4gIHJldHVybiB7XG4gICAgaGlnaDogcmVhZFU2NChnZXRGaWVsZCh2LCBcImhpZ2hcIikpLFxuICAgIGxvdzogcmVhZFU2NChnZXRGaWVsZCh2LCBcImxvd1wiKSksXG4gIH07XG59XG5cbmZ1bmN0aW9uIGRlY29kZUNvbXBvbmVudElkZW50aXR5KHYpIHtcbiAgcmV0dXJuIHtcbiAgICBuYW1lOiByZWFkU3RyaW5nKGdldEZpZWxkKHYsIFwibmFtZVwiKSksXG4gICAgdmVyc2lvbjogcmVhZFN0cmluZyhnZXRGaWVsZCh2LCBcInZlcnNpb25cIikpLFxuICAgIGRpZ2VzdDogZGVjb2RlQ29tcG9uZW50RGlnZXN0KGdldEZpZWxkKHYsIFwiZGlnZXN0XCIpKSxcbiAgfTtcbn1cblxuZnVuY3Rpb24gZGVjb2RlQ29tcG9uZW50RGlnZXN0KHYpIHtcbiAgZXhwZWN0VGFnKHYsIFwidmFyaWFudFwiKTtcbiAgaWYgKHYuY2FzZSA9PT0gXCJibGFrZTNcIikgcmV0dXJuIHsgdGFnOiBcImJsYWtlM1wiLCB2YWw6IHJlYWRMaXN0T2ZVOCh2LnBheWxvYWQpIH07XG4gIHRocm93IG5ldyBFcnJvcihgY29tcG9uZW50LWRpZ2VzdDogdW5rbm93biBjYXNlICcke3YuY2FzZX0nYCk7XG59XG5cbmZ1bmN0aW9uIGRlY29kZUludGVncml0eSh2KSB7XG4gIGV4cGVjdFRhZyh2LCBcInZhcmlhbnRcIik7XG4gIGlmICh2LmNhc2UgPT09IFwiYmxha2UzXCIpIHJldHVybiB7IHRhZzogXCJibGFrZTNcIiwgdmFsOiByZWFkTGlzdE9mVTgodi5wYXlsb2FkKSB9O1xuICB0aHJvdyBuZXcgRXJyb3IoYGludGVncml0eTogdW5rbm93biBjYXNlICcke3YuY2FzZX0nYCk7XG59XG5cbmZ1bmN0aW9uIGRlY29kZUxvZ2ljYWxTdGF0ZSh2KSB7XG4gIHJldHVybiB7XG4gICAgZW5jb2Rpbmc6IGRlY29kZUxvZ2ljYWxFbmNvZGluZyhnZXRGaWVsZCh2LCBcImVuY29kaW5nXCIpKSxcbiAgICBieXRlczogcmVhZExpc3RPZlU4KGdldEZpZWxkKHYsIFwiYnl0ZXNcIikpLFxuICB9O1xufVxuXG5mdW5jdGlvbiBkZWNvZGVMb2dpY2FsRW5jb2Rpbmcodikge1xuICBleHBlY3RUYWcodiwgXCJ2YXJpYW50XCIpO1xuICBzd2l0Y2ggKHYuY2FzZSkge1xuICAgIGNhc2UgXCJvcGFxdWVcIjpcbiAgICBjYXNlIFwianNvblwiOlxuICAgIGNhc2UgXCJwb3N0Y2FyZFwiOlxuICAgIGNhc2UgXCJiaW5jb2RlXCI6XG4gICAgY2FzZSBcImNib3JcIjpcbiAgICAgIHJldHVybiB7IHRhZzogdi5jYXNlIH07XG4gICAgY2FzZSBcImN1c3RvbVwiOlxuICAgICAgcmV0dXJuIHsgdGFnOiBcImN1c3RvbVwiLCB2YWw6IHJlYWRTdHJpbmcodi5wYXlsb2FkKSB9O1xuICAgIGRlZmF1bHQ6XG4gICAgICB0aHJvdyBuZXcgRXJyb3IoYGxvZ2ljYWwtZW5jb2Rpbmc6IHVua25vd24gY2FzZSAnJHt2LmNhc2V9J2ApO1xuICB9XG59XG5cbmZ1bmN0aW9uIGRlY29kZVJlc291cmNlU3RhdGUodikge1xuICByZXR1cm4ge1xuICAgIHByb2ZpbGU6IHJlYWRTdHJpbmcoZ2V0RmllbGQodiwgXCJwcm9maWxlXCIpKSxcbiAgICBsb2dpY2FsSWQ6IHJlYWRTdHJpbmcoZ2V0RmllbGQodiwgXCJsb2dpY2FsLWlkXCIpKSxcbiAgICBkaXNwb3NpdGlvbjogZGVjb2RlRGlzcG9zaXRpb24oZ2V0RmllbGQodiwgXCJkaXNwb3NpdGlvblwiKSksXG4gICAgcHJvZmlsZVN0YXRlOiByZWFkTGlzdE9mVTgoZ2V0RmllbGQodiwgXCJwcm9maWxlLXN0YXRlXCIpKSxcbiAgfTtcbn1cblxuZnVuY3Rpb24gZGVjb2RlRGlzcG9zaXRpb24odikge1xuICBleHBlY3RUYWcodiwgXCJlbnVtXCIpO1xuICByZXR1cm4gdi5jYXNlO1xufVxuXG5mdW5jdGlvbiBkZWNvZGVFZmZlY3RTdGF0ZSh2KSB7XG4gIHJldHVybiB7XG4gICAgb3BlcmF0aW9uSWQ6IHJlYWRTdHJpbmcoZ2V0RmllbGQodiwgXCJvcGVyYXRpb24taWRcIikpLFxuICAgIHByb2ZpbGU6IHJlYWRTdHJpbmcoZ2V0RmllbGQodiwgXCJwcm9maWxlXCIpKSxcbiAgICByZXNvdXJjZUlkOiByZWFkU3RyaW5nKGdldEZpZWxkKHYsIFwicmVzb3VyY2UtaWRcIikpLFxuICAgIHN0YXR1czogZGVjb2RlRW51bUNhc2UoZ2V0RmllbGQodiwgXCJzdGF0dXNcIikpLFxuICAgIGlkZW1wb3RlbmN5S2V5OiBkZWNvZGVPcHRpb25TdHJpbmcoZ2V0RmllbGQodiwgXCJpZGVtcG90ZW5jeS1rZXlcIikpLFxuICAgIHJlcGxheVBvbGljeTogZGVjb2RlRW51bUNhc2UoZ2V0RmllbGQodiwgXCJyZXBsYXktcG9saWN5XCIpKSxcbiAgICBwYXlsb2FkOiByZWFkTGlzdE9mVTgoZ2V0RmllbGQodiwgXCJwYXlsb2FkXCIpKSxcbiAgfTtcbn1cblxuZnVuY3Rpb24gZGVjb2RlQ2FwYWJpbGl0eVJlcXVpcmVtZW50KHYpIHtcbiAgcmV0dXJuIHtcbiAgICBuYW1lOiByZWFkU3RyaW5nKGdldEZpZWxkKHYsIFwibmFtZVwiKSksXG4gICAgc2NvcGU6IGRlY29kZU9wdGlvblN0cmluZyhnZXRGaWVsZCh2LCBcInNjb3BlXCIpKSxcbiAgICBjbGFpbXNKc29uOiByZWFkU3RyaW5nKGdldEZpZWxkKHYsIFwiY2xhaW1zLWpzb25cIikpLFxuICB9O1xufVxuXG5mdW5jdGlvbiBkZWNvZGVDb21wYXRpYmlsaXR5UmVxdWlyZW1lbnQodikge1xuICByZXR1cm4ge1xuICAgIGZlYXR1cmU6IHJlYWRTdHJpbmcoZ2V0RmllbGQodiwgXCJmZWF0dXJlXCIpKSxcbiAgICBtaW5pbXVtVmVyc2lvbjogZGVjb2RlT3B0aW9uU3RyaW5nKGdldEZpZWxkKHYsIFwibWluaW11bS12ZXJzaW9uXCIpKSxcbiAgICByZWFzb246IGRlY29kZU9wdGlvblN0cmluZyhnZXRGaWVsZCh2LCBcInJlYXNvblwiKSksXG4gIH07XG59XG5cbmZ1bmN0aW9uIGV4cGVjdFRhZyh2LCB0YWcpIHtcbiAgaWYgKCF2IHx8IHYudGFnICE9PSB0YWcpIHtcbiAgICB0aHJvdyBuZXcgRXJyb3IoYGV4cGVjdGVkIHZhbHVlIHRhZyAnJHt0YWd9JywgZ290ICR7SlNPTi5zdHJpbmdpZnkodj8udGFnKX1gKTtcbiAgfVxufVxuXG5mdW5jdGlvbiBnZXRGaWVsZChyZWNvcmRWYWwsIG5hbWUpIHtcbiAgZXhwZWN0VGFnKHJlY29yZFZhbCwgXCJyZWNvcmRcIik7XG4gIGNvbnN0IGVudHJ5ID0gcmVjb3JkVmFsLmZpZWxkcy5maW5kKChbbl0pID0+IG4gPT09IG5hbWUpO1xuICBpZiAoIWVudHJ5KSB0aHJvdyBuZXcgRXJyb3IoYHJlY29yZCBtaXNzaW5nIGZpZWxkICcke25hbWV9JyAoaGF2ZTogJHtyZWNvcmRWYWwuZmllbGRzLm1hcCgoW25dKSA9PiBuKS5qb2luKFwiLCBcIil9KWApO1xuICByZXR1cm4gZW50cnlbMV07XG59XG5cbmZ1bmN0aW9uIHJlYWRVMzIodikge1xuICBpZiAodj8udGFnID09PSBcInUzMlwiKSByZXR1cm4gdi52YWw7XG4gIGlmICh2Py50YWcgPT09IFwiczMyXCIpIHJldHVybiB2LnZhbCA+Pj4gMDtcbiAgdGhyb3cgbmV3IEVycm9yKGBleHBlY3RlZCB1MzIsIGdvdCAke0pTT04uc3RyaW5naWZ5KHY/LnRhZyl9YCk7XG59XG5cbmZ1bmN0aW9uIHJlYWRVNjQodikge1xuICBpZiAodj8udGFnID09PSBcInU2NFwiKSByZXR1cm4gdi52YWw7XG4gIGlmICh2Py50YWcgPT09IFwiczY0XCIpIHJldHVybiBCaWdJbnQuYXNVaW50Tig2NCwgdi52YWwpO1xuICB0aHJvdyBuZXcgRXJyb3IoYGV4cGVjdGVkIHU2NCwgZ290ICR7SlNPTi5zdHJpbmdpZnkodj8udGFnKX1gKTtcbn1cblxuZnVuY3Rpb24gcmVhZFN0cmluZyh2KSB7XG4gIGV4cGVjdFRhZyh2LCBcInN0cmluZ1wiKTtcbiAgcmV0dXJuIHYudmFsO1xufVxuXG5mdW5jdGlvbiByZWFkTGlzdE9mVTgodikge1xuICBleHBlY3RUYWcodiwgXCJsaXN0XCIpO1xuICBjb25zdCBvdXQgPSBuZXcgVWludDhBcnJheSh2Lml0ZW1zLmxlbmd0aCk7XG4gIGZvciAobGV0IGkgPSAwOyBpIDwgdi5pdGVtcy5sZW5ndGg7IGkrKykge1xuICAgIGNvbnN0IGl0ZW0gPSB2Lml0ZW1zW2ldO1xuICAgIGlmIChpdGVtLnRhZyA9PT0gXCJ1OFwiKSBvdXRbaV0gPSBpdGVtLnZhbCAmIDB4ZmY7XG4gICAgZWxzZSBpZiAoaXRlbS50YWcgPT09IFwiczhcIikgb3V0W2ldID0gaXRlbS52YWwgJiAweGZmO1xuICAgIGVsc2UgdGhyb3cgbmV3IEVycm9yKGBsaXN0PHU4PjogaXRlbSAke2l9IHRhZz0ke2l0ZW0udGFnfWApO1xuICB9XG4gIHJldHVybiBvdXQ7XG59XG5cbmZ1bmN0aW9uIGRlY29kZU9wdGlvblN0cmluZyh2KSB7XG4gIGV4cGVjdFRhZyh2LCBcIm9wdGlvblwiKTtcbiAgaWYgKHYucGF5bG9hZCA9PT0gdW5kZWZpbmVkKSByZXR1cm4gdW5kZWZpbmVkO1xuICByZXR1cm4gcmVhZFN0cmluZyh2LnBheWxvYWQpO1xufVxuXG5mdW5jdGlvbiBkZWNvZGVMaXN0T2YodiwgZGVjb2RlRWxlbSkge1xuICBleHBlY3RUYWcodiwgXCJsaXN0XCIpO1xuICByZXR1cm4gdi5pdGVtcy5tYXAoZGVjb2RlRWxlbSk7XG59XG5cbmZ1bmN0aW9uIGRlY29kZUVudW1DYXNlKHYpIHtcbiAgZXhwZWN0VGFnKHYsIFwiZW51bVwiKTtcbiAgcmV0dXJuIHYuY2FzZTtcbn1cblxuZnVuY3Rpb24gZGlnZXN0VG9XaXJlKGQpIHtcbiAgcmV0dXJuIHsgYWxnb3JpdGhtOiBkLnRhZywgZGlnZXN0OiBieXRlc1RvSGV4KGQudmFsKSB9O1xufVxuXG5mdW5jdGlvbiBlbmNvZGluZ1RvV2lyZShlKSB7XG4gIGlmIChlLnRhZyA9PT0gXCJjdXN0b21cIikgcmV0dXJuIHsga2luZDogXCJjdXN0b21cIiwgdmFsOiBlLnZhbCB9O1xuICByZXR1cm4geyBraW5kOiBlLnRhZyB9O1xufVxuXG5mdW5jdGlvbiByZXNvdXJjZVRvV2lyZShyKSB7XG4gIGNvbnN0IG91dCA9IHtcbiAgICBwcm9maWxlOiByLnByb2ZpbGUsXG4gICAgbG9naWNhbF9pZDogci5sb2dpY2FsSWQsXG4gICAgZGlzcG9zaXRpb246IHIuZGlzcG9zaXRpb24sXG4gIH07XG4gIGlmIChyLnByb2ZpbGVTdGF0ZSAmJiByLnByb2ZpbGVTdGF0ZS5sZW5ndGggPiAwKSB7XG4gICAgb3V0LnByb2ZpbGVfc3RhdGUgPSBBcnJheS5mcm9tKHIucHJvZmlsZVN0YXRlKTtcbiAgfVxuICByZXR1cm4gb3V0O1xufVxuXG5mdW5jdGlvbiBlZmZlY3RUb1dpcmUoZSkge1xuICBjb25zdCBvdXQgPSB7XG4gICAgb3BlcmF0aW9uX2lkOiBlLm9wZXJhdGlvbklkLFxuICAgIHByb2ZpbGU6IGUucHJvZmlsZSxcbiAgICByZXNvdXJjZTogZS5yZXNvdXJjZUlkLFxuICAgIHN0YXR1czogZS5zdGF0dXMsXG4gICAgcmVwbGF5X3BvbGljeTogZS5yZXBsYXlQb2xpY3ksXG4gIH07XG4gIGlmIChlLmlkZW1wb3RlbmN5S2V5ICE9PSB1bmRlZmluZWQpIG91dC5pZGVtcG90ZW5jeV9rZXkgPSBlLmlkZW1wb3RlbmN5S2V5O1xuICBpZiAoZS5wYXlsb2FkICYmIGUucGF5bG9hZC5sZW5ndGggPiAwKSBvdXQucGF5bG9hZCA9IEFycmF5LmZyb20oZS5wYXlsb2FkKTtcbiAgcmV0dXJuIG91dDtcbn1cblxuZnVuY3Rpb24gY2FwYWJpbGl0eVRvV2lyZShjKSB7XG4gIGNvbnN0IG91dCA9IHsgbmFtZTogYy5uYW1lIH07XG4gIGlmIChjLnNjb3BlICE9PSB1bmRlZmluZWQpIG91dC5zY29wZSA9IGMuc2NvcGU7XG4gIGlmIChjLmNsYWltc0pzb24gJiYgYy5jbGFpbXNKc29uLmxlbmd0aCA+IDApIHtcbiAgICBvdXQuY2xhaW1zID0gSlNPTi5wYXJzZShjLmNsYWltc0pzb24pO1xuICB9XG4gIHJldHVybiBvdXQ7XG59XG5cbmZ1bmN0aW9uIGNvbXBhdGliaWxpdHlUb1dpcmUoYykge1xuICBjb25zdCBvdXQgPSB7IGZlYXR1cmU6IGMuZmVhdHVyZSB9O1xuICBpZiAoYy5taW5pbXVtVmVyc2lvbiAhPT0gdW5kZWZpbmVkKSBvdXQubWluaW11bV92ZXJzaW9uID0gYy5taW5pbXVtVmVyc2lvbjtcbiAgaWYgKGMucmVhc29uICE9PSB1bmRlZmluZWQpIG91dC5yZWFzb24gPSBjLnJlYXNvbjtcbiAgcmV0dXJuIG91dDtcbn1cblxuZnVuY3Rpb24gYm9keVRvV2lyZShiKSB7XG4gIGNvbnN0IG91dCA9IHtcbiAgICBlbnZlbG9wZV92ZXJzaW9uOiBiLmVudmVsb3BlVmVyc2lvbixcbiAgICBwcm9maWxlX3ZlcnNpb246IGIucHJvZmlsZVZlcnNpb24udmFsdWUsXG4gICAgd29ya2xvYWRfaWQ6IHdvcmtsb2FkSWRUb1V1aWQoYi53b3JrbG9hZElkKSxcbiAgICBzb3VyY2VfZ2VuZXJhdGlvbjogTnVtYmVyKGIuc291cmNlR2VuZXJhdGlvbi52YWx1ZSksXG4gICAgY29tcG9uZW50OiB7XG4gICAgICBuYW1lOiBiLmNvbXBvbmVudC5uYW1lLFxuICAgICAgdmVyc2lvbjogYi5jb21wb25lbnQudmVyc2lvbixcbiAgICAgIGRpZ2VzdDogZGlnZXN0VG9XaXJlKGIuY29tcG9uZW50LmRpZ2VzdCksXG4gICAgfSxcbiAgICBsb2dpY2FsX3N0YXRlOiB7XG4gICAgICBlbmNvZGluZzogZW5jb2RpbmdUb1dpcmUoYi5sb2dpY2FsU3RhdGUuZW5jb2RpbmcpLFxuICAgICAgYnl0ZXM6IEFycmF5LmZyb20oYi5sb2dpY2FsU3RhdGUuYnl0ZXMpLFxuICAgIH0sXG4gIH07XG4gIGlmIChiLmdyYXBoSWQgIT09IHVuZGVmaW5lZCkgb3V0LmdyYXBoX2lkID0gYi5ncmFwaElkO1xuICBpZiAoYi5yZXNvdXJjZVN0YXRlICYmIGIucmVzb3VyY2VTdGF0ZS5sZW5ndGggPiAwKSB7XG4gICAgb3V0LnJlc291cmNlX3N0YXRlID0gYi5yZXNvdXJjZVN0YXRlLm1hcChyZXNvdXJjZVRvV2lyZSk7XG4gIH1cbiAgaWYgKGIuZWZmZWN0U3RhdGUgJiYgYi5lZmZlY3RTdGF0ZS5sZW5ndGggPiAwKSB7XG4gICAgb3V0LmVmZmVjdF9zdGF0ZSA9IGIuZWZmZWN0U3RhdGUubWFwKGVmZmVjdFRvV2lyZSk7XG4gIH1cbiAgaWYgKGIuY2FwYWJpbGl0eVJlcXVpcmVtZW50cyAmJiBiLmNhcGFiaWxpdHlSZXF1aXJlbWVudHMubGVuZ3RoID4gMCkge1xuICAgIG91dC5jYXBhYmlsaXR5X3JlcXVpcmVtZW50cyA9IGIuY2FwYWJpbGl0eVJlcXVpcmVtZW50cy5tYXAoY2FwYWJpbGl0eVRvV2lyZSk7XG4gIH1cbiAgaWYgKGIuY29tcGF0aWJpbGl0eVJlcXVpcmVtZW50cyAmJiBiLmNvbXBhdGliaWxpdHlSZXF1aXJlbWVudHMubGVuZ3RoID4gMCkge1xuICAgIG91dC5jb21wYXRpYmlsaXR5X3JlcXVpcmVtZW50cyA9IGIuY29tcGF0aWJpbGl0eVJlcXVpcmVtZW50cy5tYXAoY29tcGF0aWJpbGl0eVRvV2lyZSk7XG4gIH1cbiAgcmV0dXJuIG91dDtcbn1cblxuZnVuY3Rpb24gZW52ZWxvcGVXaXRUb1dpcmUoZSkge1xuICByZXR1cm4ge1xuICAgIGJvZHk6IGJvZHlUb1dpcmUoZS5ib2R5KSxcbiAgICBpbnRlZ3JpdHk6IGRpZ2VzdFRvV2lyZShlLmludGVncml0eSksXG4gIH07XG59XG5cbmZ1bmN0aW9uIGFzc2VydEJpZ0ludFNhZmUodmFsdWUsIHBhdGgsIG1heFNhZmUpIHtcbiAgaWYgKHR5cGVvZiB2YWx1ZSA9PT0gXCJiaWdpbnRcIikge1xuICAgIGlmICh2YWx1ZSA8IDBuIHx8IHZhbHVlID4gbWF4U2FmZSkge1xuICAgICAgdGhyb3cgbmV3IEVycm9yKFxuICAgICAgICBgW2Jyb3dzZXItbWFpbl0gZW52ZWxvcGUgZmllbGQgJyR7cGF0aH0nIGhhcyBCaWdJbnQgdmFsdWUgJHt2YWx1ZX0gdGhhdCBgICtcbiAgICAgICAgICBgZXhjZWVkcyBOdW1iZXIuTUFYX1NBRkVfSU5URUdFUiAoJHtOdW1iZXIuTUFYX1NBRkVfSU5URUdFUn0pLiBgICtcbiAgICAgICAgICBgQ29udmVydGluZyB0byBOdW1iZXIgd291bGQgbG9zZSBwcmVjaXNpb24uYCxcbiAgICAgICk7XG4gICAgfVxuICAgIHJldHVybjtcbiAgfVxuICBpZiAoQXJyYXkuaXNBcnJheSh2YWx1ZSkpIHtcbiAgICBmb3IgKGxldCBpID0gMDsgaSA8IHZhbHVlLmxlbmd0aDsgaSsrKSB7XG4gICAgICBhc3NlcnRCaWdJbnRTYWZlKHZhbHVlW2ldLCBgJHtwYXRofVske2l9XWAsIG1heFNhZmUpO1xuICAgIH1cbiAgICByZXR1cm47XG4gIH1cbiAgaWYgKHZhbHVlICYmIHR5cGVvZiB2YWx1ZSA9PT0gXCJvYmplY3RcIikge1xuICAgIGZvciAoY29uc3QgW2ssIHZdIG9mIE9iamVjdC5lbnRyaWVzKHZhbHVlKSkge1xuICAgICAgYXNzZXJ0QmlnSW50U2FmZSh2LCBgJHtwYXRofS4ke2t9YCwgbWF4U2FmZSk7XG4gICAgfVxuICB9XG59XG4iXSwKICAibWFwcGluZ3MiOiAiOzs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7QUFvQkEsU0FBUyxZQUFZLE1BQU07QUFDekIsU0FBTyxNQUFNO0FBQ1gsVUFBTSxJQUFJO0FBQUEsTUFDUixvQkFBb0IsSUFBSTtBQUFBLElBSTFCO0FBQUEsRUFDRjtBQUNGO0FBN0JBLElBK0JhLFVBQ0EsV0FDQSxNQUNBLFNBQ0EsT0FDQTtBQXBDYjtBQUFBO0FBK0JPLElBQU0sV0FBVyxZQUFZLFVBQVU7QUFDdkMsSUFBTSxZQUFZLFlBQVksV0FBVztBQUN6QyxJQUFNLE9BQU8sWUFBWSxNQUFNO0FBQy9CLElBQU0sVUFBVSxZQUFZLFNBQVM7QUFDckMsSUFBTSxRQUFRLFlBQVksT0FBTztBQUNqQyxJQUFNLE9BQU8sWUFBWSxNQUFNO0FBQUE7QUFBQTs7O0FDK0gvQixTQUFTLGFBQWEsT0FBOEI7QUFDekQsU0FBTyxHQUFHLE1BQU0sT0FBTyxJQUFJLE1BQU0sSUFBSTtBQUN2QztBQUtPLFNBQVMsc0JBQXNCLE9BQThCO0FBQ2xFLFFBQU0sV0FBVyxNQUFNLFFBQVEsTUFBTSxHQUFHLEVBQUUsQ0FBQztBQUMzQyxNQUFJLE1BQU0sU0FBUyxVQUFVO0FBQzNCLFdBQU8sR0FBRyxNQUFNLE9BQU8sSUFBSSxNQUFNLE9BQU87RUFDMUM7QUFDQSxTQUFPLEdBQUcsTUFBTSxPQUFPLElBQUksTUFBTSxJQUFJLElBQUksTUFBTSxPQUFPO0FBQ3hEO0FBS08sU0FBUyxpQkFDZCxHQUNBLEdBQ0EsZUFBZSxPQUNOO0FBQ1QsUUFBTSxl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QUksZ0JBQWdCO0FBQUEsRUFDN0U7QUFDQSxNQUFJLEVBQUUsNkJBQTZCLEVBQUUsMEJBQTBCLFNBQVMsR0FBRztBQUN6RSxRQUFJLDZCQUE2QixFQUFFLDBCQUEwQixJQUFJLG1CQUFtQjtBQUFBLEVBQ3RGO0FBQ0EsU0FBTztBQUNUO0FBRUEsU0FBUyxrQkFBa0IsR0FBRztBQUM1QixTQUFPO0FBQUEsSUFDTCxNQUFNLFdBQVcsRUFBRSxJQUFJO0FBQUEsSUFDdkIsV0FBVyxhQUFhLEVBQUUsU0FBUztBQUFBLEVBQ3JDO0FBQ0Y7QUFFQSxTQUFTLGlCQUFpQixPQUFPLE1BQU0sU0FBUztBQUM5QyxNQUFJLE9BQU8sVUFBVSxVQUFVO0FBQzdCLFFBQUksUUFBUSxNQUFNLFFBQVEsU0FBUztBQUNqQyxZQUFNLElBQUk7QUFBQSxRQUNSLGtDQUFrQyxJQUFJLHNCQUFzQixLQUFLLDBDQUMzQixPQUFPLGdCQUFnQjtBQUFBLE1BRS9EO0FBQUEsSUFDRjtBQUNBO0FBQUEsRUFDRjtBQUNBLE1BQUksTUFBTSxRQUFRLEtBQUssR0FBRztBQUN4QixhQUFTLElBQUksR0FBRyxJQUFJLE1BQU0sUUFBUSxLQUFLO0FBQ3JDLHVCQUFpQixNQUFNLENBQUMsR0FBRyxHQUFHLElBQUksSUFBSSxDQUFDLEtBQUssT0FBTztBQUFBLElBQ3JEO0FBQ0E7QUFBQSxFQUNGO0FBQ0EsTUFBSSxTQUFTLE9BQU8sVUFBVSxVQUFVO0FBQ3RDLGVBQVcsQ0FBQyxHQUFHLENBQUMsS0FBSyxPQUFPLFFBQVEsS0FBSyxHQUFHO0FBQzFDLHVCQUFpQixHQUFHLEdBQUcsSUFBSSxJQUFJLENBQUMsSUFBSSxPQUFPO0FBQUEsSUFDN0M7QUFBQSxFQUNGO0FBQ0Y7IiwKICAibmFtZXMiOiBbImlkeCIsICJ0YWciLCAiaG9zdENhbGwiLCAiaG9zdENhbGwiLCAiSE9TVF9FUlJfSU5WQUxJRCIsICJlcnIiLCAic2xvdCIsICJob3N0Q2FsbCIsICJlcnJQdHIiLCAiX2VuYyIsICJfZGVjIiwgIl9lbmMiLCAiX2RlYyIsICJlcnJUZXh0IiwgImVyciIsICJlcnJUZXh0IiwgImVyciIsICJlcnJUZXh0IiwgInJlYWRTdHJpbmciLCAicmVhZExpc3RPZlU4Il0KfQo=
