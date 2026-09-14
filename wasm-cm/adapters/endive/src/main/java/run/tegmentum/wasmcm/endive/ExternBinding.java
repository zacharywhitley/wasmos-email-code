package run.tegmentum.wasmcm.endive;

import java.util.Objects;

/**
 * External import binding. Mirrors the {@code extern-binding} variant of
 * {@code wit/core-engine.wit}. The {@code func} arm carries a
 * {@link FuncBinding} (dispatcher-callback pattern); the {@code coreFunc}
 * arm carries a raw {@link FuncHandle} referencing an already-registered
 * core-engine function (used by the runtime for cross-instance wiring and
 * the canon-lower &rArr; HostCallback bridge, Wall 8); the memory/table/
 * global arms carry borrowed handles into the adapter's handle store.
 */
public final class ExternBinding {

    public enum Kind { FUNC, CORE_FUNC, MEMORY, TABLE, GLOBAL }

    private final Kind kind;
    private final FuncBinding func;
    private final FuncHandle coreFunc;
    private final MemoryHandle memory;
    private final TableHandle table;
    private final GlobalHandle global;

    private ExternBinding(
            Kind kind,
            FuncBinding func,
            FuncHandle coreFunc,
            MemoryHandle memory,
            TableHandle table,
            GlobalHandle global) {
        this.kind = kind;
        this.func = func;
        this.coreFunc = coreFunc;
        this.memory = memory;
        this.table = table;
        this.global = global;
    }

    public Kind kind() { return kind; }
    public FuncBinding func() { return func; }
    public FuncHandle coreFunc() { return coreFunc; }
    public MemoryHandle memory() { return memory; }
    public TableHandle table() { return table; }
    public GlobalHandle global() { return global; }

    public static ExternBinding func(FuncBinding fb) {
        return new ExternBinding(Kind.FUNC, Objects.requireNonNull(fb), null, null, null, null);
    }

    /**
     * Bind an import directly to a previously-registered core-engine
     * function handle. Used when the runtime hands the adapter a
     * {@link FuncHandle} that was synthesised via
     * {@link HostEngine#createHostFunc} — the adapter must be able to
     * plug that handle into another instance as an import without going
     * through the dispatcher-callback pattern (Wall 8).
     */
    public static ExternBinding coreFunc(FuncHandle f) {
        return new ExternBinding(Kind.CORE_FUNC, null, Objects.requireNonNull(f), null, null, null);
    }

    public static ExternBinding memory(MemoryHandle m) {
        return new ExternBinding(Kind.MEMORY, null, null, Objects.requireNonNull(m), null, null);
    }

    public static ExternBinding table(TableHandle t) {
        return new ExternBinding(Kind.TABLE, null, null, null, Objects.requireNonNull(t), null);
    }

    public static ExternBinding global(GlobalHandle g) {
        return new ExternBinding(Kind.GLOBAL, null, null, null, null, Objects.requireNonNull(g));
    }
}
