/** @module Interface postgis:wasm/postgis-spatial-index@0.1.0 **/
export function createIndex(nodeCapacity: number): SpatialIndexHandle;
export function build(tree: SpatialIndexHandle): boolean;
export function insertWkb(tree: SpatialIndexHandle, wkb: Uint8Array, itemId: bigint): boolean;
export function queryEnvelope(tree: SpatialIndexHandle, minX: number, minY: number, maxX: number, maxY: number): BigUint64Array;
export function nearest(tree: SpatialIndexHandle, wkb: Uint8Array): bigint;
export function queryKnn(tree: SpatialIndexHandle, wkb: Uint8Array, k: number): BigUint64Array;
export function queryWithinDistance(tree: SpatialIndexHandle, wkb: Uint8Array, maxDistance: number): BigUint64Array;
export function destroyIndex(tree: SpatialIndexHandle): void;
export type SpatialIndexHandle = bigint;
