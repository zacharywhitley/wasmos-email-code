/** @module Interface postgis:wasm/postgis-batch@0.1.0 **/
export function stAreaBatch(wkbs: Array<Uint8Array>): Float64Array;
export function stLengthBatch(wkbs: Array<Uint8Array>): Float64Array;
export function stXBatch(wkbs: Array<Uint8Array>): Float64Array;
export function stYBatch(wkbs: Array<Uint8Array>): Float64Array;
