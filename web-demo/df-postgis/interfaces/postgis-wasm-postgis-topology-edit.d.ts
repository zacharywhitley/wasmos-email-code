/** @module Interface postgis:wasm/postgis-topology-edit@0.1.0 **/
export function addIsoNode(topo: Topology, face: number | undefined, point: Geometry): number;
export function addIsoEdge(topo: Topology, anode: number, anothernode: number, line: Geometry): number;
export function modEdgeSplit(topo: Topology, edge: number, point: Geometry): number;
export function newEdgesSplit(topo: Topology, edge: number, point: Geometry): number;
export function modEdgeHeal(topo: Topology, anedge: number, anotheredge: number): number;
export function addFace(topo: Topology, poly: Geometry, force: boolean): number;
export function removeFace(topo: Topology, face: number): void;
export type Topology = import('./postgis-wasm-postgis-topology-types.js').Topology;
export type TopologyError = import('./postgis-wasm-postgis-topology-types.js').TopologyError;
export type Geometry = import('./postgis-wasm-postgis-types.js').Geometry;
