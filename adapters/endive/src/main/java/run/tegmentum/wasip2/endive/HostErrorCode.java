package run.tegmentum.wasip2.endive;

/**
 * Tag <-> C ABI return code mapping for the {@code host-error} variant
 * in {@code wit/host-primitives.wit}.
 *
 * <p>Kept in one place so the Rust side ({@code HostError::to_c_code}
 * in {@code wasi-p2-common}) and the Java side are provably in sync.
 * See the source of truth on the Rust side; the values here must
 * mirror it exactly.</p>
 */
public enum HostErrorCode {
    NOT_FOUND(-1),
    PERMISSION_DENIED(-2),
    INVALID_ARGUMENT(-3),
    IO(-4),
    OTHER(-5);

    private final int code;

    HostErrorCode(int code) {
        this.code = code;
    }

    /** The C ABI code used across the guest/host boundary. */
    public int code() {
        return code;
    }

    /** Convenience for {@link HostPrimitives} implementations. */
    public static int codeOf(HostErrorCode kind) {
        return kind.code;
    }
}
