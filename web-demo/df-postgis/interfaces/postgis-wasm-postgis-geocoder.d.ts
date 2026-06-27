/** @module Interface postgis:wasm/postgis-geocoder@0.1.0 **/
export function normalizeAddress(addr: string): Array<AddressComponent>;
export function parseAddress(addr: string): ParsedAddress;
export type PostgisError = import('./postgis-wasm-postgis-types.js').PostgisError;
export interface AddressComponent {
  label: string,
  value: string,
}
export interface ParsedAddress {
  number: string,
  street: string,
  city: string,
  state: string,
  zip: string,
  zipplus: string,
}
