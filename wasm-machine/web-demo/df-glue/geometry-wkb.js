// Minimal OGC WKB codec shared by the GEOMETRY extension functions that compute
// in *other* components (OR-Tools `route`, scipy `kmeans`) rather than PostGIS.
//
// Geometry VALUES in datafission travel as WKB bytes (the `GEOMETRY` extension
// payload, produced by PostGIS `ST_AsBinary`). A plugin function that wants to
// run its own math on the coordinates needs to read those bytes and emit fresh
// WKB the rest of the pipeline (and PostGIS `ST_AsText`/`ST_GeomFromWkb`) can
// consume. This is a tiny 2D reader/writer for the three shapes those functions
// exchange: POINT, MULTIPOINT, LINESTRING. Little-endian output; the reader
// honours each geometry's own byte-order flag and tolerates ISO Z/M type codes
// (1001/2001/…) by reducing to the base 2D type, reading only X/Y.

/** Read POINT / MULTIPOINT / LINESTRING WKB into an array of [x, y] pairs. */
export function wkbToPoints(bytes) {
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  let off = 0
  const le0 = dv.getUint8(off) === 1; off += 1
  const baseType = dv.getUint32(off, le0) % 1000; off += 4 // strip ISO Z/M (1000s)
  if (baseType === 1) {
    // POINT
    const x = dv.getFloat64(off, le0); off += 8
    const y = dv.getFloat64(off, le0); off += 8
    return [[x, y]]
  }
  if (baseType === 4) {
    // MULTIPOINT: count, then each sub-point carries its own WKB header.
    const n = dv.getUint32(off, le0); off += 4
    const pts = []
    for (let i = 0; i < n; i++) {
      const le = dv.getUint8(off) === 1; off += 1
      off += 4 // sub-point type (POINT)
      const x = dv.getFloat64(off, le); off += 8
      const y = dv.getFloat64(off, le); off += 8
      pts.push([x, y])
    }
    return pts
  }
  if (baseType === 2) {
    // LINESTRING: count, then bare X/Y pairs.
    const n = dv.getUint32(off, le0); off += 4
    const pts = []
    for (let i = 0; i < n; i++) {
      const x = dv.getFloat64(off, le0); off += 8
      const y = dv.getFloat64(off, le0); off += 8
      pts.push([x, y])
    }
    return pts
  }
  throw new Error(`wkbToPoints: unsupported WKB base type ${baseType}`)
}

/** Build a LINESTRING WKB (little-endian) from ordered [x, y] points. */
export function pointsToLineStringWkb(pts) {
  const buf = new ArrayBuffer(1 + 4 + 4 + pts.length * 16)
  const dv = new DataView(buf)
  let off = 0
  dv.setUint8(off, 1); off += 1 // little-endian
  dv.setUint32(off, 2, true); off += 4 // LINESTRING
  dv.setUint32(off, pts.length, true); off += 4
  for (const [x, y] of pts) {
    dv.setFloat64(off, x, true); off += 8
    dv.setFloat64(off, y, true); off += 8
  }
  return new Uint8Array(buf)
}

/** Build a MULTIPOINT WKB (little-endian) from [x, y] points. */
export function pointsToMultiPointWkb(pts) {
  const buf = new ArrayBuffer(1 + 4 + 4 + pts.length * 21)
  const dv = new DataView(buf)
  let off = 0
  dv.setUint8(off, 1); off += 1 // little-endian
  dv.setUint32(off, 4, true); off += 4 // MULTIPOINT
  dv.setUint32(off, pts.length, true); off += 4
  for (const [x, y] of pts) {
    dv.setUint8(off, 1); off += 1 // sub-point little-endian
    dv.setUint32(off, 1, true); off += 4 // POINT
    dv.setFloat64(off, x, true); off += 8
    dv.setFloat64(off, y, true); off += 8
  }
  return new Uint8Array(buf)
}

/** Great-circle distance in metres between two [lon, lat] points. */
export function haversineMeters([lon1, lat1], [lon2, lat2]) {
  const R = 6_371_000
  const toRad = (d) => (d * Math.PI) / 180
  const dLat = toRad(lat2 - lat1)
  const dLon = toRad(lon2 - lon1)
  const s =
    Math.sin(dLat / 2) ** 2 +
    Math.cos(toRad(lat1)) * Math.cos(toRad(lat2)) * Math.sin(dLon / 2) ** 2
  return 2 * R * Math.asin(Math.sqrt(s))
}
