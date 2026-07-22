package run.tegmentum.wasmcm.endive;

/**
 * Marker type for {@code resource memory} handles from
 * {@code wasmcm:host/core-engine@0.1.0}.
 */
public final class MemoryHandle {
    public static final class Kind { private Kind() {} }

    private final Handle<Kind> handle;

    MemoryHandle(Handle<Kind> handle) {
        this.handle = handle;
    }

    public Handle<Kind> handle() {
        return handle;
    }
}
