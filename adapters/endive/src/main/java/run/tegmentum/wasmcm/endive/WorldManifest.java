package run.tegmentum.wasmcm.endive;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Objects;

/**
 * Java-side mirror of the JSON manifest emitted by
 * {@code wasmcm inspect --wit --format=json}. See
 * {@code crates/wasmcm-cli/src/wit.rs::print_wit_json} for the
 * authoritative schema.
 *
 * <p>Shape:
 * <pre>
 * {
 *   "world":   "clocks",
 *   "package": "root:component",
 *   "imports": [{"name": "wasi:io/poll@0.2.3", "kind": "instance", "signature": "..."}, ...],
 *   "exports": [...]
 * }
 * </pre>
 *
 * <p>The DTO is immutable-ish (fields are {@code final}, list views
 * are unmodifiable) so instances can be shared across threads and used
 * as expected-world specifications passed into
 * {@link WasmcmRuntimeGuestLoader#introspectAndVerify}.</p>
 */
public final class WorldManifest {

    /**
     * Single row of the {@code imports} / {@code exports} array — one
     * top-level extern from the component's declared world.
     */
    public static final class Extern {
        private final String name;
        private final String kind;
        private final String signature;

        public Extern(String name, String kind, String signature) {
            this.name = Objects.requireNonNull(name, "name");
            this.kind = Objects.requireNonNull(kind, "kind");
            this.signature = signature == null ? "" : signature;
        }

        public String name() { return name; }
        public String kind() { return kind; }
        public String signature() { return signature; }

        @Override
        public boolean equals(Object o) {
            if (this == o) return true;
            if (!(o instanceof Extern)) return false;
            Extern other = (Extern) o;
            return name.equals(other.name)
                    && kind.equals(other.kind)
                    && signature.equals(other.signature);
        }

        @Override
        public int hashCode() { return Objects.hash(name, kind, signature); }

        @Override
        public String toString() {
            return "Extern{name=" + name + ", kind=" + kind
                    + ", signature=" + signature + '}';
        }
    }

    private final String world;
    private final String packageName;
    private final List<Extern> imports;
    private final List<Extern> exports;

    public WorldManifest(String world, String packageName,
                         List<Extern> imports, List<Extern> exports) {
        this.world = Objects.requireNonNull(world, "world");
        this.packageName = Objects.requireNonNull(packageName, "packageName");
        this.imports = Collections.unmodifiableList(new ArrayList<>(
                Objects.requireNonNull(imports, "imports")));
        this.exports = Collections.unmodifiableList(new ArrayList<>(
                Objects.requireNonNull(exports, "exports")));
    }

    public String world() { return world; }
    public String packageName() { return packageName; }
    public List<Extern> imports() { return imports; }
    public List<Extern> exports() { return exports; }

    /**
     * Convenience factory for the common case where the caller only
     * cares about the *set of names* that must appear as imports and
     * exports — signatures and kinds are left unconstrained (they
     * become {@code "*"} sentinels ignored by
     * {@link #structurallyMatches}).
     */
    public static WorldManifest fromExpectedNames(String world,
                                                  List<String> importNames,
                                                  List<String> exportNames) {
        List<Extern> imps = new ArrayList<>(importNames.size());
        for (String n : importNames) imps.add(new Extern(n, "*", "*"));
        List<Extern> exps = new ArrayList<>(exportNames.size());
        for (String n : exportNames) exps.add(new Extern(n, "*", "*"));
        return new WorldManifest(world, "*", imps, exps);
    }

    /**
     * Compare {@code this} (the actual manifest read out of the wasm)
     * against {@code expected} — a spec the host wants the component
     * to satisfy.
     *
     * <p>A structural match means every extern named in {@code expected}
     * is present in {@code this} with a matching kind and (if the
     * expected signature isn't the {@code "*"} wildcard) matching
     * signature. Extras on the actual side are permitted — components
     * commonly declare a superset (e.g. debug diagnostics) the host
     * doesn't care about.</p>
     *
     * <p>{@code world} / {@code package} are not compared: the world
     * name in the manifest is derived from the file name, not from
     * anything intrinsic to the component, so it would be a false
     * discriminator.</p>
     */
    public boolean structurallyMatches(WorldManifest expected) {
        return containsAll(imports, expected.imports)
                && containsAll(exports, expected.exports);
    }

    private static boolean containsAll(List<Extern> actual, List<Extern> expected) {
        for (Extern e : expected) {
            boolean found = false;
            for (Extern a : actual) {
                if (!a.name.equals(e.name)) continue;
                if (!"*".equals(e.kind) && !a.kind.equals(e.kind)) continue;
                if (!"*".equals(e.signature) && !a.signature.equals(e.signature)) {
                    continue;
                }
                found = true;
                break;
            }
            if (!found) return false;
        }
        return true;
    }

    @Override
    public String toString() {
        return "WorldManifest{world=" + world + ", package=" + packageName
                + ", imports=" + imports + ", exports=" + exports + '}';
    }
}
