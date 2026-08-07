import { describe, expect, it } from "vitest";
import {
  BOOTSTRAP_KIND,
  ERROR_KIND,
  HANDSHAKE_KIND,
  INVOKE_KIND,
  OK_KIND,
  isWorkerBootstrap,
  isWorkerHandshake,
  isWorkerRequest,
  isWorkerResponse,
} from "./envelope.js";

// Envelope tests focus on the type-guard boundary — the guards are
// the loader / dispatcher / proxy's ONLY defence against a
// malformed inbound frame. If a guard silently accepts a bad shape,
// the caller will dispatch garbage; if a guard silently rejects a
// good shape, the whole channel goes dead. Both directions matter,
// so each guard has at least one positive and one negative case.

describe("envelope kind constants", () => {
  it("exposes the expected wire-level kind strings", () => {
    expect(HANDSHAKE_KIND).toBe("ready");
    expect(BOOTSTRAP_KIND).toBe("bootstrap");
    expect(INVOKE_KIND).toBe("invoke");
    expect(OK_KIND).toBe("ok");
    expect(ERROR_KIND).toBe("error");
  });
});

describe("isWorkerHandshake", () => {
  it("accepts a well-formed handshake", () => {
    expect(isWorkerHandshake({ kind: "ready" })).toBe(true);
  });

  it("rejects a frame with the wrong kind", () => {
    expect(isWorkerHandshake({ kind: "bootstrap" })).toBe(false);
  });

  it("rejects primitives, arrays, and null", () => {
    expect(isWorkerHandshake(null)).toBe(false);
    expect(isWorkerHandshake(undefined)).toBe(false);
    expect(isWorkerHandshake("ready")).toBe(false);
    expect(isWorkerHandshake(["ready"])).toBe(false);
  });
});

describe("isWorkerBootstrap", () => {
  it("accepts a well-formed bootstrap frame", () => {
    expect(
      isWorkerBootstrap({
        kind: "bootstrap",
        entrypoint: "file:///ext.mjs",
        world: "wasmos:log/log-implementer@0.1.0",
      }),
    ).toBe(true);
  });

  it("rejects a bootstrap frame missing entrypoint", () => {
    expect(
      isWorkerBootstrap({
        kind: "bootstrap",
        world: "wasmos:log/log-implementer@0.1.0",
      }),
    ).toBe(false);
  });

  it("rejects a bootstrap frame with non-string world", () => {
    expect(
      isWorkerBootstrap({
        kind: "bootstrap",
        entrypoint: "file:///ext.mjs",
        world: 42,
      }),
    ).toBe(false);
  });
});

describe("isWorkerRequest", () => {
  it("accepts a well-formed invoke frame", () => {
    expect(
      isWorkerRequest({
        id: "wp-1",
        kind: "invoke",
        method: "write",
        args: ["info", "hello"],
      }),
    ).toBe(true);
  });

  it("accepts an empty args array", () => {
    expect(
      isWorkerRequest({
        id: "wp-2",
        kind: "invoke",
        method: "flush",
        args: [],
      }),
    ).toBe(true);
  });

  it("rejects an invoke frame with non-array args", () => {
    expect(
      isWorkerRequest({
        id: "wp-3",
        kind: "invoke",
        method: "write",
        args: { level: "info" },
      }),
    ).toBe(false);
  });

  it("rejects an invoke frame missing id", () => {
    expect(
      isWorkerRequest({ kind: "invoke", method: "write", args: [] }),
    ).toBe(false);
  });

  it("rejects a bootstrap frame", () => {
    expect(
      isWorkerRequest({
        kind: "bootstrap",
        entrypoint: "x",
        world: "y",
      }),
    ).toBe(false);
  });
});

describe("isWorkerResponse", () => {
  it("accepts a well-formed ok response", () => {
    expect(
      isWorkerResponse({ id: "wp-1", kind: "ok", value: { count: 3 } }),
    ).toBe(true);
  });

  it("accepts an ok response with undefined value", () => {
    expect(isWorkerResponse({ id: "wp-1", kind: "ok", value: undefined })).toBe(
      true,
    );
  });

  it("accepts a well-formed error response", () => {
    expect(
      isWorkerResponse({
        id: "wp-2",
        kind: "error",
        message: "boom",
        name: "AdapterError",
      }),
    ).toBe(true);
  });

  it("rejects an error response missing name", () => {
    expect(
      isWorkerResponse({ id: "wp-2", kind: "error", message: "boom" }),
    ).toBe(false);
  });

  it("rejects a response with unknown kind", () => {
    expect(isWorkerResponse({ id: "wp-3", kind: "weird" })).toBe(false);
  });

  it("rejects a response missing id", () => {
    expect(isWorkerResponse({ kind: "ok", value: 1 })).toBe(false);
  });
});
