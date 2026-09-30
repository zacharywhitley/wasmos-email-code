/**
 * Conformance driver for `parseDigest` and `verifyDigest`. Reads
 * `tests/conformance/digest-parse.json` — the same file the Rust
 * `wasmos-artifact-cache::digest` tests iterate — and asserts the
 * JS shim agrees with the pinned outcome on every case.
 *
 * Two arrays: `parse` (wire → outcome) and `verify` (declared digest
 * + base64 content → outcome). Both algos (sha256 via SubtleCrypto,
 * blake3 via `@noble/hashes/blake3.js`) run on every verify case;
 * `skipJs` is retained on the schema for future divergence.
 *
 * See `tests/conformance/README.md` for the full case shape.
 */

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { Buffer } from "node:buffer";

import { describe, expect, it } from "vitest";

import { ShimError } from "./errors.js";
import { parseDigest, verifyDigest } from "./digest.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const VECTORS = resolve(HERE, "../../../tests/conformance/digest-parse.json");

interface ParseOk {
  readonly parse: "ok";
}
interface ParseReject {
  readonly parse: "reject";
  readonly tag: string;
}
type ParseExpected = ParseOk | ParseReject;

interface ParseCase {
  readonly name: string;
  readonly description: string;
  readonly input: string;
  readonly expected: ParseExpected;
}

interface VerifyCase {
  readonly name: string;
  readonly description: string;
  readonly digest: string;
  readonly contentBase64: string;
  readonly expected: { readonly verify: "ok" | "mismatch" };
  /** JS-side skip flag — see file header. */
  readonly skipJs: boolean;
}

interface Cases {
  readonly parse: readonly ParseCase[];
  readonly verify: readonly VerifyCase[];
}

function load(): Cases {
  const parsed = JSON.parse(readFileSync(VECTORS, "utf-8")) as Cases;
  if (!Array.isArray(parsed.parse) || parsed.parse.length === 0) {
    throw new Error(`${VECTORS} parse[] must be a non-empty array`);
  }
  if (!Array.isArray(parsed.verify) || parsed.verify.length === 0) {
    throw new Error(`${VECTORS} verify[] must be a non-empty array`);
  }
  return parsed;
}

function classifyRejection(err: unknown): string {
  if (err instanceof ShimError && err.tag === "configuration-invalid") {
    return "invalid-digest";
  }
  return `unmapped:${err instanceof Error ? err.message : String(err)}`;
}

const cases = load();

describe("digest-parse conformance vectors", () => {
  for (const c of cases.parse) {
    it(c.name, () => {
      if (c.expected.parse === "ok") {
        const d = parseDigest(c.input);
        expect(d.wire).toMatch(/^[a-z0-9]+:[0-9a-f]+$/);
        return;
      }
      let caught: unknown;
      try {
        parseDigest(c.input);
      } catch (err) {
        caught = err;
      }
      if (caught === undefined) {
        throw new Error(
          `case \`${c.name}\`: expected rejection \`${c.expected.tag}\`, got no error`,
        );
      }
      expect(classifyRejection(caught), `case \`${c.name}\``).toBe(
        c.expected.tag,
      );
    });
  }
});

describe("digest-verify conformance vectors", () => {
  for (const c of cases.verify) {
    // `skipJs` is retained as a divergence hook. No case currently
    // sets it (blake3 lands via `@noble/hashes` — see digest.ts);
    // any future case that only makes sense on the Rust side can
    // flip it back to `true` here and surface a visible skip
    // reason in the vitest report.
    if (c.skipJs) {
      it.skip(`${c.name} (skipJs: ${c.description})`, () => {
        // no-op; reason surfaces in the vitest report
      });
      continue;
    }
    it(c.name, async () => {
      const d = parseDigest(c.digest);
      const content = new Uint8Array(Buffer.from(c.contentBase64, "base64"));
      if (c.expected.verify === "ok") {
        await verifyDigest(d, content);
        return;
      }
      // "mismatch"
      let caught: unknown;
      try {
        await verifyDigest(d, content);
      } catch (err) {
        caught = err;
      }
      if (!(caught instanceof ShimError) || caught.tag !== "configuration-invalid") {
        throw new Error(
          `case \`${c.name}\`: expected ShimError(configuration-invalid), got ${
            caught === undefined ? "no error" : String(caught)
          }`,
        );
      }
    });
  }
});
