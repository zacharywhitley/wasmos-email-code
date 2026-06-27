/** @module Interface sqlite:extension/metadata@0.1.0 **/
export type FunctionFlags = import('./sqlite-extension-types.js').FunctionFlags;
export interface ScalarFunctionSpec {
  id: bigint,
  name: string,
  numArgs: number,
  funcFlags: FunctionFlags,
}
export interface AggregateFunctionSpec {
  id: bigint,
  name: string,
  numArgs: number,
  funcFlags: FunctionFlags,
  isWindow: boolean,
}
export interface CollationSpec {
  id: bigint,
  name: string,
}
export type Capability = import('./sqlite-extension-policy.js').Capability;
export interface Manifest {
  name: string,
  version: string,
  scalarFunctions: Array<ScalarFunctionSpec>,
  aggregateFunctions: Array<AggregateFunctionSpec>,
  collations: Array<CollationSpec>,
  hasAuthorizer: boolean,
  hasUpdateHook: boolean,
  hasCommitHook: boolean,
  declaredCapabilities: Array<Capability>,
}
