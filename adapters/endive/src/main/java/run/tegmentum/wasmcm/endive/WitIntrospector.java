package run.tegmentum.wasmcm.endive;

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.List;
import java.util.Objects;

/**
 * Runs the {@code wasmcm} CLI in {@code inspect --wit --format=json}
 * mode against a component and returns a parsed {@link WorldManifest}.
 *
 * <h2>Why shell-out (and not a build-time static file)</h2>
 *
 * <p>The whole point of introspection is to verify what will actually
 * be loaded — the bytes about to hit {@link WasmcmRuntimeGuestLoader}
 * — against a spec. A precomputed manifest file could drift from its
 * component without anything noticing until the failing call at
 * runtime. Shelling out to the CLI keeps the manifest in lock-step
 * with the wasm file, at the cost of a one-time process fork. Java
 * never links {@code wit-parser} directly (per the task's constraint),
 * so the Rust CLI is the sole owner of that dependency.</p>
 *
 * <p>Callers on a fresh checkout without the CLI available should
 * skip verification via {@link #wasmcmOnPath()} — the {@code wasmcm}
 * binary may not have been built yet.</p>
 *
 * <h2>Binary location</h2>
 *
 * <p>The CLI path is resolved in this order:
 * <ol>
 *   <li>{@code -Dwasmcm.cli.path=/abs/path/wasmcm} JVM system property.</li>
 *   <li>{@code WASMCM_CLI_PATH} environment variable.</li>
 *   <li>{@code wasmcm} on {@code PATH}.</li>
 *   <li>Well-known fallback paths under {@code ../../target/} relative
 *       to {@code adapters/endive/} — {@code target/release/wasmcm}
 *       then {@code target/debug/wasmcm}. Lets a bare {@code mvn
 *       test} after a {@code cargo build} succeed.</li>
 * </ol>
 */
public final class WitIntrospector {

    /** JVM system property that overrides CLI lookup. */
    public static final String SYSTEM_PROPERTY = "wasmcm.cli.path";
    /** Environment variable that overrides CLI lookup. */
    public static final String ENV_VAR = "WASMCM_CLI_PATH";

    /**
     * Fallback filesystem paths (relative to {@code adapters/endive/})
     * searched in order after {@code PATH}. Same convention as
     * {@link WasmcmRuntimeGuestLoader#locateGuestWasmOrNull()}.
     */
    private static final String[] FALLBACK_PATHS = new String[] {
            "../../target/release/wasmcm",
            "../../target/debug/wasmcm",
    };

    private static final ObjectMapper MAPPER = new ObjectMapper();

    private final Path cliPath;

    public WitIntrospector(Path cliPath) {
        this.cliPath = Objects.requireNonNull(cliPath, "cliPath");
    }

    /**
     * Locate the {@code wasmcm} binary per the search order documented
     * on the class. Returns {@code null} if nothing is found.
     */
    public static Path locateCli() {
        String prop = System.getProperty(SYSTEM_PROPERTY);
        if (prop != null && !prop.isEmpty() && Files.isExecutable(Paths.get(prop))) {
            return Paths.get(prop);
        }
        String env = System.getenv(ENV_VAR);
        if (env != null && !env.isEmpty() && Files.isExecutable(Paths.get(env))) {
            return Paths.get(env);
        }
        Path onPath = onPath("wasmcm");
        if (onPath != null) return onPath;
        for (String rel : FALLBACK_PATHS) {
            Path p = Paths.get(rel);
            if (Files.isExecutable(p)) return p.toAbsolutePath();
        }
        return null;
    }

    /**
     * Convenience for {@code Assumptions.assumeTrue}-style test
     * guards — returns {@code true} iff the CLI can be located.
     */
    public static boolean wasmcmOnPath() {
        return locateCli() != null;
    }

    private static Path onPath(String bin) {
        String path = System.getenv("PATH");
        if (path == null || path.isEmpty()) return null;
        for (String dir : path.split(File.pathSeparator)) {
            if (dir.isEmpty()) continue;
            Path candidate = Paths.get(dir, bin);
            if (Files.isExecutable(candidate)) return candidate;
        }
        return null;
    }

    /**
     * Invoke {@code wasmcm inspect --wit --format=json <componentPath>}
     * and return the parsed manifest.
     *
     * @throws IOException if the process fails to launch or its stdout
     *     isn't parseable JSON.
     * @throws WitIntrospectionException if the CLI exits non-zero.
     */
    public WorldManifest introspect(Path componentPath) throws IOException {
        Objects.requireNonNull(componentPath, "componentPath");
        ProcessBuilder pb = new ProcessBuilder(
                cliPath.toString(),
                "inspect",
                "--wit",
                "--format=json",
                componentPath.toString());
        pb.redirectErrorStream(false);
        Process proc = pb.start();
        byte[] stdout;
        byte[] stderr;
        try (InputStream out = proc.getInputStream();
             InputStream err = proc.getErrorStream()) {
            stdout = drain(out);
            stderr = drain(err);
        }
        int code;
        try {
            code = proc.waitFor();
        } catch (InterruptedException ie) {
            Thread.currentThread().interrupt();
            throw new IOException("interrupted while awaiting wasmcm inspect", ie);
        }
        if (code != 0) {
            throw new WitIntrospectionException(
                    "wasmcm inspect --wit --format=json exited " + code
                            + " for " + componentPath + "\nstderr: "
                            + new String(stderr, java.nio.charset.StandardCharsets.UTF_8));
        }
        return parseJson(stdout);
    }

