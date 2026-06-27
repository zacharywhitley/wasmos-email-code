/** @module Interface postgis:wasm/postgis-topology-types@0.1.0 **/
export function fromBytes(b: Uint8Array): Topology;
export type TopologyError = TopologyErrorInvalidTopology | TopologyErrorNodeNotFound | TopologyErrorEdgeNotFound | TopologyErrorFaceNotFound | TopologyErrorGeneral;
export interface TopologyErrorInvalidTopology {
  tag: 'invalid-topology',
  val: string,
}
export interface TopologyErrorNodeNotFound {
  tag: 'node-not-found',
  val: number,
}
export interface TopologyErrorEdgeNotFound {
  tag: 'edge-not-found',
  val: number,
}
export interface TopologyErrorFaceNotFound {
  tag: 'face-not-found',
  val: number,
}
export interface TopologyErrorGeneral {
  tag: 'general',
  val: string,
}

export class Topology {
  constructor(name: string, srid: number, precision: number)
  name(): string;
  srid(): number;
  precision(): number;
  nodeCount(): number;
  edgeCount(): number;
  faceCount(): number;
  toBytes(): Uint8Array;
}
