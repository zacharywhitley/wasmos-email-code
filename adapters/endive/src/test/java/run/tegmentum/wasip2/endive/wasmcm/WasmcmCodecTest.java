package run.tegmentum.wasip2.endive.wasmcm;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assertions.fail;

import java.io.ByteArrayOutputStream;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Nested;
import org.junit.jupiter.api.Test;

/**
 * Round-trip test coverage for {@link WasmcmCodec}.
 *
 * <p>Two complementary lanes:
 *
 * <ol>
 *   <li>Per-{@link ComponentValueKind} single-value encode → decode → assert equal. Verifies the
 *       encoder and decoder agree on every tag independently.
 *   <li>Full-frame round-trips, plus an end-to-end record round-trip that mirrors the shape of the
 *       {@code wasmos:host/http.fetch} {@code request} record — this is the shape {@code
 *       JvmWasmosHost} will marshal in production, so a passing round-trip here is a positive
 *       signal for the eventual dispatch wire.
 * </ol>
 *
 * <p>Byte-level wire-format checks are kept next to the round-trips so that a regression touching
 * the on-wire bytes (e.g. someone widening u16 payload from 2 to 4 bytes) fails loudly rather than
 * silently succeeding at round-trip via a paired encode/decode bug.
 */
@DisplayName("wasmcm codec: value-frame encode/decode round-trips")
final class WasmcmCodecTest {

  private static ComponentValue roundtripValue(ComponentValue v) {
    ByteArrayOutputStream buf = new ByteArrayOutputStream();
    WasmcmCodec.encodeValue(buf, v);
    byte[] bytes = buf.toByteArray();
    WasmcmCodec.Cursor cur = new WasmcmCodec.Cursor();
    ComponentValue back = WasmcmCodec.decodeValue(bytes, cur);
    assertEquals(bytes.length, cur.position(), "decoder must consume all bytes for " + v);
    return back;
  }

  private static void assertRoundtripsTo(ComponentValue v) {
    ComponentValue back = roundtripValue(v);
    assertEquals(v, back, "round-trip mismatch for " + v);
    assertEquals(v.kind(), back.kind(), "kind mismatch for " + v);
  }

  // ---------------------------------------------------------------------
  // Scalars.
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("bool round-trips")
  void boolRoundtrip() {
    assertRoundtripsTo(ComponentValue.bool(false));
    assertRoundtripsTo(ComponentValue.bool(true));
  }

  @Test
  @DisplayName("s8 / u8 round-trip full range")
  void byteRoundtrip() {
    assertRoundtripsTo(ComponentValue.s8((byte) -128));
    assertRoundtripsTo(ComponentValue.s8((byte) -1));
    assertRoundtripsTo(ComponentValue.s8((byte) 0));
    assertRoundtripsTo(ComponentValue.s8((byte) 127));
    assertRoundtripsTo(ComponentValue.u8(0));
    assertRoundtripsTo(ComponentValue.u8(255));
  }

  @Test
  @DisplayName("s16 / u16 round-trip and use 2-byte on-wire payload")
  void s16u16Roundtrip() {
    assertRoundtripsTo(ComponentValue.s16(Short.MIN_VALUE));
    assertRoundtripsTo(ComponentValue.s16((short) 0));
    assertRoundtripsTo(ComponentValue.s16(Short.MAX_VALUE));
    assertRoundtripsTo(ComponentValue.u16(0));
    assertRoundtripsTo(ComponentValue.u16(0xFFFF));
    // Also assert the wire shape: [tag=4 LE][value=0x1234 LE] => 6 bytes.
    ByteArrayOutputStream buf = new ByteArrayOutputStream();
    WasmcmCodec.encodeValue(buf, ComponentValue.u16(0x1234));
    byte[] wire = buf.toByteArray();
    assertArrayEquals(
        new byte[] {(byte) 0x04, 0x00, 0x00, 0x00, (byte) 0x34, (byte) 0x12},
        wire,
        "u16 wire shape must be [tag=4 LE][u16 LE], no padding");
  }

