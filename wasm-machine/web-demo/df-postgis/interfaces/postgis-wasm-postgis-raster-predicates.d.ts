/** @module Interface postgis:wasm/postgis-raster-predicates@0.1.0 **/
export function stRasterConvexHull(rast: Raster): Geometry;
export function stRasterIntersects(rast1: Raster, rast2: Raster): boolean;
export function stRasterContains(rast1: Raster, rast2: Raster): boolean;
export function stRasterWithin(rast1: Raster, rast2: Raster): boolean;
export function stRasterCovers(rast1: Raster, rast2: Raster): boolean;
export function stRasterOverlaps(rast1: Raster, rast2: Raster): boolean;
export function stRasterIntersectsGeom(rast: Raster, geom: Geometry): boolean;
export function stRasterContainsGeom(rast: Raster, geom: Geometry): boolean;
export type Raster = import('./postgis-wasm-postgis-raster-types.js').Raster;
export type RasterError = import('./postgis-wasm-postgis-raster-types.js').RasterError;
export type Geometry = import('./postgis-wasm-postgis-types.js').Geometry;
