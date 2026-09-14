import { describe, expect, it } from "vitest";
import {
  buildUrl,
  encodeQuery,
  matchPath,
  parsePattern,
  parseQuery,
  parseUrl,
} from "./parse.js";

describe("parsePattern", () => {
  it("compiles the root pattern to zero segments", () => {
    const c = parsePattern("/");
    expect(c.pattern).toBe("/");
    expect(c.segments).toEqual([]);
    expect(c.hasCatchAll).toBe(false);
  });

  it("compiles a static-only pattern", () => {
    const c = parsePattern("/foo/bar");
    expect(c.segments).toEqual([
      { kind: "static", value: "foo" },
      { kind: "static", value: "bar" },
    ]);
  });

  it("compiles a param pattern", () => {
    const c = parsePattern("/dashboard/:id");
    expect(c.segments).toEqual([
      { kind: "static", value: "dashboard" },
      { kind: "param", name: "id" },
    ]);
  });

  it("compiles a catch-all pattern and flags it", () => {
    const c = parsePattern("/files/*rest");
    expect(c.hasCatchAll).toBe(true);
    expect(c.segments[c.segments.length - 1]).toEqual({
      kind: "catch",
      name: "rest",
    });
  });

  it("compiles escaped `:` as a literal static segment", () => {
    const c = parsePattern("/\\:literal/:real");
    expect(c.segments).toEqual([
      { kind: "static", value: ":literal" },
      { kind: "param", name: "real" },
    ]);
  });

  it("strips a trailing slash from the pattern", () => {
    const a = parsePattern("/foo/bar/");
    const b = parsePattern("/foo/bar");
    expect(a.segments).toEqual(b.segments);
  });

  it("throws when a pattern is missing the leading slash", () => {
    expect(() => parsePattern("foo/bar")).toThrow(/must start with '\/'/);
  });

  it("throws on an empty pattern", () => {
    expect(() => parsePattern("")).toThrow(/must start with '\/'/);
  });

  it("throws on empty segments (double slash)", () => {
    expect(() => parsePattern("/foo//bar")).toThrow(/empty segment/);
  });

  it("throws on a catch-all that is not last", () => {
    expect(() => parsePattern("/*rest/tail")).toThrow(/must be the last segment/);
  });

  it("throws on duplicate param names", () => {
    expect(() => parsePattern("/a/:x/b/:x")).toThrow(/duplicate param name/);
  });

  it("throws on invalid param names", () => {
    expect(() => parsePattern("/a/:1bad")).toThrow(/invalid param name/);
    expect(() => parsePattern("/a/:")).toThrow(/invalid param name/);
    expect(() => parsePattern("/*")).toThrow(/invalid catch-all name/);
  });
});

describe("matchPath", () => {
  it("matches the root pattern to root path only", () => {
    expect(matchPath("/", "/")).toEqual({});
    expect(matchPath("/", "/foo")).toBeNull();
  });

  it("matches a static-only pattern exactly", () => {
    expect(matchPath("/foo/bar", "/foo/bar")).toEqual({});
    expect(matchPath("/foo/bar", "/foo/qux")).toBeNull();
    expect(matchPath("/foo/bar", "/foo")).toBeNull();
    expect(matchPath("/foo/bar", "/foo/bar/baz")).toBeNull();
  });

  it("captures params from a param pattern", () => {
    expect(matchPath("/dashboard/:id", "/dashboard/eng")).toEqual({
      id: "eng",
    });
    expect(matchPath("/repo/:owner/:name", "/repo/vela/router")).toEqual({
      owner: "vela",
      name: "router",
    });
  });

  it("URI-decodes captured params", () => {
    expect(matchPath("/hello/:who", "/hello/world%20wide")).toEqual({
      who: "world wide",
    });
  });

  it("normalizes trailing slashes on the input path", () => {
    expect(matchPath("/foo/bar", "/foo/bar/")).toEqual({});
    expect(matchPath("/dashboard/:id", "/dashboard/eng/")).toEqual({
      id: "eng",
    });
  });

  it("returns null when the input path is missing the leading slash", () => {
    expect(matchPath("/foo", "foo")).toBeNull();
  });

  it("throws when passed a URL with a query string", () => {
    expect(() => matchPath("/foo", "/foo?bar=1")).toThrow(/query string/);
  });

  it("captures a catch-all as a joined tail", () => {
    expect(matchPath("/files/*rest", "/files/a/b/c")).toEqual({
      rest: "a/b/c",
    });
  });

  it("catch-all matches zero trailing segments", () => {
    expect(matchPath("/files/*rest", "/files")).toEqual({ rest: "" });
    expect(matchPath("/files/*rest", "/files/")).toEqual({ rest: "" });
  });

  it("returns null for a path shorter than the pattern (no catch-all rescue)", () => {
    expect(matchPath("/dashboard/:id", "/dashboard")).toBeNull();
  });

  it("returns null for a path with an empty middle segment", () => {
    // "/dashboard//x" split → ["dashboard", "", "x"] — the "" fails
    // the non-empty param check.
    expect(matchPath("/dashboard/:id/:action", "/dashboard//edit")).toBeNull();
  });

  it("accepts a pre-compiled pattern", () => {
    const c = parsePattern("/repo/:owner/:name");
    expect(matchPath(c, "/repo/vela/router")).toEqual({
      owner: "vela",
      name: "router",
    });
  });
});

