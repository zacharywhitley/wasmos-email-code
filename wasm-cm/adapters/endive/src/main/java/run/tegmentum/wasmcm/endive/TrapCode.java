package run.tegmentum.wasmcm.endive;

import java.util.Objects;

/**
 * Canonical trap enumeration. Mirrors the {@code trap-code} variant of
 * {@code wit/core-engine.wit}. Adapter-specific trap messages are surfaced via
 * the {@link #other(String)} arm rather than leaking through as a raw string.
 */
public final class TrapCode {

    public enum Kind {
        UNREACHABLE,
        MEMORY_OUT_OF_BOUNDS,
        TABLE_OUT_OF_BOUNDS,
        INDIRECT_CALL_TYPE_MISMATCH,
        INTEGER_DIVIDE_BY_ZERO,
        INTEGER_OVERFLOW,
        INVALID_CONVERSION_TO_INTEGER,
        NULL_REFERENCE,
        CAST_FAILURE,
        STACK_OVERFLOW,
        INTERRUPTED,
        OTHER,
    }

    private final Kind kind;
    private final String message;

    private TrapCode(Kind kind, String message) {
        this.kind = kind;
        this.message = message;
    }

    public Kind kind() {
        return kind;
    }

    /** Only meaningful for {@link Kind#OTHER}. */
    public String message() {
        return message;
    }

    public static TrapCode unreachable() { return new TrapCode(Kind.UNREACHABLE, null); }
    public static TrapCode memoryOutOfBounds() { return new TrapCode(Kind.MEMORY_OUT_OF_BOUNDS, null); }
    public static TrapCode tableOutOfBounds() { return new TrapCode(Kind.TABLE_OUT_OF_BOUNDS, null); }
    public static TrapCode indirectCallTypeMismatch() { return new TrapCode(Kind.INDIRECT_CALL_TYPE_MISMATCH, null); }
    public static TrapCode integerDivideByZero() { return new TrapCode(Kind.INTEGER_DIVIDE_BY_ZERO, null); }
    public static TrapCode integerOverflow() { return new TrapCode(Kind.INTEGER_OVERFLOW, null); }
    public static TrapCode invalidConversionToInteger() { return new TrapCode(Kind.INVALID_CONVERSION_TO_INTEGER, null); }
    public static TrapCode nullReference() { return new TrapCode(Kind.NULL_REFERENCE, null); }
    public static TrapCode castFailure() { return new TrapCode(Kind.CAST_FAILURE, null); }
    public static TrapCode stackOverflow() { return new TrapCode(Kind.STACK_OVERFLOW, null); }
    public static TrapCode interrupted() { return new TrapCode(Kind.INTERRUPTED, null); }

    public static TrapCode other(String message) {
        return new TrapCode(Kind.OTHER, Objects.requireNonNull(message));
    }

    /**
     * Classify a raw Endive exception message into a canonical trap code, per
     * the mapping table in {@code docs/phase-0/04-endive-mapping.md} §Trap surfacing.
     */
    public static TrapCode classify(String message) {
        if (message == null) {
            return other("");
        }
        String m = message.toLowerCase();
        if (m.contains("unreachable")) return unreachable();
        if (m.contains("out of bounds memory")) return memoryOutOfBounds();
        if (m.contains("out of bounds table")) return tableOutOfBounds();
        if (m.contains("integer divide by zero")) return integerDivideByZero();
        if (m.contains("integer overflow")) return integerOverflow();
        if (m.contains("invalid conversion to integer")) return invalidConversionToInteger();
        if (m.contains("null i31 reference")
                || m.contains("null structure")
                || m.contains("null array reference")
                || m.contains("null function reference")) {
            return nullReference();
        }
        if (m.contains("cast failure")) return castFailure();
        if (m.contains("indirect call type mismatch")) return indirectCallTypeMismatch();
        if (m.contains("call stack exhausted") || m.contains("stack overflow")) return stackOverflow();
        return other(message);
    }
}
