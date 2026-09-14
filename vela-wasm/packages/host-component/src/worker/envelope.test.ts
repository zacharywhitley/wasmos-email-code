import { describe, expect, it } from "vitest";
import {
  BOOTSTRAP_KIND,
  ERROR_KIND,
  ERROR_PARENT_KIND,
  HANDSHAKE_KIND,
  INVOKE_KIND,
  INVOKE_PARENT_KIND,
  OK_KIND,
  OK_PARENT_KIND,
  isWorkerBootstrap,
  isWorkerHandshake,
  isWorkerRequest,
  isWorkerResponse,
  isWorkerReverseRequest,
  isWorkerReverseResponse,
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

  it("exposes the reverse-invoke kind strings for the D-019 cross-worker capability flow", () => {
    // The `-parent` suffix on each reverse-kind tag makes the wire
    // direction legible from the frame alone — a bug that produces
    // a mis-directed frame surfaces as a kind-mismatch rather than
    // a silent mis-dispatch.
    expect(INVOKE_PARENT_KIND).toBe("invoke-parent");
    expect(OK_PARENT_KIND).toBe("ok-parent");
    expect(ERROR_PARENT_KIND).toBe("error-parent");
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

  it("accepts a bootstrap frame with a well-formed capabilities array", () => {
    expect(
      isWorkerBootstrap({
        kind: "bootstrap",
        entrypoint: "file:///ext.mjs",
        world: "wasmos:log/log-with-audit@0.1.0",
        capabilities: [
          {
            interface: "wasmos:log/audit-sink@0.1.0",
            methods: ["sink"],
          },
        ],
      }),
    ).toBe(true);
  });

  it("accepts a bootstrap frame with an empty capabilities array", () => {
    // An extension that declared no capabilities in its manifest
    // still bootstraps — the empty array is the "granted nothing"
    // marker.
    expect(
      isWorkerBootstrap({
        kind: "bootstrap",
        entrypoint: "file:///ext.mjs",
        world: "wasmos:log/log-implementer@0.1.0",
        capabilities: [],
      }),
    ).toBe(true);
  });

  it("rejects a bootstrap frame with a non-array capabilities field", () => {
    expect(
      isWorkerBootstrap({
        kind: "bootstrap",
        entrypoint: "file:///ext.mjs",
        world: "wasmos:log/log-implementer@0.1.0",
        capabilities: { audit: ["sink"] },
      }),
    ).toBe(false);
  });

  it("rejects a bootstrap frame with a malformed capability descriptor", () => {
    // The bootstrap guard rejects the WHOLE frame if any capability
    // descriptor is malformed — a partial capability set on the
    // worker side is worse than refusing to boot.
    expect(
      isWorkerBootstrap({
        kind: "bootstrap",
        entrypoint: "file:///ext.mjs",
        world: "wasmos:log/log-with-audit@0.1.0",
        capabilities: [
          { interface: "wasmos:log/audit-sink@0.1.0", methods: [42] },
        ],
      }),
    ).toBe(false);
  });

  it("rejects a bootstrap frame whose capability descriptor omits methods", () => {
    expect(
      isWorkerBootstrap({
        kind: "bootstrap",
        entrypoint: "file:///ext.mjs",
        world: "wasmos:log/log-with-audit@0.1.0",
        capabilities: [{ interface: "wasmos:log/audit-sink@0.1.0" }],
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

describe("isWorkerReverseRequest", () => {
  it("accepts a well-formed reverse-invoke frame", () => {
    expect(
      isWorkerReverseRequest({
        id: "wc-1",
        kind: "invoke-parent",
        interface: "wasmos:log/audit-sink@0.1.0",
        method: "sink",
        args: ["[info] hello"],
      }),
    ).toBe(true);
  });

  it("accepts a reverse-invoke frame with an empty args array", () => {
    expect(
      isWorkerReverseRequest({
        id: "wc-2",
        kind: "invoke-parent",
        interface: "wasmos:log/audit-sink@0.1.0",
        method: "flush",
        args: [],
      }),
    ).toBe(true);
  });

  it("rejects a reverse-invoke frame with the plain invoke kind", () => {
    // Direction matters — a frame with `kind: 'invoke'` MUST NOT
    // be treated as a reverse invoke; the plain-invoke path is
    // parent-to-worker only.
    expect(
      isWorkerReverseRequest({
        id: "wc-3",
        kind: "invoke",
        interface: "wasmos:log/audit-sink@0.1.0",
        method: "sink",
        args: [""],
      }),
    ).toBe(false);
  });

  it("rejects a reverse-invoke frame missing interface", () => {
    expect(
      isWorkerReverseRequest({
        id: "wc-4",
        kind: "invoke-parent",
        method: "sink",
        args: [""],
      }),
    ).toBe(false);
  });

  it("rejects a reverse-invoke frame missing method", () => {
    expect(
      isWorkerReverseRequest({
        id: "wc-5",
        kind: "invoke-parent",
        interface: "wasmos:log/audit-sink@0.1.0",
        args: [""],
      }),
    ).toBe(false);
  });
});

describe("isWorkerReverseResponse", () => {
  it("accepts a well-formed ok-parent response", () => {
    expect(
      isWorkerReverseResponse({
        id: "wc-1",
        kind: "ok-parent",
        value: undefined,
      }),
    ).toBe(true);
  });

  it("accepts a well-formed error-parent response", () => {
    expect(
      isWorkerReverseResponse({
        id: "wc-2",
        kind: "error-parent",
        message: "capability adapter threw",
        name: "TypeError",
      }),
    ).toBe(true);
  });

  it("rejects an ok reply on the wrong direction", () => {
    // A parent-invokes-worker reply frame (`kind: "ok"`) must not
    // be treated as a reverse-invoke reply — the two dispatch
    // tables would collide on shared ids otherwise.
    expect(
      isWorkerReverseResponse({ id: "wc-3", kind: "ok", value: 1 }),
    ).toBe(false);
  });

  it("rejects an error-parent response missing name", () => {
    expect(
      isWorkerReverseResponse({
        id: "wc-4",
        kind: "error-parent",
        message: "boom",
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
