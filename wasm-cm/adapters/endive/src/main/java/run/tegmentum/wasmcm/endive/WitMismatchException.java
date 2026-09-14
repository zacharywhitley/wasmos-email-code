package run.tegmentum.wasmcm.endive;

/**
 * Thrown by
 * {@link WasmcmRuntimeGuestLoader#introspectAndVerify(java.nio.file.Path, WorldManifest)}
 * when the actual manifest of a component (as observed via
 * {@link WitIntrospector}) does not structurally match the expected
 * {@link WorldManifest}.
 *
 * <p>The message summarizes which imports/exports are missing so a
 * host caller can react without re-running introspection.</p>
 */
public class WitMismatchException extends RuntimeException {
    private static final long serialVersionUID = 1L;

    private final WorldManifest actual;
    private final WorldManifest expected;

    public WitMismatchException(String message,
                                WorldManifest actual,
                                WorldManifest expected) {
        super(message);
        this.actual = actual;
        this.expected = expected;
    }

    public WorldManifest actual() { return actual; }
    public WorldManifest expected() { return expected; }
}
