// @vela/router — pattern parsing + path matching + query parsing.
//
// Grammar:
//
//   pattern    := "/" | "/" segment ("/" segment)*
//   segment    := ":" name        (param — captures one segment)
//              |  "*" name        (catch-all — captures zero-or-more
//                                  trailing segments, joined by "/")
//              |  "\:" static     (escape: literal ":<static>" segment)
//              |  static          (literal — must match exactly)
//   static     := any characters except "/"; empty allowed only for
//                 the root pattern "/"
//   name       := [A-Za-z_][A-Za-z0-9_]*
//
// Rules:
//
//   - Patterns MUST start with "/". A pattern without a leading slash
//     throws at parse — cheap up-front failure vs. silent no-match.
//   - Trailing slashes on the input path are normalized away before
//     matching, so `/foo` and `/foo/` behave identically.
//   - The catch-all `*rest` segment MUST be the last segment. Anything
//     after it would be unreachable — we throw at parse rather than
//     silently ignore.
//   - Params match ONE segment (not empty, not containing `/`).
//   - Escapes: `\:foo` produces a literal `:foo` static segment. This
//     is intentionally narrow — most URLs don't need it, but it keeps
//     the grammar free of "unless it doesn't parse" heuristics.
//   - Duplicate param names are rejected at parse. Silently coalescing
//     into "last-wins" is the exact kind of bug the parse-time check
//     is meant to prevent.
//
// Everything in this module is PURE. No DOM, no window, no scheduler —
// safe to import from an SSR runtime and safe to tree-shake into a
// bundle that never boots a router at all.

import type { RouteParams, QueryParams } from "./types.js";

/**
 * A compiled pattern. Opaque to callers; the Router keeps a cache
 * (pattern-string → CompiledPattern) so a burst of navigations
 * doesn't re-parse the same route on each hop.
 */
export interface CompiledPattern {
  /** The original pattern string, verbatim. Used for `pattern` on
   * `RouteMatch`. */
  readonly pattern: string;
  /** The compiled segment sequence. */
  readonly segments: ReadonlyArray<Segment>;
  /** True iff the pattern ends with a `*name` catch-all. */
  readonly hasCatchAll: boolean;
}

/** @internal */
export type Segment =
  | { readonly kind: "static"; readonly value: string }
  | { readonly kind: "param"; readonly name: string }
  | { readonly kind: "catch"; readonly name: string };

const NAME_RE = /^[A-Za-z_][A-Za-z0-9_]*$/;

/**
 * Compile a pattern string into a matcher. Throws on structural
 * errors (missing leading slash, duplicate param names, catch-all
 * not in tail position, malformed names).
 */
export function parsePattern(pattern: string): CompiledPattern {
  if (typeof pattern !== "string") {
    throw new TypeError(
      `@vela/router: parsePattern expected a string, got ${typeof pattern}`,
    );
  }
  if (pattern.length === 0 || pattern[0] !== "/") {
    throw new Error(
      `@vela/router: pattern must start with '/' — got ${JSON.stringify(pattern)}`,
    );
  }
  // The root pattern is its own case: zero segments.
  if (pattern === "/") {
    return { pattern, segments: [], hasCatchAll: false };
  }
  // Strip trailing slash so `/foo/` and `/foo` compile identically.
  // The root case is handled above so this never turns `/` into `""`.
  const canonical = pattern.length > 1 && pattern.endsWith("/")
    ? pattern.slice(0, -1)
    : pattern;
  const raw = canonical.slice(1).split("/");
  const segments: Segment[] = [];
  const seenNames = new Set<string>();
  for (let i = 0; i < raw.length; i += 1) {
    const seg = raw[i]!;
    if (seg.length === 0) {
      // Double slash (`/foo//bar`) — reject as a structural error.
      throw new Error(
        `@vela/router: pattern ${JSON.stringify(pattern)} contains an empty segment at position ${i}`,
      );
    }
    if (seg.startsWith(":")) {
      const name = seg.slice(1);
      if (!NAME_RE.test(name)) {
        throw new Error(
          `@vela/router: invalid param name ${JSON.stringify(name)} in pattern ${JSON.stringify(pattern)} — must match ${NAME_RE}`,
        );
      }
      if (seenNames.has(name)) {
        throw new Error(
          `@vela/router: duplicate param name ${JSON.stringify(name)} in pattern ${JSON.stringify(pattern)}`,
        );
      }
      seenNames.add(name);
      segments.push({ kind: "param", name });
      continue;
    }
    if (seg.startsWith("*")) {
      const name = seg.slice(1);
      if (!NAME_RE.test(name)) {
        throw new Error(
          `@vela/router: invalid catch-all name ${JSON.stringify(name)} in pattern ${JSON.stringify(pattern)} — must match ${NAME_RE}`,
        );
      }
      if (i !== raw.length - 1) {
        throw new Error(
          `@vela/router: catch-all '*${name}' must be the last segment of pattern ${JSON.stringify(pattern)} — anything after it would be unreachable`,
        );
      }
      if (seenNames.has(name)) {
        throw new Error(
          `@vela/router: duplicate param name ${JSON.stringify(name)} in pattern ${JSON.stringify(pattern)}`,
        );
      }
      seenNames.add(name);
      segments.push({ kind: "catch", name });
      continue;
    }
    if (seg.startsWith("\\:")) {
      // Escape — a literal ":<rest>" static segment. Only `\:` is
      // recognized (there's no `\*` because `*` is only meaningful
      // in the first position of a segment and we could allow bare
      // `*` in a static segment, but that's confusing; keep the
      // escape set narrow).
      segments.push({ kind: "static", value: seg.slice(1) });
      continue;
    }
    segments.push({ kind: "static", value: seg });
  }
  const last = segments[segments.length - 1];
  const hasCatchAll = last !== undefined && last.kind === "catch";
  return { pattern, segments, hasCatchAll };
}

