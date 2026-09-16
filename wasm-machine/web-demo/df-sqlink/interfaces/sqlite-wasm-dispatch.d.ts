/** @module Interface sqlite:wasm/dispatch@0.1.0 **/
export function scalarCall(extName: string, funcId: bigint, args: Array<SqlValue>): SqlValue;
export function aggregateStep(extName: string, funcId: bigint, contextId: bigint, args: Array<SqlValue>): void;
export function aggregateFinalize(extName: string, funcId: bigint, contextId: bigint): SqlValue;
export function collationCompare(extName: string, collationId: bigint, a: string, b: string): number;
export function authorize(extName: string, action: AuthAction, arg1: string | undefined, arg2: string | undefined, database: string | undefined, trigger: string | undefined): AuthResult;
export function onUpdate(extName: string, operation: UpdateOperation, database: string, table: string, rowid: bigint): void;
export function onCommit(extName: string): boolean;
export function onRollback(extName: string): void;
export type SqlValue = import('./sqlite-extension-types.js').SqlValue;
export type UpdateOperation = import('./sqlite-extension-types.js').UpdateOperation;
export type AuthAction = import('./sqlite-extension-types.js').AuthAction;
export type AuthResult = import('./sqlite-extension-types.js').AuthResult;
