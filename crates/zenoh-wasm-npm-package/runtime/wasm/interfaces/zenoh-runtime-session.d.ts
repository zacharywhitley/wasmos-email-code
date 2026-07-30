/** @module Interface zenoh:runtime/session@0.1.0 **/
export function open(configJson5: string): Session;
export type LinkError = LinkErrorClosed | LinkErrorIo | LinkErrorOther;
export interface LinkErrorClosed {
  tag: 'closed',
}
export interface LinkErrorIo {
  tag: 'io',
  val: string,
}
export interface LinkErrorOther {
  tag: 'other',
  val: string,
}
export type SessionError = SessionErrorConfigParse | SessionErrorConnectFailed | SessionErrorAlreadyClosed | SessionErrorInvalidKeyExpr | SessionErrorOther;
export interface SessionErrorConfigParse {
  tag: 'config-parse',
  val: string,
}
export interface SessionErrorConnectFailed {
  tag: 'connect-failed',
  val: string,
}
export interface SessionErrorAlreadyClosed {
  tag: 'already-closed',
}
export interface SessionErrorInvalidKeyExpr {
  tag: 'invalid-key-expr',
  val: string,
}
export interface SessionErrorOther {
  tag: 'other',
  val: string,
}
export interface SourceInfo {
  sourceId: string,
  sourceSn: bigint,
}
export interface Sample {
  keyExpr: string,
  payload: Uint8Array,
  encoding: string,
  timestampNs?: bigint,
  sourceInfo?: SourceInfo,
}

export class Link {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
}

export class Session {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  put(keyExpr: string, payload: Uint8Array): void;
  subscribe(keyExpr: string): Subscription;
  close(): void;
}

export class Subscription {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  nextSample(): Sample | undefined;
  close(): void;
}