  @Test
  @DisplayName("s32 / u32 round-trip and use 4-byte on-wire payload")
  void s32u32Roundtrip() {
    assertRoundtripsTo(ComponentValue.s32(Integer.MIN_VALUE));
    assertRoundtripsTo(ComponentValue.s32(-1));
    assertRoundtripsTo(ComponentValue.s32(0));
    assertRoundtripsTo(ComponentValue.s32(Integer.MAX_VALUE));
    assertRoundtripsTo(ComponentValue.u32(0));
    // 0xDEAD_BEEF is negative when read as signed int — codec must not care.
    assertRoundtripsTo(ComponentValue.u32(0xDEADBEEF));
    ByteArrayOutputStream buf = new ByteArrayOutputStream();
    WasmcmCodec.encodeValue(buf, ComponentValue.u32(0xDEADBEEF));
    byte[] wire = buf.toByteArray();
    assertArrayEquals(
        new byte[] {
          (byte) 0x06, 0x00, 0x00, 0x00, (byte) 0xEF, (byte) 0xBE, (byte) 0xAD, (byte) 0xDE
        },
        wire,
        "u32 wire shape must be [tag=6 LE][u32 LE]");
  }

  @Test
  @DisplayName("s64 / u64 round-trip")
  void s64u64Roundtrip() {
    assertRoundtripsTo(ComponentValue.s64(Long.MIN_VALUE));
    assertRoundtripsTo(ComponentValue.s64(-1L));
    assertRoundtripsTo(ComponentValue.s64(0L));
    assertRoundtripsTo(ComponentValue.s64(Long.MAX_VALUE));
    assertRoundtripsTo(ComponentValue.u64(0L));
    assertRoundtripsTo(ComponentValue.u64(-1L)); // 0xFFFF_FFFF_FFFF_FFFF as unsigned
  }

  @Test
  @DisplayName("f32 / f64 preserve NaN payload bit-pattern")
  void floatRoundtripPreservesNaNBits() {
    assertRoundtripsTo(ComponentValue.f32(0.0f));
    assertRoundtripsTo(ComponentValue.f32(-0.0f));
    assertRoundtripsTo(ComponentValue.f32(Float.MAX_VALUE));
    assertRoundtripsTo(ComponentValue.f32(Float.MIN_VALUE));
    assertRoundtripsTo(ComponentValue.f32(Float.POSITIVE_INFINITY));
    assertRoundtripsTo(ComponentValue.f32(Float.NEGATIVE_INFINITY));
    // NaN payload preservation — the wire copies raw bits, so a decoder
    // that goes through Float#floatToIntBits (which canonicalises NaN)
    // would silently corrupt this.
    ComponentValue nanF32 = ComponentValue.f32(Float.intBitsToFloat(0x7FC00001));
    ComponentValue backF32 = roundtripValue(nanF32);
    assertEquals(
        0x7FC00001,
        Float.floatToRawIntBits(((ComponentValue.F32) backF32).value()),
        "f32 NaN bit-pattern must survive round-trip");

    assertRoundtripsTo(ComponentValue.f64(0.0));
    assertRoundtripsTo(ComponentValue.f64(Double.MAX_VALUE));
    assertRoundtripsTo(ComponentValue.f64(Double.POSITIVE_INFINITY));
    ComponentValue nanF64 = ComponentValue.f64(Double.longBitsToDouble(0x7FF8000000000001L));
    ComponentValue backF64 = roundtripValue(nanF64);
    assertEquals(
        0x7FF8000000000001L,
        Double.doubleToRawLongBits(((ComponentValue.F64) backF64).value()),
        "f64 NaN bit-pattern must survive round-trip");
  }

