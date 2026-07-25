package run.tegmentum.wasip2.endive.wasmcm;

import java.io.ByteArrayOutputStream;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.CodingErrorAction;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.Objects;
import java.util.Optional;

/**
 * Wire codec for wasmcm {@link ComponentValue} frames. Byte-for-byte compatible with the Rust codec
 * at {@code wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs}, which is the canonical specification
 * of the format.
 *
 * <h2>Frame layout</h2>
 *
 * <pre>
 *   frame  := [u32 total_bytes_including_header LE][u32 count LE][value * count]
 *   value  := [u32 tag LE][payload]
 * </pre>
 *
 * <p>All integers are little-endian; no padding is inserted between fields. Per-arm payload shapes
 * match the table at the top of the Rust module. An empty input ({@code bytes.length == 0}) decodes
 * to an empty frame — {@code arg_frame_len == 0} is the wasmcm-runtime-guest calling convention for
 * zero-arg exports.
 *
 * <p>Encoder methods build up a {@link ByteArrayOutputStream}; the frame builder patches the length
 * header in place at the end. Decoder methods take a byte array and advance a shared {@link
 * Cursor}, throwing {@link CodecException} subclasses on any malformed input.
 *
 * <p>All methods are stateless — a single {@link WasmcmCodec} instance is not required. The class
 * is not instantiable.
 */
public final class WasmcmCodec {

  private WasmcmCodec() {}

  // ---------------------------------------------------------------------
  // Cursor — mutable in/out position pointer for pull-parsing.
  // ---------------------------------------------------------------------

  /**
   * Mutable cursor used by decode methods. Passed by reference so nested {@link
   * #decodeValue(byte[], Cursor)} calls advance the shared position.
   */
  public static final class Cursor {
    private int position;

    public Cursor() {
      this(0);
    }

    public Cursor(int initial) {
      this.position = initial;
    }

    public int position() {
      return position;
    }

    void advance(int by) {
      position += by;
    }

    void set(int p) {
      position = p;
    }
  }

  // ---------------------------------------------------------------------
  // Frame encode / decode.
  // ---------------------------------------------------------------------

  /**
   * Encode {@code values} as a top-level frame. The returned array's length equals the embedded
   * {@code total_bytes} header, so a caller can pass it straight to a dispatch-alloc site.
   */
  public static byte[] encodeFrame(List<ComponentValue> values) {
    Objects.requireNonNull(values, "values");
    ByteArrayOutputStream buf = new ByteArrayOutputStream(16 + values.size() * 8);
    // Placeholder for total-bytes; patched below.
    putU32(buf, 0);
    putU32(buf, values.size());
    for (ComponentValue v : values) {
      encodeValue(buf, v);
    }
    byte[] out = buf.toByteArray();
    // Patch total-bytes header in place.
    writeU32LE(out, 0, out.length);
    return out;
  }

  /**
   * Decode a top-level frame. Mirror of {@link #encodeFrame(List)}. An empty {@code bytes} array
   * decodes to an empty list (matches the Rust codec's zero-arg convention).
   */
  public static List<ComponentValue> decodeFrame(byte[] bytes) {
    Objects.requireNonNull(bytes, "bytes");
    if (bytes.length == 0) {
      return new ArrayList<>();
    }
    Cursor cur = new Cursor();
    // Discard the total-bytes header — we do not enforce it, matching Rust.
    getU32(bytes, cur);
    int count = getU32(bytes, cur);
    // Interpret count as unsigned; negative here means the frame claims more
    // than 2^31 values which is not physically possible in bounds we care
    // about. Treat as truncated to fail closed.
    if (count < 0) {
      throw new CodecException.Truncated();
    }
    List<ComponentValue> out = new ArrayList<>(count);
    for (int i = 0; i < count; i++) {
      out.add(decodeValue(bytes, cur));
    }
    return out;
  }

  // ---------------------------------------------------------------------
  // Per-value encode.
  // ---------------------------------------------------------------------

