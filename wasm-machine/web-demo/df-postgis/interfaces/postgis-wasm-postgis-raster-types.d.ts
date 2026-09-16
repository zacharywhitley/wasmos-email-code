/** @module Interface postgis:wasm/postgis-raster-types@0.1.0 **/
export function fromBinary(bytes: Uint8Array): Raster;
export type RasterError = RasterErrorParseError | RasterErrorOutOfBounds | RasterErrorTypeMismatch | RasterErrorGeneral;
export interface RasterErrorParseError {
  tag: 'parse-error',
  val: string,
}
export interface RasterErrorOutOfBounds {
  tag: 'out-of-bounds',
  val: string,
}
export interface RasterErrorTypeMismatch {
  tag: 'type-mismatch',
  val: string,
}
export interface RasterErrorGeneral {
  tag: 'general',
  val: string,
}
/**
 * # Variants
 * 
 * ## `"bool1"`
 * 
 * ## `"uint8"`
 * 
 * ## `"int8"`
 * 
 * ## `"uint16"`
 * 
 * ## `"int16"`
 * 
 * ## `"uint32"`
 * 
 * ## `"int32"`
 * 
 * ## `"float32"`
 * 
 * ## `"float64"`
 */
export type PixelType = 'bool1' | 'uint8' | 'int8' | 'uint16' | 'int16' | 'uint32' | 'int32' | 'float32' | 'float64';

export class Raster {
  constructor()
  width(): number;
  height(): number;
  numBands(): number;
  georeference(): [number, number, number, number, number, number];
  srid(): number | undefined;
  value(band: number, x: number, y: number): number;
  asBinary(): Uint8Array;
}
