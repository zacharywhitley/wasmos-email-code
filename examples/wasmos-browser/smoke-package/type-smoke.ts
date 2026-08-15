// Type-check smoke test — imports through the published exports map
// and forces TypeScript to resolve every public shape. If the types
// were missing (or wrong), this file would light up with red squigglies
// under `tsc --noEmit`.
//
// Run:
//   cd smoke-package
//   npx tsc --noEmit -p tsconfig.json

import {
  bootRuntimeGuest,
  bootRuntimeGuestFromUrl,
  readRuntimeGuestBytes,
  preRegisterPrecompiledModules,
  hostRegisterPrecompiledModule,
  RuntimeGuestError,
  jspiAvailable,
  registerRouter,
  clearRouters,
  type RuntimeGuestBoot,
  type RuntimeGuestJspiBoot,
  type RuntimeGuestAnyBoot,
  type RuntimeGuestDriver,
  type RuntimeGuestJspiDriver,
  type AnyRuntimeGuestDriver,
  type RuntimeImportBinding,
  type DecomposeManifest,
  type BootRuntimeGuestOptions,
  type ComponentIntrospection,
  type ComponentExternEntry,
  type ComponentImportResource,
} from '@tegmentum/wasmos-browser';

// -----------------------------------------------------------------
// Entry-point signatures.
//
// The omitted-options overload now returns {@link RuntimeGuestAnyBoot}
// — the default `jspi` mode flipped from `false` to `"auto"` so
// browsers auto-enable the JSPI-Suspending compile route and clear
// Wall A (V8's 8 MB main-thread sync-compile cap) without every
// consumer having to opt in. Callers who still want the strict
// sync-only bundle must pass `{ jspi: false }` explicitly.
// -----------------------------------------------------------------

async function bootFromBytes(bytes: Uint8Array): Promise<RuntimeGuestAnyBoot> {
  return await bootRuntimeGuest(bytes);
}

async function bootFromArrayBuffer(ab: ArrayBuffer): Promise<RuntimeGuestAnyBoot> {
  return await bootRuntimeGuest(ab);
}

async function bootFromModule(mod: WebAssembly.Module): Promise<RuntimeGuestAnyBoot> {
  return await bootRuntimeGuest(mod);
}

async function bootFromUrl(url: string): Promise<RuntimeGuestAnyBoot> {
  return await bootRuntimeGuestFromUrl(url);
}

async function bootFromBytesSyncExplicit(bytes: Uint8Array): Promise<RuntimeGuestBoot> {
  return await bootRuntimeGuest(bytes, { jspi: false });
}

async function bootFromUrlSyncExplicit(url: string): Promise<RuntimeGuestBoot> {
  return await bootRuntimeGuestFromUrl(url, { jspi: false });
}

async function _readBytes(url: URL): Promise<Uint8Array> {
  return await readRuntimeGuestBytes(url);
}

// -----------------------------------------------------------------
// Driver surface — must accept every declared method with the right
// argument shapes.
// -----------------------------------------------------------------

function exerciseDriver(driver: RuntimeGuestDriver): void {
  const providerHandle: number = driver.registerHostProvider('wasi:foo/bar@0.1.0', 3);
  const componentHandle: number = driver.parseComponent(new Uint8Array(0));
  const rows: readonly RuntimeImportBinding[] = [{ interfaceName: 'wasi:foo/bar@0.1.0', providerHandle }];
  const instanceHandle: number = driver.instantiateWithImports(componentHandle, rows);
  const result: Uint8Array = driver.callExport(instanceHandle, 'run', new Uint8Array(0));
  void result;

  // decompose helpers
  const hash = new Uint8Array(32);
  driver.provideprecompiledModule(hash, 1n);
  driver.provideprecompiledModule(hash, 1);
  driver.provideprecompiledModuleWithBytes(hash, new Uint8Array(0), 1n);

  // low-level scratch alloc/free are on the driver surface too
  const p = driver.alloc(16, 4);
  driver.free(p, 16);

  // FU-1 (2026-08-15): introspect returns a typed ComponentIntrospection
  // manifest. The `resources` field is present only on `kind: "instance"`
  // imports whose interface contributes imported-resource types.
  const introspect: ComponentIntrospection = driver.introspect(instanceHandle);
  const world: string = introspect.world;
  const pkg: string = introspect.package;
  const imports: readonly ComponentExternEntry[] = introspect.imports;
  const exports: readonly ComponentExternEntry[] = introspect.exports;
  void world;
  void pkg;
  void exports;
  for (const entry of imports) {
    const _name: string = entry.name;
    const _signature: string = entry.signature;
    void _name;
    void _signature;
    if (entry.kind === 'instance' && entry.resources) {
      const resources: readonly ComponentImportResource[] = entry.resources;
      for (const res of resources) {
        const _res_name: string = res.name;
        const _typeIdx: number = res.typeIdx;
        void _res_name;
        void _typeIdx;
      }
    }
  }
}

// -----------------------------------------------------------------
// preRegisterPrecompiledModules — the v1 (modules only) and v2
// (modules + bytes) shapes.
// -----------------------------------------------------------------

function _v1(
  driver: RuntimeGuestDriver,
  manifest: DecomposeManifest,
  mods: Record<string, WebAssembly.Module>,
): number {
  return preRegisterPrecompiledModules(driver, manifest, mods);
}