  /** Encode a single {@link ComponentValue} — tag + payload — into {@code buf}. */
  public static void encodeValue(ByteArrayOutputStream buf, ComponentValue v) {
    Objects.requireNonNull(buf, "buf");
    Objects.requireNonNull(v, "v");
    putU32(buf, v.kind().tag());
    switch (v.kind()) {
      case BOOL:
        buf.write(((ComponentValue.Bool) v).value() ? 1 : 0);
        break;
      case S8:
        buf.write(((ComponentValue.S8) v).value() & 0xFF);
        break;
      case U8:
        buf.write(((ComponentValue.U8) v).value() & 0xFF);
        break;
      case S16:
        putI16(buf, ((ComponentValue.S16) v).value());
        break;
      case U16:
        putI16(buf, (short) ((ComponentValue.U16) v).value());
        break;
      case S32:
        putU32(buf, ((ComponentValue.S32) v).value());
        break;
      case U32:
        putU32(buf, ((ComponentValue.U32) v).value());
        break;
      case S64:
        putU64(buf, ((ComponentValue.S64) v).value());
        break;
      case U64:
        putU64(buf, ((ComponentValue.U64) v).value());
        break;
      case F32:
        putU32(buf, Float.floatToRawIntBits(((ComponentValue.F32) v).value()));
        break;
      case F64:
        putU64(buf, Double.doubleToRawLongBits(((ComponentValue.F64) v).value()));
        break;
      case CHAR:
        putU32(buf, ((ComponentValue.Char) v).codepoint());
        break;
      case STRING:
        putBytes(buf, ((ComponentValue.Str) v).value().getBytes(StandardCharsets.UTF_8));
        break;
      case LIST:
        {
          List<ComponentValue> items = ((ComponentValue.ListVal) v).items();
          putU32(buf, items.size());
          for (ComponentValue item : items) {
            encodeValue(buf, item);
          }
          break;
        }
      case RECORD:
        {
          List<RecordField> fields = ((ComponentValue.Record) v).fields();
          putU32(buf, fields.size());
          for (RecordField f : fields) {
            putBytes(buf, f.name().getBytes(StandardCharsets.UTF_8));
            encodeValue(buf, f.value());
          }
          break;
        }
      case TUPLE:
        {
          List<ComponentValue> items = ((ComponentValue.Tuple) v).items();
          putU32(buf, items.size());
          for (ComponentValue item : items) {
            encodeValue(buf, item);
          }
          break;
        }
      case VARIANT:
        {
          ComponentValue.Variant var = (ComponentValue.Variant) v;
          putU32(buf, var.caseIndex());
          putBytes(buf, var.caseName().getBytes(StandardCharsets.UTF_8));
          Optional<ComponentValue> payload = var.payload();
          if (payload.isPresent()) {
            buf.write(1);
            encodeValue(buf, payload.get());
          } else {
            buf.write(0);
          }
          break;
        }
      case OPTION:
        {
          Optional<ComponentValue> inner = ((ComponentValue.Option) v).value();
          if (inner.isPresent()) {
            buf.write(1);
            encodeValue(buf, inner.get());
          } else {
            buf.write(0);
          }
          break;
        }
      case RESULT:
        {
          ComponentValue.Result r = (ComponentValue.Result) v;
          buf.write(r.isOk() ? 1 : 0);
          Optional<ComponentValue> payload = r.payload();
          if (payload.isPresent()) {
            buf.write(1);
            encodeValue(buf, payload.get());
          } else {
            buf.write(0);
          }
          break;
        }
      case FLAGS:
        {
          List<String> labels = ((ComponentValue.Flags) v).labels();
          putU32(buf, labels.size());
          for (String label : labels) {
            putBytes(buf, label.getBytes(StandardCharsets.UTF_8));
          }
          break;
        }
      case ENUM:
        {
          ComponentValue.EnumVal e = (ComponentValue.EnumVal) v;
          putU32(buf, e.caseIndex());
          putBytes(buf, e.caseName().getBytes(StandardCharsets.UTF_8));
          break;
        }
      case OWN:
        putU32(buf, ((ComponentValue.Own) v).handle().handle());
        break;
      case BORROW:
        putU32(buf, ((ComponentValue.Borrow) v).handle().handle());
        break;
      default:
        // Unreachable: every enum value has an arm above. Keep the default
        // to fail closed if a new kind is added without a codec update.
        throw new CodecException("codec: unhandled kind " + v.kind());
    }
  }

  // ---------------------------------------------------------------------
  // Per-value decode.
  // ---------------------------------------------------------------------

