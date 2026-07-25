package run.tegmentum.wasip2.endive.wasmcm;

/**
 * Type discriminator for {@link ComponentValue}. The ordinal of each constant is intentionally
 * distinct from the numeric tag written on the wire by {@link WasmcmCodec}; use {@link #tag()} for
 * the wire value.
 *
 * <p>Kept in the same wire order as {@code wasmcm-runtime-guest::codec::TAG_*} so a reviewer can
 * grep for the Rust constant and land on the matching Java enumerator.
 */
public enum ComponentValueKind {
  BOOL(0),
  S8(1),
  U8(2),
  S16(3),
  U16(4),
  S32(5),
  U32(6),
  S64(7),
  U64(8),
  F32(9),
  F64(10),
  CHAR(11),
  STRING(12),
  LIST(13),
  RECORD(14),
  TUPLE(15),
  VARIANT(16),
  OPTION(17),
  RESULT(18),
  FLAGS(19),
  ENUM(20),
  OWN(21),
  BORROW(22);

  private final int tag;

  ComponentValueKind(int tag) {
    this.tag = tag;
  }

  /** Wire tag (matches {@code TAG_*} constants in the Rust {@code codec} module). */
  public int tag() {
    return tag;
  }

  /**
   * Lookup a {@link ComponentValueKind} by its wire tag. Returns {@code null} if {@code tag} does
   * not correspond to a known variant — callers surface this as {@link CodecException.UnknownTag}.
   */
  public static ComponentValueKind fromTag(int tag) {
    if (tag < 0 || tag >= VALUES.length) {
      return null;
    }
    return VALUES[tag];
  }

  private static final ComponentValueKind[] VALUES = values();
}
