package run.tegmentum.wasmcm.endive;

import java.util.Optional;
import java.util.OptionalLong;

/**
 * Memory type. Mirrors the {@code memory-type} record of
 * {@code wit/core-engine.wit}.
 *
 * <p>On Endive {@code is64} is always {@code false} — Endive has no
 * {@code memory64} support today (see {@code docs/phase-0/05-endive-gaps.md}
 * §3).</p>
 */
public final class MemoryType {

    private final long minPages;
    private final OptionalLong maxPages;
    private final boolean shared;
    private final boolean is64;

    public MemoryType(long minPages, Optional<Long> maxPages, boolean shared, boolean is64) {
        this.minPages = minPages;
        this.maxPages = maxPages.map(OptionalLong::of).orElse(OptionalLong.empty());
        this.shared = shared;
        this.is64 = is64;
    }

    public long minPages() { return minPages; }
    public OptionalLong maxPages() { return maxPages; }
    public boolean shared() { return shared; }
    public boolean is64() { return is64; }
}
