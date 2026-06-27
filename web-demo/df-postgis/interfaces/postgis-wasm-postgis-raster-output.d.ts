/** @module Interface postgis:wasm/postgis-raster-output@0.1.0 **/
export function stAsPng(rast: Raster, band: number): Uint8Array;
export function stAsTiff(rast: Raster): Uint8Array;
export type Raster = import('./postgis-wasm-postgis-raster-types.js').Raster;
export type RasterError = import('./postgis-wasm-postgis-raster-types.js').RasterError;
