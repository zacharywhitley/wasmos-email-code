import { afterEach, describe, expect, it } from "vitest";
import { jspiAvailable } from "./availability.js";

// The JSPI availability probe is a peer of `@wasmos/sdk`'s
// `jspiAvailable` — both must agree on whether the ambient
// `WebAssembly` global exposes the two JSPI constructors. Node +
// happy-dom ship no real JSPI, so every test here mutates the
// global directly and restores it after.

interface WATestable {
  Suspending?: unknown;
  promising?: unknown;
}

function withWebAssemblyPatch(patch: (wa: WATestable) => void, run: () => void): void {
  const wa = (globalThis as { WebAssembly?: WATestable }).WebAssembly;
  if (wa === undefined) throw new Error("WebAssembly missing from test environment");
  const originalSuspending = wa.Suspending;
  const originalPromising = wa.promising;
  patch(wa);
  try {
    run();
  } finally {
    if (originalSuspending === undefined) {
      delete wa.Suspending;
    } else {
      wa.Suspending = originalSuspending;
    }
    if (originalPromising === undefined) {
      delete wa.promising;
    } else {
      wa.promising = originalPromising;
    }
  }
}

afterEach(() => {
  const wa = (globalThis as { WebAssembly?: WATestable }).WebAssembly;
  if (wa === undefined) return;
  // A test that failed mid-patch might leave stubs behind; sweep
  // deterministically. Real JSPI environments must never see this
  // teardown because the ambient value never was a mock.
  if (typeof wa.Suspending === "function" && (wa.Suspending as { __mock?: unknown }).__mock) {
    delete wa.Suspending;
  }
  if (typeof wa.promising === "function" && (wa.promising as { __mock?: unknown }).__mock) {
    delete wa.promising;
  }
});

describe("jspiAvailable", () => {
  it("returns false when both JSPI constructors are absent", () => {
    withWebAssemblyPatch(
      (wa) => {
        delete wa.Suspending;
        delete wa.promising;
      },
      () => {
        expect(jspiAvailable()).toBe(false);
      },
    );
  });

  it("returns false when only Suspending is present", () => {
    withWebAssemblyPatch(
      (wa) => {
        wa.Suspending = function Suspending() {};
        (wa.Suspending as { __mock?: boolean }).__mock = true;
        delete wa.promising;
      },
      () => {
        expect(jspiAvailable()).toBe(false);
      },
    );
  });

  it("returns false when only promising is present", () => {
    withWebAssemblyPatch(
      (wa) => {
        delete wa.Suspending;
        wa.promising = function promising() {};
        (wa.promising as { __mock?: boolean }).__mock = true;
      },
      () => {
        expect(jspiAvailable()).toBe(false);
      },
    );
  });

  it("returns true when both constructors are present as functions", () => {
    withWebAssemblyPatch(
      (wa) => {
        wa.Suspending = function Suspending() {};
        (wa.Suspending as { __mock?: boolean }).__mock = true;
        wa.promising = function promising() {};
        (wa.promising as { __mock?: boolean }).__mock = true;
      },
      () => {
        expect(jspiAvailable()).toBe(true);
      },
    );
  });

  it("returns false when Suspending is present but not callable", () => {
    withWebAssemblyPatch(
      (wa) => {
        wa.Suspending = { not: "a function" };
        wa.promising = function promising() {};
        (wa.promising as { __mock?: boolean }).__mock = true;
      },
      () => {
        expect(jspiAvailable()).toBe(false);
      },
    );
  });
});
