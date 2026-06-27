/** @module Interface sqlite:extension/types@0.1.0 **/
export type SqlValue = SqlValueNull | SqlValueInteger | SqlValueReal | SqlValueText | SqlValueBlob;
export interface SqlValueNull {
  tag: 'null',
}
export interface SqlValueInteger {
  tag: 'integer',
  val: bigint,
}
export interface SqlValueReal {
  tag: 'real',
  val: number,
}
export interface SqlValueText {
  tag: 'text',
  val: string,
}
export interface SqlValueBlob {
  tag: 'blob',
  val: Uint8Array,
}
/**
 * # Variants
 * 
 * ## `"insert"`
 * 
 * ## `"update"`
 * 
 * ## `"delete"`
 */
export type UpdateOperation = 'insert' | 'update' | 'delete';
/**
 * # Variants
 * 
 * ## `"create-index"`
 * 
 * ## `"create-table"`
 * 
 * ## `"create-temp-index"`
 * 
 * ## `"create-temp-table"`
 * 
 * ## `"create-temp-trigger"`
 * 
 * ## `"create-temp-view"`
 * 
 * ## `"create-trigger"`
 * 
 * ## `"create-view"`
 * 
 * ## `"delete"`
 * 
 * ## `"drop-index"`
 * 
 * ## `"drop-table"`
 * 
 * ## `"drop-temp-index"`
 * 
 * ## `"drop-temp-table"`
 * 
 * ## `"drop-temp-trigger"`
 * 
 * ## `"drop-temp-view"`
 * 
 * ## `"drop-trigger"`
 * 
 * ## `"drop-view"`
 * 
 * ## `"insert"`
 * 
 * ## `"pragma"`
 * 
 * ## `"read"`
 * 
 * ## `"select"`
 * 
 * ## `"transaction"`
 * 
 * ## `"update"`
 * 
 * ## `"attach"`
 * 
 * ## `"detach"`
 * 
 * ## `"alter-table"`
 * 
 * ## `"reindex"`
 * 
 * ## `"analyze"`
 * 
 * ## `"create-vtable"`
 * 
 * ## `"drop-vtable"`
 * 
 * ## `"function"`
 * 
 * ## `"savepoint"`
 * 
 * ## `"recursive"`
 */
export type AuthAction = 'create-index' | 'create-table' | 'create-temp-index' | 'create-temp-table' | 'create-temp-trigger' | 'create-temp-view' | 'create-trigger' | 'create-view' | 'delete' | 'drop-index' | 'drop-table' | 'drop-temp-index' | 'drop-temp-table' | 'drop-temp-trigger' | 'drop-temp-view' | 'drop-trigger' | 'drop-view' | 'insert' | 'pragma' | 'read' | 'select' | 'transaction' | 'update' | 'attach' | 'detach' | 'alter-table' | 'reindex' | 'analyze' | 'create-vtable' | 'drop-vtable' | 'function' | 'savepoint' | 'recursive';
/**
 * # Variants
 * 
 * ## `"ok"`
 * 
 * ## `"deny"`
 * 
 * ## `"ignore"`
 */
export type AuthResult = 'ok' | 'deny' | 'ignore';
export interface FunctionFlags {
  deterministic?: boolean,
  directOnly?: boolean,
  innocuous?: boolean,
}
