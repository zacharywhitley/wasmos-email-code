/** @module Interface postgis:wasm/postgis-clustering@0.1.0 **/
export function stClusterDbscan(geoms: Array<Geometry>, eps: number, minPoints: number): Array<number | undefined>;
export function stClusterKmeans(geoms: Array<Geometry>, k: number): Uint32Array;
export function stClusterIntersecting(geoms: Array<Geometry>): Array<Geometry>;
export function stClusterWithin(geoms: Array<Geometry>, distance: number): Array<Geometry>;
export type Geometry = import('./postgis-wasm-postgis-types.js').Geometry;
export type PostgisError = import('./postgis-wasm-postgis-types.js').PostgisError;
