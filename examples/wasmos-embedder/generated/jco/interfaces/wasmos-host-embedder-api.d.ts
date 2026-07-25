/** @module Interface wasmos:host/embedder-api@0.1.0 **/
export function dispatchHostCallback(callbackId: bigint, argsFrame: Uint8Array): Uint8Array;
/**
 * # Variants
 * 
 * ## `"invalid-component"`
 * 
 * ## `"unsatisfied-import"`
 * 
 * ## `"missing-export"`
 * 
 * ## `"host-callback-failed"`
 * 
 * ## `"trap"`
 * 
 * ## `"wit-mismatch"`
 * 
 * ## `"other"`
 */
export type ErrorCode = 'invalid-component' | 'unsatisfied-import' | 'missing-export' | 'host-callback-failed' | 'trap' | 'wit-mismatch' | 'other';
export interface Error {
  code: ErrorCode,
  message: string,
}
export interface ImportSatisfaction {
  interfaceName: string,
  provider: HostProvider,
}

export class HostProvider {
  constructor(interfaceName: string, numFuncs: number)
}

export class RuntimeInstance {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  static instantiate(componentBytes: Uint8Array, imports: Array<ImportSatisfaction>): RuntimeInstance;
  callExport(name: string, args: Uint8Array): Uint8Array;
  introspect(): string;
  verifyWorld(expectedWit: string): void;
}