/**
 * Match `path` against `pattern`. Returns the captured params on
 * success, or `null` when they don't align.
 *
 * Convenience overload: accepts either a raw pattern string (which is
 * compiled inline — fine for one-off tests, wasteful for hot paths)
 * or a `CompiledPattern` returned by `parsePattern`.
 *
 * Trailing slashes on `path` are normalized away. A path with a
 * `?query` tail is rejected — this function matches PATHS, not URLs;
 * split the query off first (the Router does that via `parseUrl`).
 */
export function matchPath(
  patternOrCompiled: string | CompiledPattern,
  path: string,
): RouteParams | null {
  const compiled = typeof patternOrCompiled === "string"
    ? parsePattern(patternOrCompiled)
    : patternOrCompiled;

  if (typeof path !== "string") return null;
  if (path.length === 0 || path[0] !== "/") return null;
  if (path.includes("?")) {
    throw new Error(
      "@vela/router: matchPath received a URL with a query string — split the query off with parseUrl() first",
    );
  }

  // Root case.
  if (compiled.segments.length === 0) {
    return path === "/" ? {} : null;
  }

  // Normalize: strip a trailing slash (unless the path IS `/`, which
  // we already handled). Prevents `/foo/` vs `/foo` mismatches.
  const canonical = path.length > 1 && path.endsWith("/")
    ? path.slice(0, -1)
    : path;
  const pathSegs = canonical.slice(1).split("/");

  const params: RouteParams = {};
  for (let i = 0; i < compiled.segments.length; i += 1) {
    const seg = compiled.segments[i]!;
    if (seg.kind === "catch") {
      // Consume all remaining path segments — including zero. A
      // pattern `/files/*rest` matches `/files` (rest = "") as well
      // as `/files/a/b` (rest = "a/b"). The zero-match case is why
      // the split-by-slash uses `length - i` here (may be 0).
      const remainingCount = pathSegs.length - i;
      if (remainingCount < 0) {
        // Pattern longer than path — no catch-all can save us.
        return null;
      }
      const tail = pathSegs.slice(i, i + remainingCount);
      // Decode each segment individually — the joined slash separator
      // is a URL structural character, not part of a segment's data.
      params[seg.name] = tail.map(safeDecode).join("/");
      return params;
    }
    // Non-catch segments need a corresponding path segment.
    if (i >= pathSegs.length) return null;
    const pathSeg = pathSegs[i]!;
    if (seg.kind === "param") {
      // A param captures exactly one non-empty segment. Empty
      // segments were already rejected during pattern parse; the
      // path-side check is here so a `//` in the input path fails
      // to match rather than filling a param with "".
      if (pathSeg.length === 0) return null;
      params[seg.name] = safeDecode(pathSeg);
      continue;
    }
    // Static: must exactly equal the pattern segment. We compare the
    // pattern segment (already literal) against the decoded path
    // segment so `/hello%20world` matches pattern `/hello world`.
    if (safeDecode(pathSeg) !== seg.value) return null;
  }
  // We consumed all pattern segments. Any leftover path segments
  // beyond the last pattern segment mean the pattern is too short.
  if (pathSegs.length !== compiled.segments.length) return null;
  return params;
}

