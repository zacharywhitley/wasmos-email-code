package run.tegmentum.wasmcm.endive;

import java.util.Objects;

/**
 * Function-import binding. Mirrors the {@code func-binding} record of
 * {@code wit/core-engine.wit}.
 *
 * <p>The {@code callbackId} is opaque to the host — assigned by the guest CM
 * runtime before instantiation, and re-emitted verbatim into the dispatcher's
 * first argument at call time.</p>
 */
public final class FuncBinding {

    private final FuncType type;
    private final long callbackId;

    public FuncBinding(FuncType type, long callbackId) {
        this.type = Objects.requireNonNull(type);
        this.callbackId = callbackId;
    }

    public FuncType type() { return type; }
    public long callbackId() { return callbackId; }
}
