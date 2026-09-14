package run.tegmentum.wasmcm.endive;

/**
 * Core-Wasm value types. Direct mirror of the {@code val-type} variant in
 * {@code wit/core-engine.wit}. Kept as an enum because the WIT arm shape is
 * unit — no payloads.
 */
public enum ValType {
    I32,
    I64,
    F32,
    F64,
    V128,
    FUNCREF,
    EXTERNREF;

    /** Byte alignment (natural) per the dispatcher-frame v1 layout table. */
    public int alignBytes() {
        switch (this) {
            case I32:
            case F32:
                return 4;
            case I64:
            case F64:
            case FUNCREF:
            case EXTERNREF:
                return 8;
            case V128:
                return 16;
            default:
                throw new IllegalStateException(this.name());
        }
    }

    /** Byte size (natural) per the dispatcher-frame v1 layout table. */
    public int sizeBytes() {
        return alignBytes();
    }
}
