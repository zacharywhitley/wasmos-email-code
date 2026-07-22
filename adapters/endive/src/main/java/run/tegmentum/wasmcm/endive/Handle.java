package run.tegmentum.wasmcm.endive;

import java.util.Objects;

/**
 * Generation-checked handle. Mirrors the Rust {@code Handle<K>} newtype pattern
 * used by the portable core-engine crates (see ADR-002 §Handle discipline).
 *
 * <p>Handles are opaque tokens the guest side of WasmCM uses to reference
 * host-side objects. The pair {@code (index, generation)} allows the adapter
 * to detect use-after-free without exposing raw pointers.</p>
 *
 * <p>Values are immutable and value-typed for equality — but the objects behind
 * the handle live in an internal store owned by {@link WasmcmEndiveAdapter}.</p>
 *
 * @param <K> phantom-type marker; not used at runtime, but keeps the various
 *            handle kinds from being accidentally interchanged in signatures.
 */
public final class Handle<K> {

    private final int index;
    private final int generation;

    Handle(int index, int generation) {
        this.index = index;
        this.generation = generation;
    }

    public int index() {
        return index;
    }

    public int generation() {
        return generation;
    }

    @Override
    public boolean equals(Object o) {
        if (!(o instanceof Handle)) {
            return false;
        }
        Handle<?> that = (Handle<?>) o;
        return index == that.index && generation == that.generation;
    }

    @Override
    public int hashCode() {
        return Objects.hash(index, generation);
    }

    @Override
    public String toString() {
        return "Handle(" + index + "@" + generation + ")";
    }
}
