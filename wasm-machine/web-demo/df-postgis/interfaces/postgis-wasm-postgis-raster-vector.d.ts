/** @module Interface postgis:wasm/postgis-raster-vector@0.1.0 **/
export function stDumpAsPolygons(rast: Raster, band: number): Array<[Geometry, number]>;
export function stPixelAsPolygons(rast: Raster, band: number): Array<[Geometry, number]>;
export function stPolygon(rast: Raster, band: number): Geometry;
export type Raster = import('./postgis-wasm-postgis-raster-types.js').Raster;
export type RasterError = import('./postgis-wasm-postgis-raster-types.js').RasterError;
export type Geometry = import('./postgis-wasm-postgis-types.js').Geometry;
