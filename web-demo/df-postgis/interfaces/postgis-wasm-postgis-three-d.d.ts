/** @module Interface postgis:wasm/postgis-three-d@0.1.0 **/
export function stMakeLineThreed(points: Array<Geometry>): Geometry;
export function stReverseThreed(geom: Geometry): Geometry;
export function stCentroidThreed(geom: Geometry): Geometry;
export function stEnvelopeThreed(geom: Geometry): Geometry;
export function stBoundaryThreed(geom: Geometry): Geometry;
export type Geometry = import('./postgis-wasm-postgis-types.js').Geometry;
export type PostgisError = import('./postgis-wasm-postgis-types.js').PostgisError;
