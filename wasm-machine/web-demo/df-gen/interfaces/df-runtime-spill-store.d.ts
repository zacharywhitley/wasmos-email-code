/** @module Interface df:runtime/spill-store@0.1.0 **/
export function storeBlob(bytes: Uint8Array): number;
export function loadBlob(id: number): Uint8Array;
export function dropBlob(id: number): void;
export function residentBytes(): bigint;
export function setBudget(bytes: bigint): void;