  @Test
  @DisplayName("char round-trip accepts BMP and supplementary code points")
  void charRoundtrip() {
    assertRoundtripsTo(ComponentValue.chr('a'));
    assertRoundtripsTo(ComponentValue.chr(0x1F600)); // GRINNING FACE
    assertRoundtripsTo(ComponentValue.chr(0x10FFFF)); // max Unicode scalar
    assertRoundtripsTo(ComponentValue.chr(0));
  }

  // ---------------------------------------------------------------------
  // String.
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("string round-trip: empty, ASCII, and multibyte UTF-8")
  void stringRoundtrip() {
    assertRoundtripsTo(ComponentValue.str(""));
    assertRoundtripsTo(ComponentValue.str("hello, world"));
    assertRoundtripsTo(ComponentValue.str("naïveté 😀")); // emoji outside BMP
  }

  // ---------------------------------------------------------------------
  // Container types.
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("list round-trip: empty, homogeneous, nested")
  void listRoundtrip() {
    assertRoundtripsTo(ComponentValue.list(Collections.emptyList()));
    assertRoundtripsTo(
        ComponentValue.list(
            Arrays.asList(ComponentValue.u32(1), ComponentValue.u32(2), ComponentValue.u32(3))));
    // Nested list.
    ComponentValue nested =
        ComponentValue.list(
            Arrays.asList(
                ComponentValue.list(Arrays.asList(ComponentValue.u8(1), ComponentValue.u8(2))),
                ComponentValue.list(Arrays.asList(ComponentValue.u8(3)))));
    assertRoundtripsTo(nested);
  }

  @Test
  @DisplayName("record round-trip preserves field order")
  void recordRoundtrip() {
    ComponentValue rec =
        ComponentValue.record(
            Arrays.asList(
                new RecordField("x", ComponentValue.s32(-1)),
                new RecordField("y", ComponentValue.str("hi"))));
    ComponentValue back = roundtripValue(rec);
    assertEquals(rec, back);
    List<RecordField> fields = ((ComponentValue.Record) back).fields();
    assertEquals("x", fields.get(0).name());
    assertEquals("y", fields.get(1).name());
  }

  @Test
  @DisplayName("tuple round-trip: heterogeneous element types")
  void tupleRoundtrip() {
    assertRoundtripsTo(
        ComponentValue.tuple(
            Arrays.asList(
                ComponentValue.bool(true), ComponentValue.u16(7), ComponentValue.str("t"))));
  }

  // ---------------------------------------------------------------------
  // Sum types.
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("variant round-trip: with and without payload")
  void variantRoundtrip() {
    assertRoundtripsTo(ComponentValue.variant("some", 1, ComponentValue.u32(42)));
    assertRoundtripsTo(ComponentValue.variantNoPayload("none", 0));
  }

  @Test
  @DisplayName("option round-trip: some/none")
  void optionRoundtrip() {
    assertRoundtripsTo(ComponentValue.none());
    assertRoundtripsTo(ComponentValue.option(ComponentValue.str("x")));
  }

  @Test
  @DisplayName("result round-trip: ok(none|some) and err(none|some)")
  void resultRoundtrip() {
    assertRoundtripsTo(ComponentValue.okNoPayload());
    assertRoundtripsTo(ComponentValue.ok(ComponentValue.u32(1)));
    assertRoundtripsTo(ComponentValue.errNoPayload());
    assertRoundtripsTo(ComponentValue.err(ComponentValue.str("bad")));
  }

  @Test
  @DisplayName("flags round-trip: empty and populated")
  void flagsRoundtrip() {
    assertRoundtripsTo(ComponentValue.flags(Collections.emptyList()));
    assertRoundtripsTo(ComponentValue.flags(Arrays.asList("read", "write")));
  }

  @Test
  @DisplayName("enum round-trip")
  void enumRoundtrip() {
    assertRoundtripsTo(ComponentValue.enumeration("green", 1));
  }

