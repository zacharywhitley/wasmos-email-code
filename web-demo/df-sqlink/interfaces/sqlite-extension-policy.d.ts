/** @module Interface sqlite:extension/policy@0.1.0 **/
export type Method = import('./sqlite-extension-http.js').Method;
export interface HttpPolicy {
  allowedHosts: Array<string>,
  allowedMethods?: Array<Method>,
  maxBodyBytes?: bigint,
  timeoutMs?: number,
}
export interface FsPolicy {
  readablePrefixes: Array<string>,
  writablePrefixes: Array<string>,
  maxWriteBytesPerCall?: bigint,
}
export type Capability = CapabilitySpi | CapabilityPrepared | CapabilityTransaction | CapabilitySchema | CapabilityState | CapabilityCache | CapabilityRandom | CapabilityText | CapabilityHashing | CapabilityEncoding | CapabilityHttp;
export interface CapabilitySpi {
  tag: 'spi',
}
export interface CapabilityPrepared {
  tag: 'prepared',
}
export interface CapabilityTransaction {
  tag: 'transaction',
}
export interface CapabilitySchema {
  tag: 'schema',
}
export interface CapabilityState {
  tag: 'state',
}
export interface CapabilityCache {
  tag: 'cache',
}
export interface CapabilityRandom {
  tag: 'random',
}
export interface CapabilityText {
  tag: 'text',
}
export interface CapabilityHashing {
  tag: 'hashing',
}
export interface CapabilityEncoding {
  tag: 'encoding',
}
export interface CapabilityHttp {
  tag: 'http',
}
export interface LoadOptions {
  fuelPerCall?: bigint,
  memoryLimitBytes?: bigint,
  epochDeadlineMs?: bigint,
  httpPolicy?: HttpPolicy,
  fsPolicy?: FsPolicy,
  grant: Array<Capability>,
}
