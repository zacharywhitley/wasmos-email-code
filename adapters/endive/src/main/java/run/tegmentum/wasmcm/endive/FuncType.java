package run.tegmentum.wasmcm.endive;

import java.util.Collections;
import java.util.List;
import java.util.Objects;

/**
 * Function type (params + results). Mirrors the {@code func-type} record of
 * {@code wit/core-engine.wit}.
 */
public final class FuncType {

    private final List<ValType> params;
    private final List<ValType> results;

    public FuncType(List<ValType> params, List<ValType> results) {
        this.params = Collections.unmodifiableList(Objects.requireNonNull(params));
        this.results = Collections.unmodifiableList(Objects.requireNonNull(results));
    }

    public List<ValType> params() {
        return params;
    }

    public List<ValType> results() {
        return results;
    }

    @Override
    public boolean equals(Object o) {
        if (!(o instanceof FuncType)) {
            return false;
        }
        FuncType f = (FuncType) o;
        return params.equals(f.params) && results.equals(f.results);
    }

    @Override
    public int hashCode() {
        return Objects.hash(params, results);
    }

    @Override
    public String toString() {
        return "func" + params + " -> " + results;
    }
}
