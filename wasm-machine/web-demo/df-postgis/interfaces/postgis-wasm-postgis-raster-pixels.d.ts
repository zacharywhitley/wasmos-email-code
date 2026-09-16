/** @module Interface postgis:wasm/postgis-raster-pixels@0.1.0 **/
export function stSetValues(rast: Raster, band: number, x: number, y: number, values: Array<Float64Array>): Raster;
export function stPixelAsPolygon(rast: Raster, x: number, y: number): Geometry;
export function stPixelAsCentroid(rast: Raster, x: number, y: number): Geometry;
export function stNearestValue(rast: Raster, band: number, x: number, y: number): number;
export function stPixelOfValue(rast: Raster, band: number, searchValue: number): Array<PixelCoord>;
export function stDumpValues(rast: Raster, band: number): Array<Float64Array>;
export function stRasterToWorldCoordX(rast: Raster, col: number, row: number): number;
export function stRasterToWorldCoordY(rast: Raster, col: number, row: number): number;
export function stWorldToRasterCoord(rast: Raster, wx: number, wy: number): [number, number];
export type Raster = import('./postgis-wasm-postgis-raster-types.js').Raster;
export type RasterError = import('./postgis-wasm-postgis-raster-types.js').RasterError;
export type Geometry = import('./postgis-wasm-postgis-types.js').Geometry;
export interface PixelCoord {
  x: number,
  y: number,
}
