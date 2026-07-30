package run.tegmentum.wasip2.endive;

/**
 * String encoding hint carried by a {@link HostProviderMemory} attachment.
 *
 * <p>Mirrors the {@code variant string-encoding { utf8, utf16, latin1-or-utf16 }} declaration in
 * {@code wasmos:host/embedder.wit} and matches {@code wasmcm_canonical::StringEncoding} on the Rust
 * side. The runtime-guest uses this hint when lowering / lifting {@code string} / {@code
 * list<char>} payloads across the memory-mode dispatch boundary — the string bytes in provider
 * memory need to be decoded with the same encoding they were emitted under.
 *
 * <p>Wire encoding (matches the raw-extern {@code wasmcm_host_provider_attach_memory} {@code
 * string_encoding_tag} argument): {@code 0 = UTF-8}, {@code 1 = UTF-16}, {@code 2 =
 * LATIN-1-or-UTF-16}. Use {@link #wireTag()} to obtain the u32 the guest expects.
 */
public enum StringEncoding {
  UTF8(0),
  UTF16(1),
  LATIN1_OR_UTF16(2);

  private final int wireTag;

  StringEncoding(int wireTag) {
    this.wireTag = wireTag;
  }

  /** Wire tag matching {@code wasmcm_host_provider_attach_memory}'s {@code string_encoding_tag}. */
  public int wireTag() {
    return wireTag;
  }

  /**
   * Convert this wasi-rs-side value into the bindgen-generated SPI variant. The SPI ships a
   * sealed-interface style with three nested no-arg concrete classes; we translate each enum
   * constant to a fresh instance of the corresponding class.
   */
  ai.tegmentum.wasmos.embedder.generated.StringEncoding toSpi() {
    switch (this) {
      case UTF8:
        return new ai.tegmentum.wasmos.embedder.generated.StringEncoding.Utf8();
      case UTF16:
        return new ai.tegmentum.wasmos.embedder.generated.StringEncoding.Utf16();
      case LATIN1_OR_UTF16:
        return new ai.tegmentum.wasmos.embedder.generated.StringEncoding.Latin1OrUtf16();
      default:
        throw new IllegalStateException("unhandled StringEncoding constant: " + this);
    }
  }

  /**
   * Round-trip inverse of {@link #toSpi()}. Returns the wasi-rs constant matching the SPI variant
   * instance. Any other {@code StringEncoding} implementation surfaces as an {@link
   * IllegalArgumentException} — the SPI's sealed shape means no third-party implementations should
   * exist.
   */
  static StringEncoding fromSpi(ai.tegmentum.wasmos.embedder.generated.StringEncoding spi) {
    if (spi == null) {
      throw new IllegalArgumentException("spi must not be null");
    }
    if (spi instanceof ai.tegmentum.wasmos.embedder.generated.StringEncoding.Utf8) {
      return UTF8;
    }
    if (spi instanceof ai.tegmentum.wasmos.embedder.generated.StringEncoding.Utf16) {
      return UTF16;
    }
    if (spi instanceof ai.tegmentum.wasmos.embedder.generated.StringEncoding.Latin1OrUtf16) {
      return LATIN1_OR_UTF16;
    }
    throw new IllegalArgumentException(
        "unknown SPI StringEncoding implementation: " + spi.getClass().getName());
  }

  /** Round-trip inverse of {@link #wireTag()}. Returns null on an out-of-range tag. */
  public static StringEncoding fromWireTag(int tag) {
    switch (tag) {
      case 0:
        return UTF8;
      case 1:
        return UTF16;
      case 2:
        return LATIN1_OR_UTF16;
      default:
        return null;
    }
  }
}
