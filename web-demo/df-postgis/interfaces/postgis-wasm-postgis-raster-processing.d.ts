/** @module Interface postgis:wasm/postgis-raster-processing@0.1.0 **/
export function stSlope(rast: Raster, band: number): Raster;
export function stAspect(rast: Raster, band: number): Raster;
export function stHillShade(rast: Raster, band: number, azimuth: number, altitude: number): Raster;
export function stRoughness(rast: Raster, band: number): Raster;
export function stTri(rast: Raster, band: number): Raster;
export function stTpi(rast: Raster, band: number): Raster;
export function stResize(rast: Raster, width: number, height: number, algorithm: string): Raster;
export function stRescale(rast: Raster, scaleX: number, scaleY: number, algorithm: string): Raster;
export type Raster = import('./postgis-wasm-postgis-raster-types.js').Raster;
export type RasterError = import('./postgis-wasm-postgis-raster-types.js').RasterError;
