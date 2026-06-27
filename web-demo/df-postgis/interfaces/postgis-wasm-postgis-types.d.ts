/** @module Interface postgis:wasm/postgis-types@0.1.0 **/
export interface Coord {
  x: number,
  y: number,
}
export interface CoordZ {
  x: number,
  y: number,
  z: number,
}
export interface CoordZm {
  x: number,
  y: number,
  z?: number,
  m?: number,
}
export interface Bbox {
  minX: number,
  minY: number,
  maxX: number,
  maxY: number,
}
export interface Box3d {
  minX: number,
  minY: number,
  minZ: number,
  maxX: number,
  maxY: number,
  maxZ: number,
}
/**
 * # Variants
 * 
 * ## `"point"`
 * 
 * ## `"line-string"`
 * 
 * ## `"polygon"`
 * 
 * ## `"multi-point"`
 * 
 * ## `"multi-line-string"`
 * 
 * ## `"multi-polygon"`
 * 
 * ## `"geometry-collection"`
 */
export type GeometryType = 'point' | 'line-string' | 'polygon' | 'multi-point' | 'multi-line-string' | 'multi-polygon' | 'geometry-collection';
export type PostgisError = PostgisErrorInvalidGeometry | PostgisErrorParseError | PostgisErrorUnsupportedOperation | PostgisErrorNumericError | PostgisErrorSridMismatch | PostgisErrorGeneral;
export interface PostgisErrorInvalidGeometry {
  tag: 'invalid-geometry',
  val: string,
}
export interface PostgisErrorParseError {
  tag: 'parse-error',
  val: string,
}
export interface PostgisErrorUnsupportedOperation {
  tag: 'unsupported-operation',
  val: string,
}
export interface PostgisErrorNumericError {
  tag: 'numeric-error',
  val: string,
}
export interface PostgisErrorSridMismatch {
  tag: 'srid-mismatch',
  val: string,
}
export interface PostgisErrorGeneral {
  tag: 'general',
  val: string,
}
export interface BufferParams {
  quadSegs?: number,
  endCap?: string,
  join?: string,
  mitreLimit?: number,
}
export interface Extremes {
  xMinPoint: Coord,
  xMaxPoint: Coord,
  yMinPoint: Coord,
  yMaxPoint: Coord,
}
export interface InscribedCircle {
  center: Coord,
  nearest: Coord,
  radius: number,
}
export interface ValidDetail {
  valid: boolean,
  reason?: string,
  location?: Coord,
}
export interface CoordinateStats {
  xMin: number,
  xMax: number,
  xAvg: number,
  yMin: number,
  yMax: number,
  yAvg: number,
  zMin?: number,
  zMax?: number,
  zAvg?: number,
  count: number,
}

export class Geography {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  static fromWkt(wkt: string): Geography;
  static fromWkb(wkb: Uint8Array): Geography;
  static fromGeojson(json: string): Geography;
  static point(lon: number, lat: number): Geography;
  asWkt(): string;
  asWkb(): Uint8Array;
  asGeojson(): string;
  geometryType(): GeometryType;
  srid(): number | undefined;
  isEmpty(): boolean;
  clone(): Geography;
  distance(other: Geography): number;
  length(): number;
  area(): number;
  perimeter(): number;
  azimuth(other: Geography): number | undefined;
  project(azimuth: number, distance: number): Geography;
  toGeometry(): Geometry;
}

export class Geometry {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  static fromWkt(wkt: string): Geometry;
  static fromWkb(wkb: Uint8Array): Geometry;
  static fromGeojson(json: string): Geometry;
  static point(x: number, y: number): Geometry;
  static pointZ(x: number, y: number, z: number): Geometry;
  static lineString(coords: Array<Coord>): Geometry;
  static polygon(exterior: Array<Coord>, holes: Array<Array<Coord>>): Geometry;
  asWkt(): string;
  asWkb(): Uint8Array;
  asGeojson(): string;
  geometryType(): GeometryType;
  srid(): number | undefined;
  setSrid(srid: number): Geometry;
  numDimensions(): number;
  isEmpty(): boolean;
  clone(): Geometry;
}
