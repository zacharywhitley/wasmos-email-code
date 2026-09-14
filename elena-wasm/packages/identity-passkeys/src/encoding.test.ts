import { describe, expect, it } from "vitest";
import {
  base64urlDecode,
  base64urlEncode,
} from "./encoding.js";

describe("base64url round-trips", () => {
  it("preserves arbitrary byte sequences", () => {
    for (const label of ["", "hello", "01234567890", "\x00\x01\xff\xfe"]) {
      const buf = new TextEncoder().encode(label).buffer;
      const enc = base64urlEncode(buf as ArrayBuffer);
      const dec = base64urlDecode(enc);
      expect(new Uint8Array(dec)).toEqual(new Uint8Array(buf as ArrayBuffer));
    }
  });

  it("emits url-safe alphabet (no + / =)", () => {
    // Bytes that would trip padding + non-url-safe chars in standard
    // base64: 0xff and 0xfe pair produces `/+8=` in standard base64.
    const buf = new Uint8Array([0xff, 0xfe]).buffer;
    const enc = base64urlEncode(buf as ArrayBuffer);
    expect(enc).not.toContain("+");
    expect(enc).not.toContain("/");
    expect(enc).not.toContain("=");
  });

  it("decode rejects strings with non-url-safe chars", () => {
    expect(() => base64urlDecode("has+plus")).toThrow(
      /non-base64url chars/,
    );
    expect(() => base64urlDecode("has/slash")).toThrow(
      /non-base64url chars/,
    );
    expect(() => base64urlDecode("has=pad==")).toThrow(
      /non-base64url chars/,
    );
  });
});
