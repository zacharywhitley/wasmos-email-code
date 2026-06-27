/** @module Interface df:browser/api@0.1.0 **/
export function init(): number;
export function sessionNew(): number;
export function sessionNewWithSpill(budget: bigint): number;
export function sessionDrop(handle: number): void;
export function execute(handle: number, sql: string): string;
export function registerExtensionType(typeId: number, name: string, storageSize: number, version: string, castFromJson: string, castToJson: string, functionNamesJson: string): number;
export function unregisterExtensionType(typeId: number): number;