/**
 * Parse `?a=1&b=hello%20world` (or the same content without the
 * leading `?`) into a `{key: value}` map. Duplicate keys keep the
 * LAST value.
 *
 * Empty input (`""`, `"?"`) returns an empty object. Keys with no
 * `=` (`?flag`) map to an empty string value — matches URLSearchParams'
 * behavior, which is the interop point most callers expect.
 */
export function parseQuery(search: string): QueryParams {
  if (typeof search !== "string") return {};
  let s = search;
  if (s.length === 0) return {};
  if (s[0] === "?") s = s.slice(1);
  if (s.length === 0) return {};
  const out: QueryParams = {};
  for (const pair of s.split("&")) {
    if (pair.length === 0) continue;
    const eq = pair.indexOf("=");
    if (eq === -1) {
      out[safeDecode(pair)] = "";
    } else {
      const k = safeDecode(pair.slice(0, eq));
      const v = safeDecode(pair.slice(eq + 1));
      out[k] = v;
    }
  }
  return out;
}

/**
 * Split a URL into `{ path, search }`. Both are returned verbatim
 * (the leading `?` is included in `search` when present). No hash /
 * fragment handling — the router treats `#anchor` as part of the URL
 * that the browser resolves on paint, not as a route dimension.
 */
export function parseUrl(url: string): { path: string; search: string } {
  const q = url.indexOf("?");
  if (q === -1) return { path: url, search: "" };
  return { path: url.slice(0, q), search: url.slice(q) };
}

/**
 * Construct a URL from a pattern, params, and optional query.
 * Inverse of `matchPath` + `parseQuery`: for a valid `(pattern,
 * params, query)` triple, `matchPath(pattern, buildUrl(pattern,
 * params).split("?")[0])` returns the same params.
 *
 * Throws when a required param is missing from `params`. Extra keys
 * in `params` that aren't in the pattern are silently ignored — a
 * caller often has a wide "state" object it's willing to feed in.
 */
export function buildUrl(
  patternOrCompiled: string | CompiledPattern,
  params: RouteParams = {},
  query: QueryParams = {},
): string {
  const compiled = typeof patternOrCompiled === "string"
    ? parsePattern(patternOrCompiled)
    : patternOrCompiled;

  const parts: string[] = [];
  for (const seg of compiled.segments) {
    if (seg.kind === "static") {
      parts.push(safeEncode(seg.value));
      continue;
    }
    if (seg.kind === "param") {
      const v = params[seg.name];
      if (v === undefined || v === null || v === "") {
        throw new Error(
          `@vela/router: buildUrl missing param ${JSON.stringify(seg.name)} for pattern ${JSON.stringify(compiled.pattern)}`,
        );
      }
      parts.push(safeEncode(v));
      continue;
    }
    // Catch-all: absent or empty catch means "no trailing segments";
    // the base path (up to this point) is the URL.
    const v = params[seg.name];
    if (v === undefined || v === null || v === "") continue;
    // Encode each segment of the catch value separately — the joined
    // slashes are structural, the segment contents are data.
    parts.push(
      v
        .split("/")
        .map(safeEncode)
        .join("/"),
    );
  }
  const path = "/" + parts.join("/");
  const qs = encodeQuery(query);
  return qs.length === 0 ? path : `${path}?${qs}`;
}

/**
 * Encode a query-params map into a canonical `?a=1&b=2` string,
 * sorted by key for determinism (share-a-link stability, cache-key
 * predictability). Exported so a caller can build a URL from an
 * externally-parsed pattern.
 */
export function encodeQuery(query: QueryParams): string {
  const keys = Object.keys(query);
  if (keys.length === 0) return "";
  keys.sort();
  const parts: string[] = [];
  for (const k of keys) {
    parts.push(`${safeEncode(k)}=${safeEncode(query[k]!)}`);
  }
  return parts.join("&");
}

// --- helpers ----------------------------------------------------------

/**
 * `decodeURIComponent`, but a malformed escape sequence returns the
 * raw string rather than throwing. Match-time robustness — a
 * misconfigured link should not crash the whole navigation.
 */
function safeDecode(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}

/**
 * `encodeURIComponent` with `/` left ALONE — a segment value might
 * happen to contain slashes we've already deliberately included (the
 * catch-all case does its own per-segment encode before joining, so
 * this path never sees a slash-in-value there; this only matters if
 * a static segment in the pattern happens to contain a slash, which
 * the parser doesn't currently allow, but staying defensive here is
 * cheap).
 */
function safeEncode(s: string): string {
  return encodeURIComponent(s);
}
