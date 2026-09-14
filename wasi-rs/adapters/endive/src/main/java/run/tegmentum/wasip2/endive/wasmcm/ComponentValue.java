package run.tegmentum.wasip2.endive.wasmcm;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Objects;
import java.util.Optional;

/**
 * Immutable, tagged value in the wasmcm canonical value tree. Java analogue of {@code
 * wasmcm_canonical::ComponentValue}.
 *
 * <p>Instances are created via the static factory methods on this class ({@link #bool(boolean)},
 * {@link #str(String)}, {@link #list(List)}, etc.) or via the public constructors on the nested
 * subclasses. Instances are consumed via {@link #kind()} + a downcast to the matching subclass
 * (e.g. {@code ((ComponentValue.U32) v).value()}). Java 11 lacks pattern-match {@code instanceof},
 * so callers must {@code instanceof} + cast or dispatch on {@link #kind()}.
 *
 * <p>Every subclass provides value equality (including NaN bit-pattern equality for {@link F32} and
 * {@link F64} — matching the Rust codec's guarantee).
 *
 * <p>External code MUST NOT subclass {@link ComponentValue}; the sealed hierarchy is enforced by a
 * package-private constructor. Java 11 lacks the {@code sealed} keyword, so this is a convention
 * rather than a compile-time check.
 */
public abstract class ComponentValue {

  ComponentValue() {}

  /** Discriminator for this variant. Never {@code null}. */
  public abstract ComponentValueKind kind();

  // ---------------------------------------------------------------------
  // Static factories. Terse construction site aliases for the subclass
  // constructors below.
  // ---------------------------------------------------------------------

  public static ComponentValue bool(boolean v) {
    return new Bool(v);
  }

  public static ComponentValue s8(byte v) {
    return new S8(v);
  }

  public static ComponentValue u8(int v) {
    return new U8(v);
  }

  public static ComponentValue s16(short v) {
    return new S16(v);
  }

  public static ComponentValue u16(int v) {
    return new U16(v);
  }

  public static ComponentValue s32(int v) {
    return new S32(v);
  }

  public static ComponentValue u32(int v) {
    return new U32(v);
  }

  public static ComponentValue s64(long v) {
    return new S64(v);
  }

  public static ComponentValue u64(long v) {
    return new U64(v);
  }

  public static ComponentValue f32(float v) {
    return new F32(v);
  }

  public static ComponentValue f64(double v) {
    return new F64(v);
  }

  public static ComponentValue chr(int codepoint) {
    return new Char(codepoint);
  }

  public static ComponentValue str(String v) {
    return new Str(v);
  }

  public static ComponentValue list(List<ComponentValue> items) {
    return new ListVal(items);
  }

  public static ComponentValue record(List<RecordField> fields) {
    return new Record(fields);
  }

  public static ComponentValue tuple(List<ComponentValue> items) {
    return new Tuple(items);
  }

  public static ComponentValue variant(String caseName, int caseIndex, ComponentValue payload) {
    return new Variant(caseName, caseIndex, Optional.ofNullable(payload));
  }

  public static ComponentValue variantNoPayload(String caseName, int caseIndex) {
    return new Variant(caseName, caseIndex, Optional.empty());
  }

  public static ComponentValue option(ComponentValue inner) {
    return new Option(Optional.ofNullable(inner));
  }

  public static ComponentValue none() {
    return new Option(Optional.empty());
  }

  public static ComponentValue ok(ComponentValue payload) {
    return new Result(true, Optional.ofNullable(payload));
  }

  public static ComponentValue okNoPayload() {
    return new Result(true, Optional.empty());
  }

  public static ComponentValue err(ComponentValue payload) {
    return new Result(false, Optional.ofNullable(payload));
  }

  public static ComponentValue errNoPayload() {
    return new Result(false, Optional.empty());
  }

  public static ComponentValue flags(List<String> labels) {
    return new Flags(labels);
  }

  public static ComponentValue enumeration(String caseName, int caseIndex) {
    return new EnumVal(caseName, caseIndex);
  }

  public static ComponentValue own(ResourceHandle handle) {
    return new Own(handle);
  }

  public static ComponentValue borrow(ResourceHandle handle) {
    return new Borrow(handle);
  }

  // ---------------------------------------------------------------------
  // Subclasses — one per {@link ComponentValueKind}.
  // ---------------------------------------------------------------------

  public static final class Bool extends ComponentValue {
    private final boolean value;

    public Bool(boolean value) {
      this.value = value;
    }

