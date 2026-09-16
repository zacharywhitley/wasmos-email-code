/** @module Interface postgis:wasm/postgis-raster-stats@0.1.0 **/
export function stSummaryStats(rast: Raster, band: number): SummaryStats;
export function stHistogram(rast: Raster, band: number, bins: number): Array<HistogramBin>;
export function stValueCount(rast: Raster, band: number): Array<ValueCount>;
export function stQuantile(rast: Raster, band: number, quantile: number): number;
export type Raster = import('./postgis-wasm-postgis-raster-types.js').Raster;
export type RasterError = import('./postgis-wasm-postgis-raster-types.js').RasterError;
export interface SummaryStats {
  count: bigint,
  sum: number,
  mean: number,
  stddev: number,
  min: number,
  max: number,
}
export interface HistogramBin {
  min: number,
  max: number,
  count: bigint,
}
export interface ValueCount {
  value: number,
  count: bigint,
}
