package run.tegmentum.wasmcm.endive;

/**
 * Marker type for {@code resource global} handles from
 * {@code wasmcm:host/core-engine@0.1.0}.
 */
public final class GlobalHandle {
    public static final class Kind { private Kind() {} }

    private final Handle<Kind> handle;

    GlobalHandle(Handle<Kind> handle) {
        this.handle = handle;
    }

    public Handle<Kind> handle() {
        return handle;
    }
}
