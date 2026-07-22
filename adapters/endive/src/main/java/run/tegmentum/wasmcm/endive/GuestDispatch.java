package run.tegmentum.wasmcm.endive;

import java.util.List;
import java.util.Objects;
import run.endive.runtime.ExportFunction;
import run.endive.runtime.Instance;
import run.endive.runtime.Memory;

/**
 * Adapter-side companion for the {@code guest-dispatch} resource of
 * {@code wit/core-engine.wit}. Cached at
 * {@code guest-dispatch.constructor(dispatcherInstance, exportName)} and reused
 * for every function-import binding created after registration.
 *
 * <p>Contract for the guest side is defined in {@code docs/dispatcher-frame.md}
 * — three exports required: {@code wasmcm_alloc}, {@code wasmcm_free}, and
 * the dispatch export whose name is passed in through the constructor
 * (conventionally {@code wasmcm_dispatch}).</p>
 */
public final class GuestDispatch {

    /** The guest dispatcher instance. Must export a linear memory named {@code memory}. */
    private final Instance dispatcherInstance;

    /**
     * The dispatch export cached at construction time. Signature:
     * {@code (i64 callbackId, i32 argPtr) -> i32 resultPtr}.
     */
    private final ExportFunction dispatch;

    /** {@code wasmcm_alloc}: {@code (i32 size, i32 align) -> i32 ptr}. */
    private final ExportFunction alloc;

    /** {@code wasmcm_free}: {@code (i32 ptr, i32 size)}. */
    private final ExportFunction free;

    private final Memory memory;

    public GuestDispatch(Instance dispatcherInstance, String dispatchExportName) {
        this.dispatcherInstance = Objects.requireNonNull(dispatcherInstance);
        this.dispatch = dispatcherInstance.exports().function(Objects.requireNonNull(dispatchExportName));
        this.alloc = dispatcherInstance.exports().function("wasmcm_alloc");
        this.free = dispatcherInstance.exports().function("wasmcm_free");
        this.memory = dispatcherInstance.exports().memory("memory");
        if (this.memory == null) {
            throw new IllegalArgumentException(
                    "dispatcher instance must export a linear memory named \"memory\"");
        }
    }

    public Instance instance() { return dispatcherInstance; }
    public Memory memory() { return memory; }

    /**
     * Invoke the callback whose id was assigned at binding time. Marshals
     * {@code args} through {@link CanonicalDispatcherFrame} into guest memory,
     * calls the dispatcher export, then reads the result frame back.
     *
     * <p>Argument and result buffers are freed in LIFO order per the v1
     * dispatcher-frame contract.</p>
     */
    public Value[] invoke(long callbackId, FuncType sig, List<Value> args) {
        List<ValType> params = sig.params();
        List<ValType> results = sig.results();

        int argSize = CanonicalDispatcherFrame.frameSize(params);
        int argAlign = CanonicalDispatcherFrame.frameAlign(params);
        int argPtr = 0;
        if (argSize > 0) {
            argPtr = (int) alloc.apply(argSize, argAlign)[0];
            byte[] frame = CanonicalDispatcherFrame.writeFrame(params, args);
            memory.write(argPtr, frame);
        }

        long resultPtrRaw = dispatch.apply(callbackId, argPtr)[0];
        int resultPtr = (int) resultPtrRaw;

        Value[] out;
        if (results.isEmpty()) {
            out = new Value[0];
        } else {
            int resSize = CanonicalDispatcherFrame.frameSize(results);
            byte[] resFrame = memory.readBytes(resultPtr, resSize);
            out = CanonicalDispatcherFrame.readFrame(results, resFrame);
            free.apply(resultPtr, resSize);
        }
        if (argSize > 0) {
            free.apply(argPtr, argSize);
        }
        return out;
    }
}
