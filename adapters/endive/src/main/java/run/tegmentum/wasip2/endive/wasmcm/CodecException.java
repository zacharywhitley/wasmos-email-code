package run.tegmentum.wasip2.endive.wasmcm;

/**
 * Codec error surfaced by {@link WasmcmCodec} when a frame is malformed or truncated. Mirrors
 * {@code wasmcm_runtime_guest::codec::CodecError}.
 *
 * <p>Unchecked so decoders sitting behind an SPI (e.g. {@code EmbedderCallbacks.hostCall}) can
 * translate at their own boundary rather than propagating {@code throws} up the call chain.
 */
public class CodecException extends RuntimeException {

  private static final long serialVersionUID = 1L;

  public CodecException(String message) {
    super(message);
  }

  /** Buffer ended before the value did. */
  public static final class Truncated extends CodecException {
    private static final long serialVersionUID = 1L;

    public Truncated() {
      super("codec: buffer truncated");
    }
  }

  /** A {@code char} payload was not a Unicode scalar value. */
  public static final class InvalidChar extends CodecException {
    private static final long serialVersionUID = 1L;
    private final int codepoint;

    public InvalidChar(int codepoint) {
      super(String.format("codec: invalid char codepoint 0x%x", codepoint));
      this.codepoint = codepoint;
    }

    public int codepoint() {
      return codepoint;
    }
  }

  /** A {@code string} / flag label / record field name payload was not valid UTF-8. */
  public static final class InvalidUtf8 extends CodecException {
    private static final long serialVersionUID = 1L;

    public InvalidUtf8() {
      super("codec: invalid utf-8 in string payload");
    }
  }

  /** The leading {@code u32 tag} did not match any known {@link ComponentValueKind}. */
  public static final class UnknownTag extends CodecException {
    private static final long serialVersionUID = 1L;
    private final int tag;

    public UnknownTag(int tag) {
      super("codec: unknown value tag " + Integer.toUnsignedLong(tag));
      this.tag = tag;
    }

    public int tag() {
      return tag;
    }
  }

  /** A boolean / option / result discriminant byte was outside the {@code {0, 1}} range. */
  public static final class InvalidDiscriminant extends CodecException {
    private static final long serialVersionUID = 1L;
    private final int discriminant;

    public InvalidDiscriminant(int discriminant) {
      super("codec: invalid discriminant byte " + (discriminant & 0xFF));
      this.discriminant = discriminant & 0xFF;
    }

    public int discriminant() {
      return discriminant;
    }
  }
}
