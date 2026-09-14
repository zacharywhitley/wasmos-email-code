package run.tegmentum.wasmcm.endive;

import java.util.Objects;

/**
 * A single import binding to apply at instantiation. Mirrors the
 * {@code extern-import} record of {@code wit/core-engine.wit}.
 */
public final class ExternImport {

    private final ImportKey key;
    private final ExternBinding binding;

    public ExternImport(ImportKey key, ExternBinding binding) {
        this.key = Objects.requireNonNull(key);
        this.binding = Objects.requireNonNull(binding);
    }

    public ImportKey key() { return key; }
    public ExternBinding binding() { return binding; }
}