    /**
     * Parse a raw WIT source string via the {@code wasmcm wit-to-json
     * --input=stdin} subcommand and return the resulting manifest.
     *
     * <p>This is the raw-WIT-string sibling of the DTO constructor —
     * lets callers express an expected-world spec directly as WIT
     * text and hand it to
     * {@link WasmcmRuntimeGuestLoader#introspectAndVerify(Path, String)}
     * without first building a {@link WorldManifest} by hand.</p>
     *
     * <h3>Self-contained WIT only</h3>
     *
     * <p>The stdin form does not touch the filesystem, so any
     * {@code use} clause pulling from a sibling package will fail
     * during parse (surfaced as a
     * {@link WitIntrospectionException}). If you need transitive
     * {@code use} resolution, write the WIT to a file under a
     * directory that also has the appropriate {@code deps/} tree and
     * use the on-disk {@code wasmcm validate --against &lt;path&gt;}
     * flow instead — the exact same limitation applies to the CLI's
     * {@code --input=stdin} vs {@code --input=&lt;path&gt;} split.</p>
     *
     * @param witSource self-contained WIT text; must declare exactly
     *     one world (or the caller must otherwise ensure the CLI's
     *     {@code select_world} picks one unambiguously).
     * @throws WitIntrospectionException if the CLI exits non-zero
     *     (parse failure, multiple worlds, etc.).
     * @throws IOException if the CLI cannot be located or launched.
     */
    public WorldManifest fromWitSource(String witSource) throws IOException {
        Objects.requireNonNull(witSource, "witSource");
        ProcessBuilder pb = new ProcessBuilder(
                cliPath.toString(),
                "wit-to-json",
                "--input=stdin");
        pb.redirectErrorStream(false);
        Process proc = pb.start();
        try (OutputStream stdin = proc.getOutputStream()) {
            stdin.write(witSource.getBytes(StandardCharsets.UTF_8));
        }
        byte[] stdout;
        byte[] stderr;
        try (InputStream out = proc.getInputStream();
             InputStream err = proc.getErrorStream()) {
            stdout = drain(out);
            stderr = drain(err);
        }
        int code;
        try {
            code = proc.waitFor();
        } catch (InterruptedException ie) {
            Thread.currentThread().interrupt();
            throw new IOException("interrupted while awaiting wasmcm wit-to-json", ie);
        }
        if (code != 0) {
            throw new WitIntrospectionException(
                    "wasmcm wit-to-json --input=stdin exited " + code
                            + "\nstderr: "
                            + new String(stderr, StandardCharsets.UTF_8));
        }
        return parseJson(stdout);
    }

    /**
     * Convenience static — locate the CLI, then delegate to
     * {@link #fromWitSource(String)}. Throws
     * {@link WitIntrospectionException} if the CLI cannot be found
     * on {@code PATH} / via the documented overrides.
     */
    public static WorldManifest fromWitSource(String witSource, Path cliPath)
            throws IOException {
        Objects.requireNonNull(cliPath, "cliPath");
        return new WitIntrospector(cliPath).fromWitSource(witSource);
    }

    /**
     * Parse a raw JSON manifest byte string into a {@link WorldManifest}.
     * Exposed for tests that want to feed synthetic JSON without
     * shelling out.
     */
    public static WorldManifest parseJson(byte[] jsonBytes) throws IOException {
        JsonNode root = MAPPER.readTree(jsonBytes);
        String world = textOrEmpty(root, "world");
        String pkg = textOrEmpty(root, "package");
        List<WorldManifest.Extern> imports = parseExternArray(root.get("imports"));
        List<WorldManifest.Extern> exports = parseExternArray(root.get("exports"));
        return new WorldManifest(world, pkg, imports, exports);
    }

    private static List<WorldManifest.Extern> parseExternArray(JsonNode node) {
        List<WorldManifest.Extern> out = new ArrayList<>();
        if (node == null || !node.isArray()) return out;
        for (JsonNode entry : node) {
            String name = textOrEmpty(entry, "name");
            String kind = textOrEmpty(entry, "kind");
            String sig = textOrEmpty(entry, "signature");
            out.add(new WorldManifest.Extern(name, kind, sig));
        }
        return out;
    }

    private static String textOrEmpty(JsonNode parent, String field) {
        if (parent == null) return "";
        JsonNode f = parent.get(field);
        return (f == null || f.isNull()) ? "" : f.asText("");
    }

    private static byte[] drain(InputStream in) throws IOException {
        ByteArrayOutputStream buf = new ByteArrayOutputStream();
        byte[] chunk = new byte[8192];
        int n;
        while ((n = in.read(chunk)) > 0) {
            buf.write(chunk, 0, n);
        }
        return buf.toByteArray();
    }

    /** Distinct exception class so tests can pattern-match on it. */
    public static final class WitIntrospectionException extends IOException {
        private static final long serialVersionUID = 1L;
        public WitIntrospectionException(String message) { super(message); }
    }
}
