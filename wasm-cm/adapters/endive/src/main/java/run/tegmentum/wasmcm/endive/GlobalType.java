package run.tegmentum.wasmcm.endive;

/**
 * Global type. Mirrors the {@code global-type} record of
 * {@code wit/core-engine.wit}.
 */
public final class GlobalType {

    private final ValType content;
    private final boolean mutable;

    public GlobalType(ValType content, boolean mutable) {
        this.content = content;
        this.mutable = mutable;
    }

    public ValType content() { return content; }
    public boolean mutable() { return mutable; }
}
