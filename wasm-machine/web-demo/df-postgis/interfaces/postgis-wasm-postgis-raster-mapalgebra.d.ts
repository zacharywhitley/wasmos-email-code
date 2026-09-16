/** @module Interface postgis:wasm/postgis-raster-mapalgebra@0.1.0 **/
export function stMapAlgebra(rast: Raster, band: number, pixelT: PixelType, expression: string): Raster;
export function stMapAlgebra2(rast1: Raster, band1: number, rast2: Raster, band2: number, pixelT: PixelType, expression: string): Raster;
export function stReclass(rast: Raster, band: number, reclassExpr: string, pixelT: PixelType): Raster;
export type Raster = import('./postgis-wasm-postgis-raster-types.js').Raster;
export type RasterError = import('./postgis-wasm-postgis-raster-types.js').RasterError;
export type PixelType = import('./postgis-wasm-postgis-raster-types.js').PixelType;
