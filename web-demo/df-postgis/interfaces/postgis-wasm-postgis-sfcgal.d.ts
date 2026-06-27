/** @module Interface postgis:wasm/postgis-sfcgal@0.1.0 **/
export function stConvexHullThreed(wkb: Uint8Array): Uint8Array;
export function stUnionThreed(a: Uint8Array, b: Uint8Array): Uint8Array;
export function stIntersectionThreed(a: Uint8Array, b: Uint8Array): Uint8Array;
export function stDifferenceThreed(a: Uint8Array, b: Uint8Array): Uint8Array;
export function stTesselate(wkb: Uint8Array): Uint8Array;
export function stStraightSkeleton(wkb: Uint8Array): Uint8Array;
export function stApproximateMedialAxis(wkb: Uint8Array): Uint8Array;
export function stExtrude(wkb: Uint8Array, dx: number, dy: number, dz: number): Uint8Array;
export function stMinkowskiSum(a: Uint8Array, b: Uint8Array): Uint8Array;
export function stVolume(wkb: Uint8Array): number;
export function stAreaThreed(wkb: Uint8Array): number;
export function stDistanceThreed(a: Uint8Array, b: Uint8Array): number;
export function stTranslateThreed(wkb: Uint8Array, dx: number, dy: number, dz: number): Uint8Array;
export function stScaleThreed(wkb: Uint8Array, sx: number, sy: number, sz: number): Uint8Array;
export function stRotateThreed(wkb: Uint8Array, angle: number, ax: number, ay: number, az: number): Uint8Array;
export type PostgisError = import('./postgis-wasm-postgis-types.js').PostgisError;
