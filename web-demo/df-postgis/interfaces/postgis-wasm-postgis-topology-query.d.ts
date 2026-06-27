/** @module Interface postgis:wasm/postgis-topology-query@0.1.0 **/
export function getNodeByPoint(topo: Topology, point: Geometry, tolerance: number): number;
export function getEdgeByPoint(topo: Topology, point: Geometry, tolerance: number): number;
export function validateTopology(topo: Topology): Array<string>;
export type Topology = import('./postgis-wasm-postgis-topology-types.js').Topology;
export type TopologyError = import('./postgis-wasm-postgis-topology-types.js').TopologyError;
export type Geometry = import('./postgis-wasm-postgis-types.js').Geometry;
