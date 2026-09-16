/** @module Interface sqlite:wasm/extension-loader@0.1.0 **/
export function loadExtension(path: string, options: LoadOptions): Manifest;
export function unloadExtension(name: string): void;
export function loadExtensionFromUri(uri: string, options: LoadOptions): Manifest;
export function registerResolver(scheme: string, path: string, options: LoadOptions): string;
export function unregisterResolver(scheme: string): void;
export function listResolvers(): Array<[string, string]>;
export function listCacheUris(): Array<UriCacheEntry>;
export function purgeCache(): bigint;
export function runFijiFunction(path: string, options: LoadOptions): string;
export function registerWasmProvider(id: string, path: string): void;
export interface LoaderError {
  code: number,
  message: string,
}
export type LoadOptions = import('./sqlite-extension-policy.js').LoadOptions;
export type Manifest = import('./sqlite-extension-metadata.js').Manifest;
export interface UriCacheEntry {
  uri: string,
  hash: string,
  fetchedAt: bigint,
}
