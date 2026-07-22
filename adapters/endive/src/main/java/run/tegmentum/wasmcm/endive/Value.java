package run.tegmentum.wasmcm.endive;

import java.util.Objects;

/**
 * Core-Wasm value variant. Mirrors the {@code value} variant of
 * {@code wit/core-engine.wit}. Sealed types were not available on Java 11,
 * so this is a discriminated-union record with static factory methods and a
 * {@link #type()} accessor for the {@link ValType} tag.
 *
 * <p>Value semantics are defined per-arm:</p>
 * <ul>
 *   <li>{@code i32/i64}: two's complement, delivered as {@code int}/{@code long}.</li>
 *   <li>{@code f32/f64}: IEEE-754 bits delivered as {@code float}/{@code double}.</li>
 *   <li>{@code v128}: 128-bit value in {@code (lo, hi)} u64 halves.</li>
 *   <li>{@code funcref}: opaque host id; {@code 0L} = null.</li>
 *   <li>{@code externref}: opaque host id; {@code 0L} = null.</li>
 * </ul>
 */
public final class Value {

    private final ValType type;
    private final long lo;
    private final long hi;

    private Value(ValType type, long lo, long hi) {
        this.type = type;
        this.lo = lo;
        this.hi = hi;
    }

    public ValType type() {
        return type;
    }

    public int asI32() {
        require(ValType.I32);
        return (int) lo;
    }

    public long asI64() {
        require(ValType.I64);
        return lo;
    }

    public float asF32() {
        require(ValType.F32);
        return Float.intBitsToFloat((int) lo);
    }

    public double asF64() {
        require(ValType.F64);
        return Double.longBitsToDouble(lo);
    }

    public long v128Lo() {
        require(ValType.V128);
        return lo;
    }

    public long v128Hi() {
        require(ValType.V128);
        return hi;
    }

    public long funcrefId() {
        require(ValType.FUNCREF);
        return lo;
    }

    public long externrefId() {
        require(ValType.EXTERNREF);
        return lo;
    }

    private void require(ValType expected) {
        if (type != expected) {
            throw new IllegalStateException(
                    "expected value of type " + expected + " but got " + type);
        }
    }

    public static Value i32(int v) {
        return new Value(ValType.I32, v & 0xFFFFFFFFL, 0L);
    }

    public static Value i64(long v) {
        return new Value(ValType.I64, v, 0L);
    }

    public static Value f32(float v) {
        return new Value(ValType.F32, Float.floatToRawIntBits(v) & 0xFFFFFFFFL, 0L);
    }

    public static Value f64(double v) {
        return new Value(ValType.F64, Double.doubleToRawLongBits(v), 0L);
    }

    public static Value v128(long lo, long hi) {
        return new Value(ValType.V128, lo, hi);
    }

    public static Value funcref(long id) {
        return new Value(ValType.FUNCREF, id, 0L);
    }

    public static Value externref(long id) {
        return new Value(ValType.EXTERNREF, id, 0L);
    }

    @Override
    public boolean equals(Object o) {
        if (!(o instanceof Value)) {
            return false;
        }
        Value v = (Value) o;
        return type == v.type && lo == v.lo && hi == v.hi;
    }

    @Override
    public int hashCode() {
        return Objects.hash(type, lo, hi);
    }

    @Override
    public String toString() {
        switch (type) {
            case I32:  return "i32(" + asI32() + ")";
            case I64:  return "i64(" + asI64() + ")";
            case F32:  return "f32(" + asF32() + ")";
            case F64:  return "f64(" + asF64() + ")";
            case V128: return "v128(" + Long.toHexString(lo) + ":" + Long.toHexString(hi) + ")";
            case FUNCREF:   return "funcref(" + lo + ")";
            case EXTERNREF: return "externref(" + lo + ")";
            default: return "?";
        }
    }
}