function _v2(
  driver: RuntimeGuestDriver,
  manifest: DecomposeManifest,
  mods: Map<string, WebAssembly.Module>,
  bytes: Map<string, Uint8Array>,
): number {
  return preRegisterPrecompiledModules(driver, manifest, mods, bytes);
}

function _registerModule(mod: WebAssembly.Module): bigint {
  return hostRegisterPrecompiledModule(mod);
}

// -----------------------------------------------------------------
// Error subclass — must be constructable and expose the documented
// readonly fields.
// -----------------------------------------------------------------

function _makeError(): RuntimeGuestError {
  const e = new RuntimeGuestError('wasmcm_parse_v2', 2, 'boom', 0);
  const _fields: {
    site: string;
    tag: number;
    rawMessage: string;
    trapSubtag: number;
    name: 'RuntimeGuestError';
  } = { site: e.site, tag: e.tag, rawMessage: e.rawMessage, trapSubtag: e.trapSubtag, name: e.name };
  return e;
}

// Consume the boot bundle's raw slots so the interface is fully typed.
function _peekBoot(boot: RuntimeGuestBoot): void {
  const _memory: WebAssembly.Memory = boot.memory;
  const _module: WebAssembly.Module = boot.module;
  const _instance: WebAssembly.Instance = boot.instance;
  const _ex = boot.ex;
  const _driver: RuntimeGuestDriver = boot.driver;
  void _memory;
  void _module;
  void _instance;
  void _ex;
  void _driver;
}

// -----------------------------------------------------------------
// JSPI overloads — proves the boot function narrows to the async
// driver when `{ jspi: true }` is passed statically.
// -----------------------------------------------------------------

async function bootJspi(bytes: Uint8Array): Promise<RuntimeGuestJspiBoot> {
  return await bootRuntimeGuest(bytes, { jspi: true });
}

async function bootAuto(bytes: Uint8Array): Promise<RuntimeGuestAnyBoot> {
  return await bootRuntimeGuest(bytes, { jspi: 'auto' });
}

async function bootFromUrlJspi(url: string): Promise<RuntimeGuestJspiBoot> {
  return await bootRuntimeGuestFromUrl(url, { jspi: true });
}

async function exerciseJspiDriver(driver: RuntimeGuestJspiDriver): Promise<void> {
  const providerHandle: number = driver.registerHostProvider('wasi:foo/bar@0.1.0', 3);
  const componentHandle: number = driver.parseComponent(new Uint8Array(0));
  const rows: readonly RuntimeImportBinding[] = [
    { interfaceName: 'wasi:foo/bar@0.1.0', providerHandle },
  ];
  const instanceHandle: number = await driver.instantiateWithImports(componentHandle, rows);
  const result: Uint8Array = await driver.callExport(instanceHandle, 'run', new Uint8Array(0));
  void result;
  const flag: true = driver.jspi;
  void flag;
}

// Discriminate the `auto` union at runtime via the `jspi` tag.
async function branchAny(bytes: Uint8Array): Promise<void> {
  const boot = await bootRuntimeGuest(bytes, { jspi: 'auto' });
  if (boot.driver.jspi) {
    const r: Uint8Array = await boot.driver.callExport(0, 'x', new Uint8Array(0));
    void r;
  } else {
    const r: Uint8Array = boot.driver.callExport(0, 'x', new Uint8Array(0));
    void r;
  }
}

// jspiAvailable is a plain boolean probe.
function _probe(): boolean {
  return jspiAvailable();
}

// Router registration accepts both sync and async callbacks.
function _routers(): void {
  registerRouter(0, (funcIdx: number, args: Uint8Array): Uint8Array => new Uint8Array(0));
  registerRouter(1, async (funcIdx: number, args: Uint8Array): Promise<Uint8Array> => new Uint8Array(0));
  clearRouters();
}

// BootRuntimeGuestOptions must accept the `"auto"` literal.
function _opts(): BootRuntimeGuestOptions {
  return { jspi: 'auto' };
}

// AnyRuntimeGuestDriver is the union.
function _acceptAny(driver: AnyRuntimeGuestDriver): boolean {
  return driver.jspi;
}

// AnyRuntimeGuestDriver widens the JSPI-affected returns so a
// structural consumer that does not statically know the mode is
// forced by TypeScript to `await` before treating the value as a
// concrete handle or frame. This asserts the widened return shape
// that guards against the "Promise stored as u32 handle" trap.
async function _acceptAnyWidened(driver: AnyRuntimeGuestDriver): Promise<void> {
  const rawHandle: number | Promise<number> = driver.instantiateWithImports(
    0,
    [],
  );
  const rawFrame: Uint8Array | Promise<Uint8Array> = driver.callExport(
    0,
    'run',
    new Uint8Array(0),
  );
  // Awaiting is sound for both arms of the union.
  const handle: number = await rawHandle;
  const frame: Uint8Array = await rawFrame;
  void handle;
  void frame;
}

export {
  bootFromBytes,
  bootFromArrayBuffer,
  bootFromModule,
  bootFromUrl,
  bootFromBytesSyncExplicit,
  bootFromUrlSyncExplicit,
  bootJspi,
  bootAuto,
  bootFromUrlJspi,
  exerciseDriver,
  exerciseJspiDriver,
  branchAny,
};
