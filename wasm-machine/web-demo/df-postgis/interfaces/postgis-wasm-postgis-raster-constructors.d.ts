/** @module Interface postgis:wasm/postgis-raster-constructors@0.1.0 **/
export function stMakeEmptyRaster(width: number, height: number, upperLeftX: number, upperLeftY: number, scaleX: number, scaleY: number, skewX: number, skewY: number, srid: number): Raster;
export function stAddBand(rast: Raster, pixelT: PixelType, initialValue: number, noDataValue: number | undefined): Raster;
export type Raster = import('./postgis-wasm-postgis-raster-types.js').Raster;
export type RasterError = import('./postgis-wasm-postgis-raster-types.js').RasterError;
export type PixelType = import('./postgis-wasm-postgis-raster-types.js').PixelType;
