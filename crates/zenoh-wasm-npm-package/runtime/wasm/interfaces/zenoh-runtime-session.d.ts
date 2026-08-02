/** @module Interface zenoh:runtime/session@0.1.0 **/
export function open(configJson5: string): Session;
export function scout(what: WhatAmI | undefined, configJson5: string | undefined, timeoutMs: bigint): Array<Hello>;
export function zenohGitVersion(): string;
export function zenohFeatures(): string;
export function keyexprIsValid(key: string): boolean;
export function keyexprCanonize(key: string): string;
export function keyexprIntersects(a: string, b: string): boolean;
export function keyexprIncludes(a: string, b: string): boolean;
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
/**
 * # Variants
 * 
 * ## `"put"`
 * 
 * ## `"delete"`
 */
export type SampleKind = 'put' | 'delete';
export interface QueryConsolidation {
  mode: string,
}
export interface Reply {
  keyExpr: string,
  payload: Uint8Array,
  encoding: string,
  timestampNs?: bigint,
  sourceInfo?: SourceInfo,
  attachment?: Uint8Array,
}
export interface ReplyErr {
  payload: Uint8Array,
  encoding: string,
  message: string,
}
export type ReplyResult = ReplyResultOk | ReplyResultErr;
export interface ReplyResultOk {
  tag: 'ok',
  val: Reply,
}
export interface ReplyResultErr {
  tag: 'err',
  val: ReplyErr,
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
/**
 * # Variants
 * 
 * ## `"session-local"`
 * 
 * ## `"remote"`
 * 
 * ## `"any"`
 */
export type Locality = 'session-local' | 'remote' | 'any';
/**
 * # Variants
 * 
 * ## `"best-matching"`
 * 
 * ## `"all"`
 * 
 * ## `"all-complete"`
 */
export type QueryTarget = 'best-matching' | 'all' | 'all-complete';
export interface Timestamp {
  ntp64: bigint,
  zid: string,
}
export interface SessionInfo {
  zid: string,
  routers: Array<string>,
  peers: Array<string>,
}
/**
 * # Variants
 * 
 * ## `"router"`
 * 
 * ## `"peer"`
 * 
 * ## `"client"`
 */
export type WhatAmI = 'router' | 'peer' | 'client';
export interface Hello {
  zid: string,
  whatami: WhatAmI,
  locators: Array<string>,
}
/**
 * # Variants
 * 
 * ## `"real-time"`
 * 
 * ## `"interactive-high"`
 * 
 * ## `"interactive-low"`
 * 
 * ## `"data-high"`
 * 
 * ## `"data"`
 * 
 * ## `"data-low"`
 * 
 * ## `"background"`
 */
export type Priority = 'real-time' | 'interactive-high' | 'interactive-low' | 'data-high' | 'data' | 'data-low' | 'background';
export interface Sample {
  keyExpr: string,
  kind: SampleKind,
  payload: Uint8Array,
  encoding: string,
  timestampNs?: bigint,
  sourceInfo?: SourceInfo,
  attachment?: Uint8Array,
  express: boolean,
  priority: Priority,
  congestionControl: CongestionControl,
}
/**
 * # Variants
 * 
 * ## `"best-effort"`
 * 
 * ## `"reliable"`
 */
export type Reliability = 'best-effort' | 'reliable';

export class Link {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
}

export class LivelinessToken {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  undeclare(): void;
}

export class MatchingListener {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  nextStatus(): boolean | undefined;
  undeclare(): void;
}

export class Publisher {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  keyExpr(): string;
  id(): string;
  put(payload: Uint8Array): void;
  putWithOptions(payload: Uint8Array, attachment: Uint8Array | undefined, encoding: string | undefined): void;
  'delete'(): void;
  deleteWithOptions(attachment: Uint8Array | undefined): void;
  matchingStatus(): boolean;
  declareMatchingListener(): MatchingListener;
  undeclare(): void;
}

export class Querier {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  keyExpr(): string;
  id(): string;
  get(payload: Uint8Array | undefined): ReplyStream;
  matchingStatus(): boolean;
  declareMatchingListener(): MatchingListener;
  undeclare(): void;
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
  replyWithOptions(keyExpr: string, payload: Uint8Array, encoding: string | undefined, attachment: Uint8Array | undefined, priority: Priority | undefined, congestionControl: CongestionControl | undefined, express: boolean | undefined, timestampNs: bigint | undefined): void;
  replyDel(keyExpr: string, attachment: Uint8Array | undefined): void;
  replyError(message: string): void;
  replyErrorWithEncoding(message: string, encoding: string | undefined): void;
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
  newTimestamp(): Timestamp;
  zid(): string;
  isClosed(): boolean;
  declareKeyexpr(keyExpr: string): string;
  getConfig(key: string): string;
  info(): SessionInfo;
  'delete'(keyExpr: string): void;
  putWithOptions(keyExpr: string, payload: Uint8Array, congestionControl: CongestionControl | undefined, attachment: Uint8Array | undefined, priority: Priority | undefined, reliability: Reliability | undefined, express: boolean | undefined, encoding: string | undefined): void;
  putStats(): PutStats;
  resetPutStats(): void;
  resetPutStatsAtEpoch(epoch: bigint): void;
  subscribe(keyExpr: string): Subscription;
  subscribeWithOptions(keyExpr: string, allowedOrigin: Locality | undefined): Subscription;
  declareQueryable(keyExpr: string): Queryable;
  declareQueryableWithOptions(keyExpr: string, complete: boolean | undefined, allowedOrigin: Locality | undefined): Queryable;
  declareQuerier(keyExpr: string, target: QueryTarget | undefined, consolidation: QueryConsolidation | undefined, timeoutMs: bigint | undefined, congestionControl: CongestionControl | undefined, priority: Priority | undefined, express: boolean | undefined, allowedDestination: Locality | undefined): Querier;
  livelinessDeclareToken(keyExpr: string): LivelinessToken;
  livelinessDeclareSubscriber(keyExpr: string): Subscription;
  livelinessGet(keyExpr: string, timeoutMs: bigint | undefined): ReplyStream;
  declarePublisher(keyExpr: string): Publisher;
  declarePublisherWithOptions(keyExpr: string, congestionControl: CongestionControl | undefined, priority: Priority | undefined, reliability: Reliability | undefined, express: boolean | undefined, encoding: string | undefined, allowedDestination: Locality | undefined): Publisher;
  get(selector: string, payload: Uint8Array | undefined, consolidation: QueryConsolidation): ReplyStream;
  getWithOptions(selector: string, payload: Uint8Array | undefined, consolidation: QueryConsolidation, target: QueryTarget | undefined, timeoutMs: bigint | undefined, attachment: Uint8Array | undefined, priority: Priority | undefined, congestionControl: CongestionControl | undefined, express: boolean | undefined, encoding: string | undefined, allowedDestination: Locality | undefined): ReplyStream;
  close(): void;
  closeAsync(timeoutMs: number): void;
  pump(parkMs: number): void;
  updateConfig(configJson5: string): void;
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
