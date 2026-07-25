/** @module Interface wasmos:host/transport@0.1.0 **/
export function hostCompile(bytes: Uint8Array): ModuleHandle;
export function hostInstantiate(moduleHandle: ModuleHandle): InstanceHandle;
export function hostInstantiateWithImports(moduleHandle: ModuleHandle, importsFrame: Uint8Array): InstanceHandle;
export function hostInstanceExportFunc(instanceHandle: InstanceHandle, name: string): FuncHandle;
export function hostInstanceExportMemory(instanceHandle: InstanceHandle, name: string): MemoryHandle;
export function hostCall(funcHandle: FuncHandle, argsFrame: Uint8Array): Uint8Array;
export function hostCreateHostFunc(callbackId: bigint, ty: Uint8Array): FuncHandle;
export function hostMemoryRead(memoryHandle: MemoryHandle, offset: bigint, length: bigint): Uint8Array;
export function hostMemoryWrite(memoryHandle: MemoryHandle, offset: bigint, src: Uint8Array): void;
export function hostModuleImportsCount(moduleHandle: ModuleHandle): number;
export function hostModuleImportAt(moduleHandle: ModuleHandle, index: number): Uint8Array;
export type ModuleHandle = bigint;
export interface Error {
  tag: number,
  message: string,
  trapSubtag: number,
}
export type InstanceHandle = bigint;
export type MemoryHandle = bigint;
export type FuncHandle = bigint;