  /** Decode a single value at the current cursor position. */
  public static ComponentValue decodeValue(byte[] bytes, Cursor cur) {
    Objects.requireNonNull(bytes, "bytes");
    Objects.requireNonNull(cur, "cur");
    int rawTag = getU32(bytes, cur);
    ComponentValueKind kind = ComponentValueKind.fromTag(rawTag);
    if (kind == null) {
      throw new CodecException.UnknownTag(rawTag);
    }
    switch (kind) {
      case BOOL:
        {
          int b = getU8(bytes, cur);
          if (b == 0) {
            return ComponentValue.bool(false);
          }
          if (b == 1) {
            return ComponentValue.bool(true);
          }
          throw new CodecException.InvalidDiscriminant(b);
        }
      case S8:
        return ComponentValue.s8((byte) getU8(bytes, cur));
      case U8:
        return ComponentValue.u8(getU8(bytes, cur));
      case S16:
        return ComponentValue.s16(getI16(bytes, cur));
      case U16:
        return ComponentValue.u16(getI16(bytes, cur) & 0xFFFF);
      case S32:
        return ComponentValue.s32(getU32(bytes, cur));
      case U32:
        return ComponentValue.u32(getU32(bytes, cur));
      case S64:
        return ComponentValue.s64(getU64(bytes, cur));
      case U64:
        return ComponentValue.u64(getU64(bytes, cur));
      case F32:
        return ComponentValue.f32(Float.intBitsToFloat(getU32(bytes, cur)));
      case F64:
        return ComponentValue.f64(Double.longBitsToDouble(getU64(bytes, cur)));
      case CHAR:
        {
          int cp = getU32(bytes, cur);
          // Valid Unicode scalar range is [0, 0x10FFFF] minus surrogates.
          if (cp < 0 || cp > 0x10FFFF || (cp >= 0xD800 && cp <= 0xDFFF)) {
            throw new CodecException.InvalidChar(cp);
          }
          return ComponentValue.chr(cp);
        }
      case STRING:
        return ComponentValue.str(getString(bytes, cur));
      case LIST:
        {
          int count = getU32(bytes, cur);
          if (count < 0) {
            throw new CodecException.Truncated();
          }
          List<ComponentValue> items = new ArrayList<>(count);
          for (int i = 0; i < count; i++) {
            items.add(decodeValue(bytes, cur));
          }
          return ComponentValue.list(items);
        }
      case RECORD:
        {
          int count = getU32(bytes, cur);
          if (count < 0) {
            throw new CodecException.Truncated();
          }
          List<RecordField> fields = new ArrayList<>(count);
          for (int i = 0; i < count; i++) {
            String name = getString(bytes, cur);
            ComponentValue value = decodeValue(bytes, cur);
            fields.add(new RecordField(name, value));
          }
          return ComponentValue.record(fields);
        }
      case TUPLE:
        {
          int count = getU32(bytes, cur);
          if (count < 0) {
            throw new CodecException.Truncated();
          }
          List<ComponentValue> items = new ArrayList<>(count);
          for (int i = 0; i < count; i++) {
            items.add(decodeValue(bytes, cur));
          }
          return ComponentValue.tuple(items);
        }
      case VARIANT:
        {
          int caseIndex = getU32(bytes, cur);
          String caseName = getString(bytes, cur);
          int hasPayload = getU8(bytes, cur);
          Optional<ComponentValue> payload;
          if (hasPayload == 0) {
            payload = Optional.empty();
          } else if (hasPayload == 1) {
            payload = Optional.of(decodeValue(bytes, cur));
          } else {
            throw new CodecException.InvalidDiscriminant(hasPayload);
          }
          return new ComponentValue.Variant(caseName, caseIndex, payload);
        }
      case OPTION:
        {
          int hasValue = getU8(bytes, cur);
          if (hasValue == 0) {
            return ComponentValue.none();
          }
          if (hasValue == 1) {
            return ComponentValue.option(decodeValue(bytes, cur));
          }
          throw new CodecException.InvalidDiscriminant(hasValue);
        }
      case RESULT:
        {
          int isOk = getU8(bytes, cur);
          int hasPayload = getU8(bytes, cur);
          Optional<ComponentValue> payload;
          if (hasPayload == 0) {
            payload = Optional.empty();
          } else if (hasPayload == 1) {
            payload = Optional.of(decodeValue(bytes, cur));
          } else {
            throw new CodecException.InvalidDiscriminant(hasPayload);
          }
          if (isOk == 1) {
            return new ComponentValue.Result(true, payload);
          }
          if (isOk == 0) {
            return new ComponentValue.Result(false, payload);
          }
          throw new CodecException.InvalidDiscriminant(isOk);
        }
      case FLAGS:
        {
          int count = getU32(bytes, cur);
          if (count < 0) {
            throw new CodecException.Truncated();
          }
          List<String> labels = new ArrayList<>(count);
          for (int i = 0; i < count; i++) {
            labels.add(getString(bytes, cur));
          }
          return ComponentValue.flags(labels);
        }
      case ENUM:
        {
          int caseIndex = getU32(bytes, cur);
          String caseName = getString(bytes, cur);
          return new ComponentValue.EnumVal(caseName, caseIndex);
        }
      case OWN:
        return ComponentValue.own(new ResourceHandle(getU32(bytes, cur)));
      case BORROW:
        return ComponentValue.borrow(new ResourceHandle(getU32(bytes, cur)));
      default:
        // Unreachable: fromTag() would have returned null.
        throw new CodecException.UnknownTag(rawTag);
    }
  }