describe("parseQuery", () => {
  it("returns {} for empty input", () => {
    expect(parseQuery("")).toEqual({});
    expect(parseQuery("?")).toEqual({});
  });

  it("parses a single key=value", () => {
    expect(parseQuery("?a=1")).toEqual({ a: "1" });
    expect(parseQuery("a=1")).toEqual({ a: "1" });
  });

  it("parses multiple key=value pairs", () => {
    expect(parseQuery("?a=1&b=2")).toEqual({ a: "1", b: "2" });
  });

  it("URI-decodes both keys and values", () => {
    expect(parseQuery("?hello%20world=one%20two")).toEqual({
      "hello world": "one two",
    });
  });

  it("keeps LAST occurrence on repeated keys", () => {
    expect(parseQuery("?a=1&a=2&a=3")).toEqual({ a: "3" });
  });

  it("treats a bare key as an empty-string value", () => {
    expect(parseQuery("?flag")).toEqual({ flag: "" });
  });
});

describe("parseUrl", () => {
  it("splits path and search", () => {
    expect(parseUrl("/foo/bar?a=1")).toEqual({
      path: "/foo/bar",
      search: "?a=1",
    });
  });

  it("returns empty search for a path with no query", () => {
    expect(parseUrl("/foo/bar")).toEqual({ path: "/foo/bar", search: "" });
  });
});

describe("buildUrl", () => {
  it("builds a static URL", () => {
    expect(buildUrl("/foo/bar")).toBe("/foo/bar");
  });

  it("substitutes params", () => {
    expect(buildUrl("/dashboard/:id", { id: "eng" })).toBe("/dashboard/eng");
  });

  it("URI-encodes param values", () => {
    expect(buildUrl("/hello/:who", { who: "world wide" })).toBe(
      "/hello/world%20wide",
    );
  });

  it("appends a sorted, encoded query string", () => {
    expect(
      buildUrl(
        "/dashboard/:id",
        { id: "eng" },
        { range: "7d", panel: "revenue" },
      ),
    ).toBe("/dashboard/eng?panel=revenue&range=7d");
  });

  it("throws when a required param is missing", () => {
    expect(() => buildUrl("/dashboard/:id", {})).toThrow(/missing param/);
  });

  it("omits an absent catch-all cleanly", () => {
    // Base pattern kept; the catch-all is optional (empty = no
    // trailing segments), so an absent `rest` yields just the base.
    expect(buildUrl("/files/*rest")).toBe("/files");
    expect(buildUrl("/files/*rest", { rest: "" })).toBe("/files");
    expect(buildUrl("/files/*rest", { rest: "a/b/c" })).toBe("/files/a/b/c");
    // Root catch-all with no rest is the root URL.
    expect(buildUrl("/*rest")).toBe("/");
  });

  it("round-trips: matchPath(pattern, buildUrl(pattern, params)) returns the same params", () => {
    const pattern = "/repo/:owner/:name/tree/*rest";
    const params = { owner: "vela", name: "router", rest: "src/router.ts" };
    const url = buildUrl(pattern, params);
    const path = url.split("?")[0]!;
    expect(matchPath(pattern, path)).toEqual(params);
  });
});

describe("encodeQuery", () => {
  it("returns '' for an empty map", () => {
    expect(encodeQuery({})).toBe("");
  });

  it("sorts keys for determinism", () => {
    expect(encodeQuery({ b: "2", a: "1" })).toBe("a=1&b=2");
  });

  it("percent-encodes values", () => {
    expect(encodeQuery({ q: "hello world" })).toBe("q=hello%20world");
  });
});
