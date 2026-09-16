/** @module Interface postgis:wasm/postgis-aggregates@0.1.0 **/
export function stUnionAggregate(geoms: Array<Geometry>): Geometry;
export function stPolygonizeAggregate(geoms: Array<Geometry>): Geometry;
export function stMakeLineAggregate(points: Array<Geometry>): Geometry;
export function stClusterIntersectingAggregate(geoms: Array<Geometry>): Array<Geometry>;
export function stClusterWithinAggregate(geoms: Array<Geometry>, distance: number): Array<Geometry>;
export function stExtentThreed(geoms: Array<Geometry>): Bbox3d;
export type Geometry = import('./postgis-wasm-postgis-types.js').Geometry;
export type PostgisError = import('./postgis-wasm-postgis-types.js').PostgisError;
export interface Bbox3d {
  minX: number,
  minY: number,
  minZ: number,
  maxX: number,
  maxY: number,
  maxZ: number,
}
