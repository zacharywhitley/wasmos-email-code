package run.tegmentum.wasmcm.endive;

/**
 * Marker type for {@code resource table} handles from
 * {@code wasmcm:host/core-engine@0.1.0}.
 */
public final class TableHandle {
    public static final class Kind { private Kind() {} }

    private final Handle<Kind> handle;

    TableHandle(Handle<Kind> handle) {
        this.handle = handle;
    }

    public Handle<Kind> handle() {
        return handle;
    }
}
