/**
 * Conformance driver for the D2 signature envelope. Reads
 * `tests/conformance/manifest-signing.json` — the same file the Rust
 * codec's own tests iterate — and asserts `verifyManifestSignature`
 * agrees with the pinned outcome on every case. See
 * `tests/conformance/README.md` for the shape and taxonomy.
 *
 * Environment: vitest defaults to a Node runtime, which exposes
 * `globalThis.crypto.subtle` and Ed25519 verify from Node ≥ 18.17.
 * If the runtime lacks Ed25519 the driver skips (with a clear
 * `.skip` reason) rather than silently pass.
 */

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

import { describe, expect, it } from "vitest";

import { ShimError } from "./errors.js";
import {
  TrustRoot,
  verifyManifestSignature,
  type SignatureEnvelope,
} from "./signature.js";

interface RejectionExpected {
  readonly rejection: string;
}
type ExpectedOutcome = "ok" | RejectionExpected;

interface ConformanceCase {
  readonly name: string;
  readonly description: string;
  readonly publicKeyHex: string;
  readonly kid: string;
  readonly manifestBytesUtf8: string;
  readonly envelope: SignatureEnvelope;
  readonly expected: ExpectedOutcome;
}

const HERE = dirname(fileURLToPath(import.meta.url));
const VECTORS_PATH = resolve(
  HERE,
  "../../../tests/conformance/manifest-signing.json",
);

function loadCases(): ConformanceCase[] {
  const raw = readFileSync(VECTORS_PATH, "utf-8");
  const parsed = JSON.parse(raw) as ConformanceCase[];
  if (!Array.isArray(parsed) || parsed.length === 0) {
    throw new Error(
      `conformance vectors at ${VECTORS_PATH} must be a non-empty array`,
    );
  }
  return parsed;
}

function hexToBytes(hex: string): Uint8Array {
  if (hex.length !== 64) {
    throw new Error(`Ed25519 public key hex must be 64 chars; got ${hex.length}`);
  }
  const out = new Uint8Array(32);
  for (let i = 0; i < 32; i++) {
    const byte = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
    if (Number.isNaN(byte)) {
      throw new Error(`invalid hex at offset ${i * 2}: ${hex.slice(i * 2, i * 2 + 2)}`);
    }
    out[i] = byte;
  }
  return out;
}

/**
 * Map a `ShimError` to the codec-neutral rejection tag the vectors
 * file uses. Kept small and explicit so adding a taxonomy tag means
 * touching exactly one branch here (mirrors the Rust driver's
 * `tag_matches` helper).
 */
function classifyRejection(err: ShimError): string {
  const msg = err.message;
  if (err.tag === "policy-denied") {
    if (msg.includes("does not verify")) return "signature-invalid";
    if (msg.includes("unknown key id")) return "unknown-kid";
    return `policy-denied:${msg}`;
  }
  if (err.tag === "configuration-invalid") {
    if (msg.includes("unsupported alg")) return "unsupported-alg";
    if (msg.includes("b64:false")) return "invalid-b64";
    if (msg.includes("`crit`")) return "invalid-crit";
    return `configuration-invalid:${msg}`;
  }
  return `${err.tag}:${msg}`;
}

// Node ≥ 18.17 ships Ed25519 in SubtleCrypto. If some future runtime
// on which this test runs lacks it, skip rather than pretend to pass.
async function ed25519Available(): Promise<boolean> {
  if (typeof crypto === "undefined" || !crypto.subtle) return false;
  try {
    // 32 arbitrary bytes — importKey doesn't validate that the point
    // is on the curve, so an all-zero key is acceptable here.
    await crypto.subtle.importKey(
      "raw",
      new Uint8Array(32),
      { name: "Ed25519" } as AlgorithmIdentifier,
      false,
      ["verify"],
    );
    return true;
  } catch {
    return false;
  }
}

const cases = loadCases();
const ed25519Ready = await ed25519Available();

describe("manifest-signing conformance vectors", () => {
  if (!ed25519Ready) {
    it.skip("SubtleCrypto Ed25519 unavailable in this runtime", () => {
      // No-op skip so the reason surfaces in the vitest report.
    });
    return;
  }

  for (const c of cases) {
    it(c.name, async () => {
      const trust = new TrustRoot();
      trust.insert(c.kid, hexToBytes(c.publicKeyHex));
      const manifestBytes = new TextEncoder().encode(c.manifestBytesUtf8);

      if (c.expected === "ok") {
        const kid = await verifyManifestSignature(c.envelope, manifestBytes, trust);
        expect(typeof kid).toBe("string");
        expect(kid.length).toBeGreaterThan(0);
        return;
      }

      let caught: unknown;
      try {
        await verifyManifestSignature(c.envelope, manifestBytes, trust);
      } catch (err) {
        caught = err;
      }
      if (!(caught instanceof ShimError)) {
        throw new Error(
          `case \`${c.name}\`: expected ShimError rejection \`${c.expected.rejection}\`, got ${
            caught === undefined ? "no error" : String(caught)
          }`,
        );
      }
      const observed = classifyRejection(caught);
      expect(observed, `case \`${c.name}\` (${caught.message})`).toBe(
        c.expected.rejection,
      );
    });
  }

  // Coverage guard, mirroring the Rust-side test. Ensures every arm of
  // the shared taxonomy has at least one vector — otherwise a future
  // regression could go unnoticed on this side.
  it("covers every taxonomy tag", () => {
    const required = new Set([
      "ok",
      "signature-invalid",
      "unknown-kid",
      "unsupported-alg",
      "invalid-b64",
      "invalid-crit",
    ]);
    for (const c of cases) {
      required.delete(c.expected === "ok" ? "ok" : c.expected.rejection);
    }
    expect(Array.from(required)).toEqual([]);
  });
});
