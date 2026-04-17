/** @module Interface wasi:sockets/tcp@0.2.9 **/
export type Network = import('./wasi-sockets-network.js').Network;
export type IpSocketAddress = import('./wasi-sockets-network.js').IpSocketAddress;
export type ErrorCode = import('./wasi-sockets-network.js').ErrorCode;
export type Pollable = import('./wasi-io-poll.js').Pollable;
export type InputStream = import('./wasi-io-streams.js').InputStream;
export type OutputStream = import('./wasi-io-streams.js').OutputStream;

export class TcpSocket {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  startConnect(network: Network, remoteAddress: IpSocketAddress): void;
  finishConnect(): [InputStream, OutputStream];
  subscribe(): Pollable;
}
