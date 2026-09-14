package run.tegmentum.wasmcm.endive;

import java.util.Objects;

/**
 * Canonical error variant. Mirrors the {@code error} variant of
 * {@code wit/core-engine.wit}.
 *
 * <p>All host-side errors that cross the WIT boundary flow through this type.
 * The {@link Kind#TRAP} arm carries a {@link TrapCode}; all other arms carry
 * a human-readable message.</p>
 */
public final class Error {

    public enum Kind {
        MALFORMED,
        INVALID,
        UNLINKABLE,
        UNINSTANTIABLE,
        COMPILE,
        TRAP,
        UNSUPPORTED_FEATURE,
        INVALID_HANDLE,
        IO,
    }

    private final Kind kind;
    private final String message;
    private final TrapCode trap;

    private Error(Kind kind, String message, TrapCode trap) {
        this.kind = kind;
        this.message = message;
        this.trap = trap;
    }

    public Kind kind() {
        return kind;
    }

    public String message() {
        return message;
    }

    public TrapCode trap() {
        return trap;
    }

    public static Error malformed(String message) { return new Error(Kind.MALFORMED, message, null); }
    public static Error invalid(String message) { return new Error(Kind.INVALID, message, null); }
    public static Error unlinkable(String message) { return new Error(Kind.UNLINKABLE, message, null); }
    public static Error uninstantiable(String message) { return new Error(Kind.UNINSTANTIABLE, message, null); }
    public static Error compile(String message) { return new Error(Kind.COMPILE, message, null); }
    public static Error trap(TrapCode code) { return new Error(Kind.TRAP, null, Objects.requireNonNull(code)); }
    public static Error unsupportedFeature(String name) { return new Error(Kind.UNSUPPORTED_FEATURE, name, null); }
    public static Error invalidHandle() { return new Error(Kind.INVALID_HANDLE, null, null); }
    public static Error io(String message) { return new Error(Kind.IO, message, null); }

    /**
     * Runtime shim: adapters raise this to short-circuit out of an operation
     * that fails. The outer engine method translates it into whatever {@code
     * result<T, error>} shape the WIT-generated bindings expect.
     */
    public static final class Thrown extends RuntimeException {
        private final Error error;

        public Thrown(Error error) {
            super(describe(error));
            this.error = error;
        }

        public Error error() {
            return error;
        }

        private static String describe(Error e) {
            switch (e.kind) {
                case TRAP:
                    return "trap: " + e.trap.kind()
                            + (e.trap.message() == null ? "" : "(" + e.trap.message() + ")");
                default:
                    return e.kind.name().toLowerCase() + ": " + e.message;
            }
        }
    }
}
