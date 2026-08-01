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
  type RuntimeGuestBoot,
  type RuntimeGuestDriver,
  type RuntimeImportBinding,
  type DecomposeManifest,
} from '@tegmentum/wasmos-browser';

// -----------------------------------------------------------------
// Entry-point signatures.
// -----------------------------------------------------------------

async function bootFromBytes(bytes: Uint8Array): Promise<RuntimeGuestBoot> {
  return await bootRuntimeGuest(bytes);
}

async function bootFromArrayBuffer(ab: ArrayBuffer): Promise<RuntimeGuestBoot> {
  return await bootRuntimeGuest(ab);
}

async function bootFromModule(mod: WebAssembly.Module): Promise<RuntimeGuestBoot> {
  return await bootRuntimeGuest(mod);
}

async function bootFromUrl(url: string): Promise<RuntimeGuestBoot> {
  return await bootRuntimeGuestFromUrl(url);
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

export {
  bootFromBytes,
  bootFromArrayBuffer,
  bootFromModule,
  bootFromUrl,
  exerciseDriver,
};
