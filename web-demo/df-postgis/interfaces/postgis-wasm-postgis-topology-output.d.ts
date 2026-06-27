/** @module Interface postgis:wasm/postgis-topology-output@0.1.0 **/
export function getNodeGeometry(topo: Topology, node: number): Geometry;
export function getEdgeGeometry(topo: Topology, edge: number): Geometry;
export function getFaceGeometry(topo: Topology, face: number): Geometry;
export function asTopojson(topo: Topology): string;
export type Topology = import('./postgis-wasm-postgis-topology-types.js').Topology;
export type TopologyError = import('./postgis-wasm-postgis-topology-types.js').TopologyError;
export type Geometry = import('./postgis-wasm-postgis-types.js').Geometry;
