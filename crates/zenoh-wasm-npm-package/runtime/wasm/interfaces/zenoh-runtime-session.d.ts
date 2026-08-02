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
export interface QueryConsolidation {
  mode: string,
}
export interface Reply {
  keyExpr: string,
  payload: Uint8Array,
  encoding: string,
  timestampNs?: bigint,
  sourceInfo?: SourceInfo,
}
export type ReplyResult = ReplyResultOk | ReplyResultErr;
export interface ReplyResultOk {
  tag: 'ok',
  val: Reply,
}
export interface ReplyResultErr {
  tag: 'err',
  val: string,
}
export interface DropsByReason {
  queueFull: bigint,
  faceClosed: bigint,
  unknownSubscriber: bigint,
  timeout: bigint,
  other: bigint,
}
export interface DropsBySubscriberEntry {
  zid: string,
  count: bigint,
}
export interface PutStats {
  totalPuts: bigint,
  putErrors: bigint,
  lastPutTimestampNs?: bigint,
  dropped: bigint,
  subscriberDrops: bigint,
  dropsByReason: DropsByReason,
  dropsBySubscriber: Array<DropsBySubscriberEntry>,
  dropsBySubscriberEvicted: bigint,
  resetEpoch: bigint,
  dropsBySubscriberCap: bigint,
  remoteDropped: bigint,
  remoteDropsByReason: DropsByReason,
  remoteDropNoticeCount: bigint,
}
export interface DropNoticeGateStat {
  faceId: bigint,
  outcome: number,
  cadenceMs: bigint,
}
export interface CadenceHistoryEntry {
  timestampMs: bigint,
  cadenceMs: bigint,
}
export type CongestionControl = CongestionControlBlock | CongestionControlDrop | CongestionControlBlockFirst;
export interface CongestionControlBlock {
  tag: 'block',
}
export interface CongestionControlDrop {
  tag: 'drop',
}
export interface CongestionControlBlockFirst {
  tag: 'block-first',
  val: number,
}

export class Link {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
}

export class Query {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  keyExpr(): string;
  parameters(): string;
  payload(): Uint8Array | undefined;
  encoding(): string | undefined;
  reply(keyExpr: string, payload: Uint8Array, encoding: string): void;
  replyError(message: string): void;
  finish(): void;
}

export class Queryable {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  nextQuery(): Query | undefined;
  close(): void;
}

export class ReplyStream {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  nextReply(): ReplyResult | undefined;
  close(): void;
}

export class Session {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  put(keyExpr: string, payload: Uint8Array): void;
  putWithOptions(keyExpr: string, payload: Uint8Array, congestionControl: CongestionControl | undefined): void;
  putStats(): PutStats;
  resetPutStats(): void;
  resetPutStatsAtEpoch(epoch: bigint): void;
  subscribe(keyExpr: string): Subscription;
  declareQueryable(keyExpr: string): Queryable;
  get(selector: string, payload: Uint8Array | undefined, consolidation: QueryConsolidation): ReplyStream;
  close(): void;
  closeAsync(timeoutMs: number): void;
  pump(parkMs: number): void;
  updateConfig(configJson5: string): void;
  dropNoticeGateStats(): Array<DropNoticeGateStat>;
  dropNoticeCadenceHistory(faceId: bigint): Array<CadenceHistoryEntry>;
}

export class Subscription {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  nextSample(): Sample | undefined;
  nextSampleBatch(maxCount: number): Array<Sample>;
  close(): void;
}