  @Test
  @DisplayName("own / borrow handles round-trip")
  void ownBorrowRoundtrip() {
    assertRoundtripsTo(ComponentValue.own(new ResourceHandle(7)));
    assertRoundtripsTo(ComponentValue.borrow(new ResourceHandle(0xFFFFFFFF)));
  }

  // ---------------------------------------------------------------------
  // Frames.
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("empty frame is header-only (8 bytes) with total-bytes = 8")
  void frameRoundtripEmpty() {
    byte[] bytes = WasmcmCodec.encodeFrame(Collections.emptyList());
    assertEquals(8, bytes.length, "empty frame is just [total=8][count=0]");
    int total = readU32LE(bytes, 0);
    assertEquals(bytes.length, total, "total-bytes header must equal actual length");
    List<ComponentValue> back = WasmcmCodec.decodeFrame(bytes);
    assertTrue(back.isEmpty());
  }

  @Test
  @DisplayName("mixed-shape frame round-trip: [u32, string, list<bool>]")
  void frameRoundtripMixed() {
    List<ComponentValue> vals =
        Arrays.asList(
            ComponentValue.u32(1),
            ComponentValue.str("hi"),
            ComponentValue.list(Collections.singletonList(ComponentValue.bool(true))));
    byte[] bytes = WasmcmCodec.encodeFrame(vals);
    int total = readU32LE(bytes, 0);
    assertEquals(bytes.length, total);
    assertEquals(vals, WasmcmCodec.decodeFrame(bytes));
  }

  @Test
  @DisplayName("decodeFrame accepts zero-length input as empty frame")
  void frameDecodeEmptyInput() {
    assertTrue(WasmcmCodec.decodeFrame(new byte[0]).isEmpty());
  }

  // ---------------------------------------------------------------------
  // End-to-end: wasmos:host/http.fetch request record shape.
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("http.fetch request record round-trips end to end")
  void httpFetchRequestRoundtrip() {
    // Mirrors `wasmos:host/http@0.1.0` `request`:
    //   record request {
    //     method:     string,
    //     url:        string,
    //     headers:    list<tuple<string, list<u8>>>,
    //     body:       list<u8>,
    //     timeout-ns: u64,
    //   }
    List<ComponentValue> headerRow1 =
        Arrays.asList(
            ComponentValue.str("content-type"),
            ComponentValue.list(bytesAsU8List("application/json".getBytes())));
    List<ComponentValue> headerRow2 =
        Arrays.asList(
            ComponentValue.str("accept"),
            ComponentValue.list(bytesAsU8List("application/json".getBytes())));
    ComponentValue headers =
        ComponentValue.list(
            Arrays.asList(ComponentValue.tuple(headerRow1), ComponentValue.tuple(headerRow2)));

    ComponentValue body = ComponentValue.list(bytesAsU8List("{\"q\":\"hello\"}".getBytes()));

    ComponentValue request =
        ComponentValue.record(
            Arrays.asList(
                new RecordField("method", ComponentValue.str("POST")),
                new RecordField("url", ComponentValue.str("https://example.test/echo")),
                new RecordField("headers", headers),
                new RecordField("body", body),
                new RecordField("timeout-ns", ComponentValue.u64(5_000_000_000L))));

    // Wrap in a frame — this is how `RuntimeInstance.callExport` will
    // deliver it in production.
    byte[] wire = WasmcmCodec.encodeFrame(Collections.singletonList(request));
    List<ComponentValue> back = WasmcmCodec.decodeFrame(wire);
    assertEquals(1, back.size(), "single-value frame");
    assertEquals(request, back.get(0), "http.fetch request must survive round-trip");

    // Also assert the accessor helpers land the fields where callers expect.
    ComponentValue.Record rec = (ComponentValue.Record) back.get(0);
    assertEquals("POST", ((ComponentValue.Str) rec.field("method").get()).value());
    assertEquals(
        "https://example.test/echo", ((ComponentValue.Str) rec.field("url").get()).value());
    assertEquals(5_000_000_000L, ((ComponentValue.U64) rec.field("timeout-ns").get()).value());
    assertNotNull(rec.field("body").orElse(null));
    // headers is list<tuple<string, list<u8>>> — walk it once for shape
    // sanity.
    ComponentValue.ListVal hs = (ComponentValue.ListVal) rec.field("headers").get();
    assertEquals(2, hs.items().size());
    ComponentValue.Tuple firstRow = (ComponentValue.Tuple) hs.items().get(0);
    assertEquals("content-type", ((ComponentValue.Str) firstRow.items().get(0)).value());
    ComponentValue.ListVal firstVal = (ComponentValue.ListVal) firstRow.items().get(1);
    // application/json is 16 bytes.
    assertEquals(16, firstVal.items().size());
  }

