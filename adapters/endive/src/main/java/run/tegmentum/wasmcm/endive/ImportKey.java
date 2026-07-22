package run.tegmentum.wasmcm.endive;

import java.util.Objects;

/**
 * Import key (module + name). Mirrors the {@code import-key} record of
 * {@code wit/core-engine.wit}.
 */
public final class ImportKey {

    private final String module;
    private final String name;

    public ImportKey(String module, String name) {
        this.module = Objects.requireNonNull(module);
        this.name = Objects.requireNonNull(name);
    }

    public String module() { return module; }
    public String name() { return name; }

    @Override
    public boolean equals(Object o) {
        if (!(o instanceof ImportKey)) {
            return false;
        }
        ImportKey k = (ImportKey) o;
        return module.equals(k.module) && name.equals(k.name);
    }

    @Override
    public int hashCode() {
        return Objects.hash(module, name);
    }

    @Override
    public String toString() {
        return module + "." + name;
    }
}