    public boolean value() {
      return value;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.BOOL;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof Bool)) {
        return false;
      }
      return value == ((Bool) o).value;
    }

    @Override
    public int hashCode() {
      return Boolean.hashCode(value);
    }

    @Override
    public String toString() {
      return "Bool(" + value + ")";
    }
  }

  public static final class S8 extends ComponentValue {
    private final byte value;

    public S8(byte value) {
      this.value = value;
    }

    public byte value() {
      return value;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.S8;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof S8)) {
        return false;
      }
      return value == ((S8) o).value;
    }

    @Override
    public int hashCode() {
      return Byte.hashCode(value);
    }

    @Override
    public String toString() {
      return "S8(" + value + ")";
    }
  }

  public static final class U8 extends ComponentValue {
    private final int value;

    /**
     * @param value in the range {@code [0, 255]}; higher bits are masked off.
     */
    public U8(int value) {
      this.value = value & 0xFF;
    }

    /** Unsigned u8 value in {@code [0, 255]}. */
    public int value() {
      return value;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.U8;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof U8)) {
        return false;
      }
      return value == ((U8) o).value;
    }

    @Override
    public int hashCode() {
      return Integer.hashCode(value);
    }

    @Override
    public String toString() {
      return "U8(" + value + ")";
    }
  }

  public static final class S16 extends ComponentValue {
    private final short value;

    public S16(short value) {
      this.value = value;
    }

    public short value() {
      return value;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.S16;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof S16)) {
        return false;
      }
      return value == ((S16) o).value;
    }

    @Override
    public int hashCode() {
      return Short.hashCode(value);
    }

    @Override
    public String toString() {
      return "S16(" + value + ")";
    }
  }

  public static final class U16 extends ComponentValue {
    private final int value;

    /**
     * @param value in the range {@code [0, 65535]}; higher bits are masked off.
     */
    public U16(int value) {
      this.value = value & 0xFFFF;
    }

    /** Unsigned u16 value in {@code [0, 65535]}. */
    public int value() {
      return value;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.U16;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof U16)) {
        return false;
      }
      return value == ((U16) o).value;
    }

    @Override
    public int hashCode() {
      return Integer.hashCode(value);
    }

    @Override
    public String toString() {
      return "U16(" + value + ")";
    }
  }

  public static final class S32 extends ComponentValue {
    private final int value;

    public S32(int value) {
      this.value = value;
    }

    public int value() {
      return value;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.S32;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof S32)) {
        return false;
      }
      return value == ((S32) o).value;
    }

    @Override
    public int hashCode() {
      return Integer.hashCode(value);
    }

    @Override
    public String toString() {
      return "S32(" + value + ")";
    }
  }

  public static final class U32 extends ComponentValue {
    private final int value;

    /**
     * @param value stored as raw bits; use {@link Integer#toUnsignedLong(int)} to interpret.
     */
    public U32(int value) {
      this.value = value;
    }

    /**
     * Raw bits of the u32 value. Values greater than {@code 2^31 - 1} appear as negative; use
     * {@link Integer#toUnsignedLong(int)} when arithmetic or comparison as unsigned is needed.
     */
    public int value() {
      return value;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.U32;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof U32)) {
        return false;
      }
      return value == ((U32) o).value;
    }

    @Override
    public int hashCode() {
      return Integer.hashCode(value);
    }

    @Override
    public String toString() {
      return "U32(" + Integer.toUnsignedLong(value) + ")";
    }
  }

  public static final class S64 extends ComponentValue {
    private final long value;

    public S64(long value) {
      this.value = value;
    }

    public long value() {
      return value;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.S64;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof S64)) {
        return false;
      }
      return value == ((S64) o).value;
    }

    @Override
    public int hashCode() {
      return Long.hashCode(value);
    }

    @Override
    public String toString() {
      return "S64(" + value + ")";
    }
  }

  public static final class U64 extends ComponentValue {
    private final long value;

    /**
     * @param value stored as raw bits; use {@link Long#toUnsignedString(long)} to interpret.
     */
    public U64(long value) {
      this.value = value;
    }

    /**
     * Raw bits of the u64 value. Values greater than {@code 2^63 - 1} appear as negative; use
     * {@link Long#toUnsignedString(long)} for display.
     */
    public long value() {
      return value;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.U64;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof U64)) {
        return false;
      }
      return value == ((U64) o).value;
    }

    @Override
    public int hashCode() {
      return Long.hashCode(value);
    }

    @Override
    public String toString() {
      return "U64(" + Long.toUnsignedString(value) + ")";
    }
  }

  public static final class F32 extends ComponentValue {
    private final float value;

    public F32(float value) {
      this.value = value;
    }

    public float value() {
      return value;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.F32;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof F32)) {
        return false;
      }
      // Raw bits comparison to preserve NaN payload equality — the wire
      // format writes float bits verbatim, so equal on-wire => equal here.
      return Float.floatToRawIntBits(value) == Float.floatToRawIntBits(((F32) o).value);
    }

    @Override
    public int hashCode() {
      return Float.floatToRawIntBits(value);
    }

    @Override
    public String toString() {
      return "F32(" + value + ")";
    }
  }

  public static final class F64 extends ComponentValue {
    private final double value;

    public F64(double value) {
      this.value = value;
    }

    public double value() {
      return value;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.F64;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof F64)) {
        return false;
      }
      return Double.doubleToRawLongBits(value) == Double.doubleToRawLongBits(((F64) o).value);
    }

    @Override
    public int hashCode() {
      return Long.hashCode(Double.doubleToRawLongBits(value));
    }

    @Override
    public String toString() {
      return "F64(" + value + ")";
    }
  }

  public static final class Char extends ComponentValue {
    private final int codepoint;

    /**
     * @param codepoint Unicode scalar value in {@code [0, 0x10FFFF]} excluding surrogates. No range
     *     check is performed on construction — the invariant is only checked on decode.
     */
    public Char(int codepoint) {
      this.codepoint = codepoint;
    }

    public int codepoint() {
      return codepoint;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.CHAR;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof Char)) {
        return false;
      }
      return codepoint == ((Char) o).codepoint;
    }

    @Override
    public int hashCode() {
      return Integer.hashCode(codepoint);
    }

    @Override
    public String toString() {
      return String.format("Char(U+%04X)", codepoint);
    }
  }

  public static final class Str extends ComponentValue {
    private final String value;

    public Str(String value) {
      this.value = Objects.requireNonNull(value, "value");
    }

    public String value() {
      return value;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.STRING;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof Str)) {
        return false;
      }
      return value.equals(((Str) o).value);
    }

    @Override
    public int hashCode() {
      return value.hashCode();
    }

    @Override
    public String toString() {
      return "Str(" + value + ")";
    }
  }

  public static final class ListVal extends ComponentValue {
    private final List<ComponentValue> items;

    public ListVal(List<ComponentValue> items) {
      this.items =
          Collections.unmodifiableList(new ArrayList<>(Objects.requireNonNull(items, "items")));
    }

    public List<ComponentValue> items() {
      return items;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.LIST;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof ListVal)) {
        return false;
      }
      return items.equals(((ListVal) o).items);
    }

    @Override
    public int hashCode() {
      return items.hashCode();
    }

    @Override
    public String toString() {
      return "List" + items;
    }
  }

  public static final class Record extends ComponentValue {
    private final List<RecordField> fields;

    public Record(List<RecordField> fields) {
      this.fields =
          Collections.unmodifiableList(new ArrayList<>(Objects.requireNonNull(fields, "fields")));
    }

    public List<RecordField> fields() {
      return fields;
    }

    /** Convenience: first field named {@code name}, or {@link Optional#empty()}. */
    public Optional<ComponentValue> field(String name) {
      for (RecordField f : fields) {
        if (f.name().equals(name)) {
          return Optional.of(f.value());
        }
      }
      return Optional.empty();
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.RECORD;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof Record)) {
        return false;
      }
      return fields.equals(((Record) o).fields);
    }

    @Override
    public int hashCode() {
      return fields.hashCode();
    }

    @Override
    public String toString() {
      return "Record" + fields;
    }
  }

  public static final class Tuple extends ComponentValue {
    private final List<ComponentValue> items;

    public Tuple(List<ComponentValue> items) {
      this.items =
          Collections.unmodifiableList(new ArrayList<>(Objects.requireNonNull(items, "items")));
    }

    public List<ComponentValue> items() {
      return items;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.TUPLE;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof Tuple)) {
        return false;
      }
      return items.equals(((Tuple) o).items);
    }

    @Override
    public int hashCode() {
      return items.hashCode();
    }

    @Override
    public String toString() {
      return "Tuple" + items;
    }
  }

  public static final class Variant extends ComponentValue {
    private final String caseName;
    private final int caseIndex;
    private final Optional<ComponentValue> payload;

    public Variant(String caseName, int caseIndex, Optional<ComponentValue> payload) {
      this.caseName = Objects.requireNonNull(caseName, "caseName");
      this.caseIndex = caseIndex;
      this.payload = Objects.requireNonNull(payload, "payload");
    }

    public String caseName() {
      return caseName;
    }

    public int caseIndex() {
      return caseIndex;
    }

    public Optional<ComponentValue> payload() {
      return payload;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.VARIANT;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof Variant)) {
        return false;
      }
      Variant other = (Variant) o;
      return caseIndex == other.caseIndex
          && caseName.equals(other.caseName)
          && payload.equals(other.payload);
    }

    @Override
    public int hashCode() {
      return Objects.hash(caseName, caseIndex, payload);
    }

    @Override
    public String toString() {
      return "Variant("
          + caseName
          + "#"
          + caseIndex
          + ", "
          + payload.map(Object::toString).orElse("<none>")
          + ")";
    }
  }

  public static final class Option extends ComponentValue {
    private final Optional<ComponentValue> value;

    public Option(Optional<ComponentValue> value) {
      this.value = Objects.requireNonNull(value, "value");
    }

    public Optional<ComponentValue> value() {
      return value;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.OPTION;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof Option)) {
        return false;
      }
      return value.equals(((Option) o).value);
    }

    @Override
    public int hashCode() {
      return value.hashCode();
    }

    @Override
    public String toString() {
      return "Option(" + value.map(Object::toString).orElse("<none>") + ")";
    }
  }

  public static final class Result extends ComponentValue {
    private final boolean isOk;
    private final Optional<ComponentValue> payload;

    public Result(boolean isOk, Optional<ComponentValue> payload) {
      this.isOk = isOk;
      this.payload = Objects.requireNonNull(payload, "payload");
    }

    public boolean isOk() {
      return isOk;
    }

    public boolean isErr() {
      return !isOk;
    }

    public Optional<ComponentValue> payload() {
      return payload;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.RESULT;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof Result)) {
        return false;
      }
      Result other = (Result) o;
      return isOk == other.isOk && payload.equals(other.payload);
    }

    @Override
    public int hashCode() {
      return Objects.hash(isOk, payload);
    }

    @Override
    public String toString() {
      return (isOk ? "Ok(" : "Err(") + payload.map(Object::toString).orElse("<none>") + ")";
    }
  }

  public static final class Flags extends ComponentValue {
    private final List<String> labels;

    public Flags(List<String> labels) {
      this.labels =
          Collections.unmodifiableList(new ArrayList<>(Objects.requireNonNull(labels, "labels")));
    }

    public List<String> labels() {
      return labels;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.FLAGS;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof Flags)) {
        return false;
      }
      return labels.equals(((Flags) o).labels);
    }

    @Override
    public int hashCode() {
      return labels.hashCode();
    }

    @Override
    public String toString() {
      return "Flags" + labels;
    }
  }

  public static final class EnumVal extends ComponentValue {
    private final String caseName;
    private final int caseIndex;

    public EnumVal(String caseName, int caseIndex) {
      this.caseName = Objects.requireNonNull(caseName, "caseName");
      this.caseIndex = caseIndex;
    }

    public String caseName() {
      return caseName;
    }

    public int caseIndex() {
      return caseIndex;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.ENUM;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof EnumVal)) {
        return false;
      }
      EnumVal other = (EnumVal) o;
      return caseIndex == other.caseIndex && caseName.equals(other.caseName);
    }

    @Override
    public int hashCode() {
      return Objects.hash(caseName, caseIndex);
    }

    @Override
    public String toString() {
      return "Enum(" + caseName + "#" + caseIndex + ")";
    }
  }

  public static final class Own extends ComponentValue {
    private final ResourceHandle handle;

    public Own(ResourceHandle handle) {
      this.handle = Objects.requireNonNull(handle, "handle");
    }

    public ResourceHandle handle() {
      return handle;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.OWN;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof Own)) {
        return false;
      }
      return handle.equals(((Own) o).handle);
    }

    @Override
    public int hashCode() {
      return handle.hashCode();
    }

    @Override
    public String toString() {
      return "Own(" + handle + ")";
    }
  }

  public static final class Borrow extends ComponentValue {
    private final ResourceHandle handle;

    public Borrow(ResourceHandle handle) {
      this.handle = Objects.requireNonNull(handle, "handle");
    }

    public ResourceHandle handle() {
      return handle;
    }

    @Override
    public ComponentValueKind kind() {
      return ComponentValueKind.BORROW;
    }

    @Override
    public boolean equals(Object o) {
      if (this == o) {
        return true;
      }
      if (!(o instanceof Borrow)) {
        return false;
      }
      return handle.equals(((Borrow) o).handle);
    }

    @Override
    public int hashCode() {
      return handle.hashCode();
    }

    @Override
    public String toString() {
      return "Borrow(" + handle + ")";
    }
  }
}
