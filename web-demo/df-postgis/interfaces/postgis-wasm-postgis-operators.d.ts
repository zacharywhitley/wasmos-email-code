/** @module Interface postgis:wasm/postgis-operators@0.1.0 **/
export function opBboxIntersectsTwod(a: Geometry, b: Geometry): boolean;
export function opBboxIntersectsNd(a: Geometry, b: Geometry): boolean;
export function opKnnDistance(a: Geometry, b: Geometry): number;
export function opBboxDistance(a: Geometry, b: Geometry): number;
export function opEqualsSpatially(a: Geometry, b: Geometry): boolean;
export type Geometry = import('./postgis-wasm-postgis-types.js').Geometry;
