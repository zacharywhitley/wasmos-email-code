/** @module Interface zenoh:host/websocket@0.1.0 **/
export type WsError = WsErrorClosed | WsErrorIo | WsErrorInvalidState | WsErrorOther;
export interface WsErrorClosed {
  tag: 'closed',
}
export interface WsErrorIo {
  tag: 'io',
  val: string,
}
export interface WsErrorInvalidState {
  tag: 'invalid-state',
  val: string,
}
export interface WsErrorOther {
  tag: 'other',
  val: string,
}

export class Socket {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  static connect(url: string): Socket;
  send(payload: Uint8Array): void;
  recv(): Uint8Array | undefined;
  close(): void;
}
