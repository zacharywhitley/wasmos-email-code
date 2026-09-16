/** @module Interface postgis:wasm/postgis-topology-topogeom@0.1.0 **/
export function createTopoGeom(topo: Topology, topoType: number, elements: Array<TopoElement>): TopoGeometry;
export type Topology = import('./postgis-wasm-postgis-topology-types.js').Topology;
export type TopologyError = import('./postgis-wasm-postgis-topology-types.js').TopologyError;
export type Geometry = import('./postgis-wasm-postgis-types.js').Geometry;
export interface TopoElement {
  id: number,
  elementType: number,
}

export class TopoGeometry {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  topoType(): number;
  elementCount(): number;
  getElements(): Array<TopoElement>;
  geometry(): Geometry;
  clear(): void;
}
