/** @module Interface sqlite:wasm/high-level@0.1.0 **/
export type Value = ValueNull | ValueInteger | ValueReal | ValueText | ValueBlob;
export interface ValueNull {
  tag: 'null',
}
export interface ValueInteger {
  tag: 'integer',
  val: bigint,
}
export interface ValueReal {
  tag: 'real',
  val: number,
}
export interface ValueText {
  tag: 'text',
  val: string,
}
export interface ValueBlob {
  tag: 'blob',
  val: Uint8Array,
}
export interface ExecResult {
  changes: number,
  lastInsertRowid: bigint,
}
export interface DatabaseError {
  code: number,
  extendedCode: number,
  message: string,
}
export interface Row {
  columns: Array<Value>,
}
export interface QueryResult {
  columnNames: Array<string>,
  rows: Array<Row>,
}

export class Connection {
  /**
   * This type does not have a public constructor.
   */
  private constructor();
  executeWithParams(sql: string, params: Array<Value>): ExecResult;
  query(sql: string): QueryResult;
  queryWithParams(sql: string, params: Array<Value>): QueryResult;
}
