package run.tegmentum.wasmcm.endive;

import java.util.OptionalInt;

/**
 * Table type. Mirrors the {@code table-type} record of
 * {@code wit/core-engine.wit}.
 */
public final class TableType {

    private final ValType element;
    private final int min;
    private final OptionalInt max;

    public TableType(ValType element, int min, OptionalInt max) {
        this.element = element;
        this.min = min;
        this.max = max;
    }

    public ValType element() { return element; }
    public int min() { return min; }
    public OptionalInt max() { return max; }
}
