/** @module Interface postgis:wasm/postgis-linear-ref@0.1.0 **/
export function stLineInterpolatePoint(geom: Geometry, fraction: number): Geometry;
export function stLineInterpolatePoints(geom: Geometry, fraction: number, repeat: boolean): Geometry;
export function stLineLocatePoint(line: Geometry, point: Geometry): number;
export function stLineSubstring(geom: Geometry, startFraction: number, endFraction: number): Geometry;
export function stAddPoint(line: Geometry, point: Geometry, position: number | undefined): Geometry;
export function stSetPoint(line: Geometry, position: number, point: Geometry): Geometry;
export function stRemovePoint(line: Geometry, offset: number): Geometry;
export function stAddMeasure(geom: Geometry, measureStart: number, measureEnd: number): Geometry;
export function stLocateAlong(geom: Geometry, measure: number): Geometry;
export function stLocateBetween(geom: Geometry, measureStart: number, measureEnd: number): Geometry;
export function stLineExtend(line: Geometry, startDistance: number, endDistance: number): Geometry;
export function stLineCrossingDirection(line1: Geometry, line2: Geometry): number;
export function stLineInterpolatePointThreed(geom: Geometry, fraction: number): Geometry;
export function stLocateBetweenElevations(geom: Geometry, zMin: number, zMax: number): Geometry;
export type Geometry = import('./postgis-wasm-postgis-types.js').Geometry;
export type PostgisError = import('./postgis-wasm-postgis-types.js').PostgisError;