  // ---------------------------------------------------------------------
  // Low-level put helpers (encode).
  // ---------------------------------------------------------------------

  private static void putU32(ByteArrayOutputStream buf, int v) {
    buf.write(v & 0xFF);
    buf.write((v >>> 8) & 0xFF);
    buf.write((v >>> 16) & 0xFF);
    buf.write((v >>> 24) & 0xFF);
  }

  private static void putU64(ByteArrayOutputStream buf, long v) {
    for (int i = 0; i < 8; i++) {
      buf.write((int) ((v >>> (i * 8)) & 0xFF));
    }
  }

  private static void putI16(ByteArrayOutputStream buf, short v) {
    buf.write(v & 0xFF);
    buf.write((v >>> 8) & 0xFF);
  }

  private static void putBytes(ByteArrayOutputStream buf, byte[] bytes) {
    putU32(buf, bytes.length);
    buf.write(bytes, 0, bytes.length);
  }

  // Absolute-position patch used by encodeFrame to backfill the total-bytes
  // header once the buffer size is known.
  private static void writeU32LE(byte[] buf, int off, int v) {
    buf[off] = (byte) (v & 0xFF);
    buf[off + 1] = (byte) ((v >>> 8) & 0xFF);
    buf[off + 2] = (byte) ((v >>> 16) & 0xFF);
    buf[off + 3] = (byte) ((v >>> 24) & 0xFF);
  }

  // ---------------------------------------------------------------------
  // Low-level get helpers (decode).
  // ---------------------------------------------------------------------

  private static int getU8(byte[] bytes, Cursor cur) {
    int p = cur.position();
    if (p >= bytes.length) {
      throw new CodecException.Truncated();
    }
    cur.advance(1);
    return bytes[p] & 0xFF;
  }

  private static short getI16(byte[] bytes, Cursor cur) {
    int p = cur.position();
    if (p + 2 > bytes.length) {
      throw new CodecException.Truncated();
    }
    cur.advance(2);
    return (short) ((bytes[p] & 0xFF) | ((bytes[p + 1] & 0xFF) << 8));
  }

  private static int getU32(byte[] bytes, Cursor cur) {
    int p = cur.position();
    if (p + 4 > bytes.length) {
      throw new CodecException.Truncated();
    }
    cur.advance(4);
    return (bytes[p] & 0xFF)
        | ((bytes[p + 1] & 0xFF) << 8)
        | ((bytes[p + 2] & 0xFF) << 16)
        | ((bytes[p + 3] & 0xFF) << 24);
  }

  private static long getU64(byte[] bytes, Cursor cur) {
    int p = cur.position();
    if (p + 8 > bytes.length) {
      throw new CodecException.Truncated();
    }
    cur.advance(8);
    long v = 0;
    for (int i = 0; i < 8; i++) {
      v |= ((long) (bytes[p + i] & 0xFF)) << (i * 8);
    }
    return v;
  }

  private static String getString(byte[] bytes, Cursor cur) {
    int len = getU32(bytes, cur);
    if (len < 0) {
      throw new CodecException.Truncated();
    }
    int p = cur.position();
    if (p + len > bytes.length) {
      throw new CodecException.Truncated();
    }
    // Strict UTF-8 decode — mirror the Rust codec's InvalidUtf8 error.
    java.nio.charset.CharsetDecoder decoder =
        StandardCharsets.UTF_8
            .newDecoder()
            .onMalformedInput(CodingErrorAction.REPORT)
            .onUnmappableCharacter(CodingErrorAction.REPORT);
    try {
      String s = decoder.decode(java.nio.ByteBuffer.wrap(bytes, p, len)).toString();
      cur.advance(len);
      return s;
    } catch (CharacterCodingException e) {
      throw new CodecException.InvalidUtf8();
    }
  }
}