  // ---------------------------------------------------------------------
  // Error handling.
  // ---------------------------------------------------------------------

  @Nested
  @DisplayName("error paths")
  final class Errors {

    @Test
    @DisplayName("truncated payload throws Truncated")
    void truncated() {
      // Tag byte with no payload.
      byte[] buf = {(byte) 0x06, 0x00, 0x00, 0x00}; // TAG_U32 only, no 4-byte payload
      assertThrows(
          CodecException.Truncated.class,
          () -> WasmcmCodec.decodeValue(buf, new WasmcmCodec.Cursor()));
    }

    @Test
    @DisplayName("unknown tag throws UnknownTag carrying the raw tag")
    void unknownTag() {
      byte[] buf = {(byte) 0xFE, (byte) 0xFF, (byte) 0xFF, (byte) 0xFF};
      CodecException.UnknownTag err =
          assertThrows(
              CodecException.UnknownTag.class,
              () -> WasmcmCodec.decodeValue(buf, new WasmcmCodec.Cursor()));
      assertEquals(0xFFFFFFFE, err.tag());
    }

    @Test
    @DisplayName("out-of-range char codepoint throws InvalidChar")
    void invalidChar() {
      byte[] buf = new byte[8];
      writeU32LE(buf, 0, 11); // TAG_CHAR
      writeU32LE(buf, 4, 0x110000); // above Unicode range
      CodecException.InvalidChar err =
          assertThrows(
              CodecException.InvalidChar.class,
              () -> WasmcmCodec.decodeValue(buf, new WasmcmCodec.Cursor()));
      assertEquals(0x110000, err.codepoint());
    }

    @Test
    @DisplayName("surrogate char codepoint throws InvalidChar")
    void surrogateChar() {
      byte[] buf = new byte[8];
      writeU32LE(buf, 0, 11); // TAG_CHAR
      writeU32LE(buf, 4, 0xD800); // high-surrogate — not a scalar value
      assertThrows(
          CodecException.InvalidChar.class,
          () -> WasmcmCodec.decodeValue(buf, new WasmcmCodec.Cursor()));
    }

    @Test
    @DisplayName("bad option discriminant throws InvalidDiscriminant")
    void invalidOptionDiscriminant() {
      byte[] buf = new byte[5];
      writeU32LE(buf, 0, 17); // TAG_OPTION
      buf[4] = 0x02; // must be 0 or 1
      CodecException.InvalidDiscriminant err =
          assertThrows(
              CodecException.InvalidDiscriminant.class,
              () -> WasmcmCodec.decodeValue(buf, new WasmcmCodec.Cursor()));
      assertEquals(2, err.discriminant());
    }

    @Test
    @DisplayName("invalid UTF-8 in string payload throws InvalidUtf8")
    void invalidUtf8() {
      // TAG_STRING, len=1, payload=0xFF (invalid UTF-8 leading byte)
      byte[] buf = new byte[9];
      writeU32LE(buf, 0, 12); // TAG_STRING
      writeU32LE(buf, 4, 1); // length
      buf[8] = (byte) 0xFF;
      assertThrows(
          CodecException.InvalidUtf8.class,
          () -> WasmcmCodec.decodeValue(buf, new WasmcmCodec.Cursor()));
    }
  }

