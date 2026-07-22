package run.tegmentum.wasmcm.endive;

/**
 * Engine capability record. Mirrors the {@code engine-capabilities} record of
 * {@code wit/core-engine.wit}.
 *
 * <p>Values reflect what unmodified Endive supports today. Updated whenever
 * the adapter is retargeted at a new Endive version.</p>
 */
public final class EngineCapabilities {

    public final boolean multiValue;
    public final boolean referenceTypes;
    public final boolean bulkMemory;
    public final boolean multiMemory;
    public final boolean memory64;
    public final boolean functionReferences;
    public final boolean gc;
    public final boolean exceptions;
    public final boolean threads;
    public final boolean simd;
    public final boolean tailCall;

    public EngineCapabilities(
            boolean multiValue,
            boolean referenceTypes,
            boolean bulkMemory,
            boolean multiMemory,
            boolean memory64,
            boolean functionReferences,
            boolean gc,
            boolean exceptions,
            boolean threads,
            boolean simd,
            boolean tailCall) {
        this.multiValue = multiValue;
        this.referenceTypes = referenceTypes;
        this.bulkMemory = bulkMemory;
        this.multiMemory = multiMemory;
        this.memory64 = memory64;
        this.functionReferences = functionReferences;
        this.gc = gc;
        this.exceptions = exceptions;
        this.threads = threads;
        this.simd = simd;
        this.tailCall = tailCall;
    }

    /** Capability snapshot for Endive 1.0.1. */
    public static EngineCapabilities endive_1_0_1() {
        return new EngineCapabilities(
                /* multiValue         */ true,
                /* referenceTypes     */ true,
                /* bulkMemory         */ true,
                /* multiMemory        */ true,
                /* memory64           */ false,
                /* functionReferences */ true,
                /* gc                 */ true,
                /* exceptions         */ true,
                /* threads            */ true,
                /* simd               */ true,
                /* tailCall           */ true);
    }
}