  // ---------------------------------------------------------------------
  // Convenience & low-level assertions.
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("kind() returns the correct tag for each ComponentValue subclass")
  void kindsMapToWireTags() {
    // Sanity that ComponentValueKind ordinals still line up with the Rust
    // TAG_* constants. If this fails, the codec is silently broken.
    ComponentValue[] samples = {
      ComponentValue.bool(true),
      ComponentValue.s8((byte) 0),
      ComponentValue.u8(0),
      ComponentValue.s16((short) 0),
      ComponentValue.u16(0),
      ComponentValue.s32(0),
      ComponentValue.u32(0),
      ComponentValue.s64(0L),
      ComponentValue.u64(0L),
      ComponentValue.f32(0f),
      ComponentValue.f64(0.0),
      ComponentValue.chr('a'),
      ComponentValue.str(""),
      ComponentValue.list(Collections.emptyList()),
      ComponentValue.record(Collections.emptyList()),
      ComponentValue.tuple(Collections.emptyList()),
      ComponentValue.variantNoPayload("x", 0),
      ComponentValue.none(),
      ComponentValue.okNoPayload(),
      ComponentValue.flags(Collections.emptyList()),
      ComponentValue.enumeration("x", 0),
      ComponentValue.own(new ResourceHandle(0)),
      ComponentValue.borrow(new ResourceHandle(0)),
    };
    int[] expectedTags = {
      0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22
    };
    assertEquals(expectedTags.length, samples.length, "coverage must include every tag");
    for (int i = 0; i < samples.length; i++) {
      assertEquals(expectedTags[i], samples[i].kind().tag(), samples[i] + " tag mismatch");
    }
  }

  @Test
  @DisplayName("ComponentValue equality survives structurally-equal but distinct instances")
  void componentValueEquality() {
    ComponentValue a =
        ComponentValue.record(
            Arrays.asList(
                new RecordField("a", ComponentValue.u32(1)),
                new RecordField("b", ComponentValue.str("x"))));
    ComponentValue b =
        ComponentValue.record(
            Arrays.asList(
                new RecordField("a", ComponentValue.u32(1)),
                new RecordField("b", ComponentValue.str("x"))));
    assertEquals(a, b, "structural equality");
    assertEquals(a.hashCode(), b.hashCode(), "equal values must hash equal");
  }

  @Test
  @DisplayName("ComponentValueKind.fromTag returns null for unknown tags")
  void fromTagUnknown() {
    assertNull(ComponentValueKind.fromTag(-1));
    assertNull(ComponentValueKind.fromTag(23));
    assertNull(ComponentValueKind.fromTag(9999));
    // Guard against off-by-one at the boundary.
    if (ComponentValueKind.fromTag(22) == null) {
      fail("tag 22 (BORROW) must resolve");
    }
  }

  // ---------------------------------------------------------------------
  // Test-local helpers.
  // ---------------------------------------------------------------------

  private static List<ComponentValue> bytesAsU8List(byte[] bytes) {
    List<ComponentValue> out = new ArrayList<>(bytes.length);
    for (byte b : bytes) {
      out.add(ComponentValue.u8(b & 0xFF));
    }
    return out;
  }

  private static int readU32LE(byte[] buf, int off) {
    return (buf[off] & 0xFF)
        | ((buf[off + 1] & 0xFF) << 8)
        | ((buf[off + 2] & 0xFF) << 16)
        | ((buf[off + 3] & 0xFF) << 24);
  }

  private static void writeU32LE(byte[] buf, int off, int v) {
    buf[off] = (byte) (v & 0xFF);
    buf[off + 1] = (byte) ((v >>> 8) & 0xFF);
    buf[off + 2] = (byte) ((v >>> 16) & 0xFF);
    buf[off + 3] = (byte) ((v >>> 24) & 0xFF);
  }
}
