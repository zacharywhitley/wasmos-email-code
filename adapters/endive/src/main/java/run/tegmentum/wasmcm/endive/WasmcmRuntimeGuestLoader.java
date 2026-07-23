package run.tegmentum.wasmcm.endive;

import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import run.endive.runtime.ExportFunction;
import run.endive.runtime.ImportFunction;
import run.endive.runtime.ImportValues;
import run.endive.runtime.Instance;
import run.endive.runtime.Memory;
import run.endive.runtime.WasmFunctionHandle;
import run.endive.wasm.Parser;
import run.endive.wasm.WasmEngineException;
import run.endive.wasm.WasmModule;
import run.endive.wasm.types.FunctionImport;
import run.endive.wasm.types.FunctionType;
import run.endive.wasm.types.Import;
import run.endive.wasm.types.ImportSection;
import run.endive.wasm.types.TypeSection;

/**
 * Loads and drives {@code wasmcm_runtime_guest.wasm} — the portable Rust CM
 * runtime cross-compiled to {@code wasm32-unknown-unknown} — on top of Endive,
 * with a {@link WasmcmEndiveAdapter} wired in as the {@code env} module
 * import satisfier.
 *
 * <p>This is the M11 "small Java host that loads the blob into an Endive
 * Instance with the adapter registered as its dispatcher" bridge that closes
 * the M8 exit criterion in practice — a real Component Model component runs
 * through unmodified Endive by shipping the CM semantics *inside* the guest
 * blob.</p>
 *
 * <h2>Wire contract</h2>
 *
 * <p>Import / export ABI is the one documented under
 * {@code docs/engine-onboarding.md}; concretely the guest calls back through
 * {@code env.host_*} for every core-engine primitive, and exposes
 * {@code wasmcm_*} exports the host drives with {@link #parseComponent},
 * {@link #instantiate}, and {@link #callExport}. Handles cross the wire as
 * {@code u64 = (generation << 32) | slot} — the same encoding
 * {@code wasmcm_host_api::Handle::to_raw} produces on the Rust side.</p>
 *
 * <h2>Import coverage</h2>
 *
 * <p>The release-mode guest blob only imports the ~7 primitives that are
 * reachable from the scalar-component happy path
 * ({@code host_compile, host_instantiate, host_instance_export_func,
 * host_instance_export_memory, host_call, host_memory_read,
 * host_memory_write}); the linker dead-code-strips the rest. This loader
 * walks the guest module's import section at construction time and wires
 * whatever primitives the blob actually asks for, so a future release built
 * with additional call sites (aggregate marshalling, resource release, ...)
 * lights up automatically without a code change here provided a handler is
 * registered.</p>
 *
 * <h2>Error protocol</h2>
 *
 * <p>Fallible imports carry a 16-byte {@code out_err_ptr} scratch slot laid
 * out {@code u32 tag | u32 payload_len | u32 payload_ptr | u32 trap_subtag}.
 * The guest zeroes the slot before every call, so on success the loader is
 * free to leave it untouched. On failure the loader writes the tag (see
 * {@code wasmcm_runtime_guest::host_imports::HOST_ERR_*}); the payload
 * pointer is left zero because writing it would require a re-entrant
 * {@code wasmcm_alloc} call and no code path here surfaces a message the
 * guest currently uses beyond diagnostics.</p>
 */
public final class WasmcmRuntimeGuestLoader {

    /**
     * System property overriding the guest {@code .wasm} location. Set this
     * when running from an IDE without the Maven test resource in place.
     */
    public static final String SYSTEM_PROPERTY = "wasmcm.runtime.guest.wasm";

    /** Classpath resource searched when the system property is unset. */
    public static final String CLASSPATH_RESOURCE = "wasmcm_runtime_guest.wasm";

    /**
     * Fallback filesystem paths (relative to {@code adapters/endive/}) tried
     * in order after the classpath resource. Lets a bare {@code mvn test}
     * find the blob a fresh {@code cargo build} just produced.
     */
    private static final String[] FALLBACK_PATHS = new String[] {
            "../../target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm",
            "target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm",
    };

    // Error-slot layout constants — mirror wasmcm_runtime_guest::host_engine::ERR_OUT_LEN.
    private static final int HOST_OK = 0;
    private static final int HOST_ERR_MALFORMED = 1;
    private static final int HOST_ERR_INVALID = 2;
    private static final int HOST_ERR_UNLINKABLE = 3;
    private static final int HOST_ERR_UNINSTANTIABLE = 4;
    private static final int HOST_ERR_COMPILE = 5;
    private static final int HOST_ERR_TRAP = 6;
    private static final int HOST_ERR_UNSUPPORTED = 7;
    private static final int HOST_ERR_INVALID_HANDLE = 8;
    private static final int HOST_ERR_IO = 9;

    private final WasmcmEndiveAdapter adapter;
    private final Instance guest;
    private final Memory memory;
    private final ExportFunction wasmcmAlloc;
    private final ExportFunction wasmcmFree;
    private final ExportFunction wasmcmParseV2;
    private final ExportFunction wasmcmInstantiateV2;
    private final ExportFunction wasmcmInstantiateWithImportsV2;
    private final ExportFunction wasmcmCallExportV2;
    private final ExportFunction wasmcmRegisterHostProvider;

    /**
     * Wall 3: host-callback dispatcher table keyed by the same opaque
     * {@code provider_handle} the guest received from
     * {@link #registerHostProvider}. Populated post-construction via
     * {@link #registerHostCallback}; consulted from the
     * {@code env.wasmcm_host_call} import handler when the guest's
     * closure trampolines through it.
     *
     * <p>A missing entry (or a null dispatcher on a handle that never
     * saw a matching {@code registerHostCallback} call) surfaces to
     * the guest as {@code HOST_ERR_INVALID_HANDLE} — the runtime's
     * per-callback closure then produces a
     * {@code RuntimeError::Engine(Error::Io(...))} the caller of
     * {@code callExport} sees verbatim.</p>
     */
    private final Map<Long, HostCallbackDispatcher> hostCallbacks = new HashMap<>();

    // Handle-decoding tables (raw u64 <-> typed Java handle). Populated on every
    // adapter round-trip so a stale guest handle surfaces as InvalidHandle.
    private final Map<Long, ModuleHandle> modulesByRaw = new HashMap<>();
    private final Map<Long, InstanceHandle> instancesByRaw = new HashMap<>();
    private final Map<Long, FuncHandle> funcsByRaw = new HashMap<>();
    private final Map<Long, MemoryHandle> memoriesByRaw = new HashMap<>();

    public WasmcmRuntimeGuestLoader(byte[] guestBytes) {
        this(guestBytes, new WasmcmEndiveAdapter());
    }

    public WasmcmRuntimeGuestLoader(byte[] guestBytes, WasmcmEndiveAdapter adapter) {
        this.adapter = adapter;
        WasmModule module = Parser.parse(guestBytes);

        ImportValues.Builder ivb = ImportValues.builder();
        Map<String, WasmFunctionHandle> handlers = buildImportHandlers();
        ImportSection imports = module.importSection();
        TypeSection types = module.typeSection();
        for (int i = 0; i < imports.importCount(); i++) {
            Import imp = imports.getImport(i);
            if (!"env".equals(imp.module())) {
                continue;
            }
            if (!(imp instanceof FunctionImport)) {
                continue;
            }
            FunctionImport fi = (FunctionImport) imp;
            FunctionType ft = types.getType(fi.typeIndex());
            WasmFunctionHandle handler = handlers.get(fi.name());
            if (handler == null) {
                // Provide a trap-on-call stub so the module still links.
                handler = trapUnimplemented(fi.name());
            }
            ivb.addFunction(new ImportFunction("env", fi.name(), ft, handler));
        }

        this.guest = Instance.builder(module).withImportValues(ivb.build()).build();
        this.memory = guest.exports().memory("memory");
        this.wasmcmAlloc = guest.exports().function("wasmcm_alloc");
        this.wasmcmFree = guest.exports().function("wasmcm_free");
        this.wasmcmParseV2 = guest.exports().function("wasmcm_parse_v2");
        this.wasmcmInstantiateV2 = guest.exports().function("wasmcm_instantiate_v2");
        this.wasmcmInstantiateWithImportsV2 =
                guest.exports().function("wasmcm_instantiate_with_imports_v2");
        this.wasmcmCallExportV2 = guest.exports().function("wasmcm_call_export_v2");
        this.wasmcmRegisterHostProvider =
                guest.exports().function("wasmcm_register_host_provider");
    }

    // ---------------------------------------------------------------------
    // Public Java driver API.
    // ---------------------------------------------------------------------

    /**
     * Copy {@code componentBytes} into guest memory and drive
     * {@code wasmcm_parse_v2}. Returns the guest-side component handle
     * (non-zero on success).
     */
    public long parseComponent(byte[] componentBytes) {
        int bytesPtr = alloc(componentBytes.length, 1);
        try {
            memory.write(bytesPtr, componentBytes);
            int errPtr = alloc(16, 4);
            try {
                zero(errPtr, 16);
                long[] r = wasmcmParseV2.apply(
                        (long) bytesPtr, (long) componentBytes.length, (long) errPtr);
                checkGuestErr(errPtr, "wasmcm_parse_v2");
                return r[0] & 0xFFFFFFFFL;
            } finally {
                free(errPtr, 16);
            }
        } finally {
            free(bytesPtr, componentBytes.length);
        }
    }

    /** Drive {@code wasmcm_instantiate_v2} on a previously parsed component. */
    public long instantiate(long componentHandle) {
        int errPtr = alloc(16, 4);
        try {
            zero(errPtr, 16);
            long[] r = wasmcmInstantiateV2.apply(componentHandle, (long) errPtr);
            checkGuestErr(errPtr, "wasmcm_instantiate_v2");
            return r[0] & 0xFFFFFFFFL;
        } finally {
            free(errPtr, 16);
        }
    }

    /**
     * Register a host provider with the guest.
     *
     * <p>A host provider is the caller-supplied satisfier for a
     * component-level import interface (e.g.
     * {@code wasip2:host/primitives@0.1.0}). The guest records the
     * interface name and the number of function slots the provider
     * exposes, and returns an opaque handle the caller passes back in
     * {@link #instantiateWithImports}'s import map.</p>
     *
     * <p>At this milestone the guest only records the intent — Wall 2
     * on the Rust side (an {@code ImportedInstance::HostCallback}
     * variant on {@code wasmcm-runtime}) is what teaches the runtime
     * to route a canon-lower against such an import through a
     * host-callback dispatcher. Until Wall 2 lands, a component with
     * real component-level imports still surfaces as
     * {@code UnsatisfiedImport} from {@link #instantiateWithImports}.</p>
     *
     * @param interfaceName the wire-level interface id the provider
     *     satisfies (matched by name at component bind time).
     * @param numFuncs the number of function slots the provider
     *     exposes. Wall 2 will bounds-check the func-idx dispatched
     *     through the callback against this cap.
     * @return a non-zero opaque handle to pass in later import maps.
     */
    public long registerHostProvider(String interfaceName, int numFuncs) {
        byte[] nameBytes = interfaceName.getBytes(java.nio.charset.StandardCharsets.UTF_8);
        int namePtr = alloc(nameBytes.length, 1);
        try {
            memory.write(namePtr, nameBytes);
            int errPtr = alloc(16, 4);
            try {
                zero(errPtr, 16);
                long[] r = wasmcmRegisterHostProvider.apply(
                        (long) namePtr,
                        (long) nameBytes.length,
                        (long) numFuncs,
                        (long) errPtr);
                checkGuestErr(errPtr, "wasmcm_register_host_provider");
                return r[0] & 0xFFFFFFFFL;
            } finally {
                free(errPtr, 16);
            }
        } finally {
            free(namePtr, nameBytes.length);
        }
    }

    /**
     * Drive {@code wasmcm_instantiate_with_imports_v2} — the imports-aware
     * counterpart to {@link #instantiate(long)}.
     *
     * <p>{@code importsByInterfaceName} maps each component-level import's
     * wire name (e.g. {@code wasip2:host/primitives@0.1.0}) to the
     * opaque provider handle a prior {@link #registerHostProvider} call
     * returned. Passing an empty map is exactly equivalent to
     * {@link #instantiate(long)}.</p>
     *
     * <p>Wire encoding of the imports frame is the one documented on
     * the guest export: {@code [u32 count]{u32 name_ptr, u32 name_len,
     * u32 provider_handle}*}. This Java side allocates the name
     * buffers on the guest's dispatch scratch via {@code wasmcm_alloc},
     * writes the UTF-8 bytes, then hands the guest a length-prefixed
     * frame pointing at them.</p>
     *
     * @throws IllegalStateException if the guest surfaces an error
     *     (invalid handle, unknown provider, unsatisfied import, ...)
     *     via its {@code out_err_ptr} slot.
     */
    public long instantiateWithImports(
            long componentHandle,
            Map<String, Long> importsByInterfaceName) {
        int count = importsByInterfaceName.size();
        if (count == 0) {
            return instantiate(componentHandle);
        }
        // Allocate the name buffers first so we can capture their
        // pointers into the frame. Track them for LIFO free below.
        List<int[]> namesAllocated = new ArrayList<>(count);
        // Frame layout: u32 count | (u32 name_ptr, u32 name_len, u32 provider_handle) * count.
        int frameLen = 4 + 12 * count;
        int framePtr = alloc(frameLen, 4);
        try {
            memory.writeI32(framePtr, count);
            int rowBase = framePtr + 4;
            int i = 0;
            for (Map.Entry<String, Long> e : importsByInterfaceName.entrySet()) {
                byte[] nb = e.getKey().getBytes(java.nio.charset.StandardCharsets.UTF_8);
                int np = alloc(nb.length, 1);
                memory.write(np, nb);
                namesAllocated.add(new int[] { np, nb.length });
                memory.writeI32(rowBase + i * 12, np);
                memory.writeI32(rowBase + i * 12 + 4, nb.length);
                memory.writeI32(rowBase + i * 12 + 8, (int) (e.getValue() & 0xFFFFFFFFL));
                i++;
            }
            int errPtr = alloc(16, 4);
            try {
                zero(errPtr, 16);
                long[] r = wasmcmInstantiateWithImportsV2.apply(
                        componentHandle,
                        (long) framePtr,
                        (long) frameLen,
                        (long) errPtr);
                checkGuestErr(errPtr, "wasmcm_instantiate_with_imports_v2");
                return r[0] & 0xFFFFFFFFL;
            } finally {
                free(errPtr, 16);
            }
        } finally {
            // LIFO: names freed in reverse order of allocation.
            for (int j = namesAllocated.size() - 1; j >= 0; j--) {
                int[] np = namesAllocated.get(j);
                free(np[0], np[1]);
            }
            free(framePtr, frameLen);
        }
    }

    /**
     * Drive {@code wasmcm_call_export_v2}. {@code argFrame} is the codec
     * frame layout documented in {@code wasmcm_runtime_guest::codec}
     * ({@code [u32 total_bytes][u32 count][value*]}); pass an empty array
     * for zero-arg calls. Returns the returned frame or an empty array
     * when the export has no results.
     */
    public byte[] callExport(long instanceHandle, String name, byte[] argFrame) {
        byte[] nameBytes = name.getBytes(java.nio.charset.StandardCharsets.UTF_8);
        int namePtr = alloc(nameBytes.length, 1);
        try {
            memory.write(namePtr, nameBytes);
            int argsPtr = argFrame.length == 0 ? 0 : alloc(argFrame.length, 4);
            try {
                if (argFrame.length > 0) {
                    memory.write(argsPtr, argFrame);
                }
                int errPtr = alloc(16, 4);
                try {
                    zero(errPtr, 16);
                    long[] r = wasmcmCallExportV2.apply(
                            instanceHandle,
                            (long) namePtr,
                            (long) nameBytes.length,
                            (long) argsPtr,
                            (long) argFrame.length,
                            (long) errPtr);
                    checkGuestErr(errPtr, "wasmcm_call_export_v2");
                    int resultPtr = (int) (r[0] & 0xFFFFFFFFL);
                    if (resultPtr == 0) {
                        return new byte[0];
                    }
                    // Frame layout: first u32 is total_bytes_including_header.
                    int totalBytes = memory.readInt(resultPtr);
                    return memory.readBytes(resultPtr, totalBytes);
                } finally {
                    free(errPtr, 16);
                }
            } finally {
                if (argsPtr != 0) {
                    free(argsPtr, argFrame.length);
                }
            }
        } finally {
            free(namePtr, nameBytes.length);
        }
    }

    /**
     * Wall 3: register a Java-side dispatcher for a previously-
     * registered host provider handle.
     *
     * <p>The dispatcher is invoked whenever the guest reaches
     * {@code env.wasmcm_host_call} with a matching {@code
     * provider_handle} — which happens when a component-level import
     * satisfied via {@code ImportedInstance::HostCallback} triggers a
     * call from inside the guest runtime (see
     * {@link HostCallbackDispatcher} for the deferred dispatch
     * chain).</p>
     *
     * <p>Registering under a handle that {@link #registerHostProvider}
     * did not return is legal — the guest simply never triggers a
     * call for a handle no {@code instantiateWithImports} pointed at
     * — but a subsequent call with an unknown handle would still
     * surface as {@code HOST_ERR_INVALID_HANDLE}. Multiple
     * registrations under the same handle keep only the last one
     * (per {@link HashMap#put} semantics); pass {@code null} to
     * unregister.</p>
     *
     * @param providerHandle the opaque handle a prior
     *     {@link #registerHostProvider} returned.
     * @param dispatch the Java-side fulfillment closure; {@code null}
     *     unregisters.
     */
    public void registerHostCallback(long providerHandle, HostCallbackDispatcher dispatch) {
        if (dispatch == null) {
            hostCallbacks.remove(providerHandle);
        } else {
            hostCallbacks.put(providerHandle, dispatch);
        }
    }

    public WasmcmEndiveAdapter adapter() { return adapter; }

    public Instance guest() { return guest; }

    /**
     * Run the {@code wasmcm} CLI against {@code componentPath} to
     * obtain its declared-world manifest, then verify structural
     * compatibility with {@code expected} before returning. Intended
     * to be called by hosts as a pre-flight check before feeding
     * bytes into {@link #parseComponent}.
     *
     * <p>The check is directional — extras in the actual manifest are
     * tolerated (components commonly declare a superset the host
     * doesn't care about); everything named in {@code expected}
     * must be present in the actual manifest with a matching kind
     * and (where specified) matching signature. See
     * {@link WorldManifest#structurallyMatches} for the exact rules.</p>
     *
     * @return the actual manifest as parsed from the CLI output —
     *     handy for logging or downstream introspection.
     * @throws WitMismatchException if the manifest does not match.
     * @throws java.io.IOException if the CLI is missing or fails to launch.
     */
    public static WorldManifest introspectAndVerify(
            java.nio.file.Path componentPath,
            WorldManifest expected) throws java.io.IOException {
        java.nio.file.Path cli = WitIntrospector.locateCli();
        if (cli == null) {
            throw new WitIntrospector.WitIntrospectionException(
                    "wasmcm CLI not found on PATH or via -D"
                            + WitIntrospector.SYSTEM_PROPERTY
                            + "; build it with `cargo build -p wasmcm-cli`");
        }
        WorldManifest actual = new WitIntrospector(cli).introspect(componentPath);
        if (!actual.structurallyMatches(expected)) {
            throw new WitMismatchException(
                    "component at " + componentPath
                            + " does not structurally match expected world spec:\n"
                            + "  expected imports=" + expected.imports()
                            + " exports=" + expected.exports()
                            + "\n  actual imports=" + actual.imports()
                            + " exports=" + actual.exports(),
                    actual, expected);
        }
        return actual;
    }

    /**
     * Convenience overload — accept an expected-world spec as raw
     * WIT source text instead of a pre-built {@link WorldManifest}
     * DTO. Shells the WIT through {@code wasmcm wit-to-json
     * --input=stdin} to produce the equivalent DTO, then delegates
     * to the DTO-based
     * {@link #introspectAndVerify(java.nio.file.Path, WorldManifest)}.
     *
     * <p>Self-contained WIT only: {@code use} clauses across
     * packages won't resolve on the stdin path — see
     * {@link WitIntrospector#fromWitSource(String)} for the full
     * caveat and the file-tree alternative.</p>
     *
     * @param componentPath the wasm to introspect.
     * @param expectedWitSource self-contained WIT text describing
     *     the world the component must satisfy.
     * @return the actual manifest parsed from the wasm.
     * @throws WitMismatchException if the actual manifest doesn't
     *     match the WIT-derived expected manifest.
     * @throws java.io.IOException if the CLI is missing or either
     *     shell-out fails.
     */
    public static WorldManifest introspectAndVerify(
            java.nio.file.Path componentPath,
            String expectedWitSource) throws java.io.IOException {
        java.nio.file.Path cli = WitIntrospector.locateCli();
        if (cli == null) {
            throw new WitIntrospector.WitIntrospectionException(
                    "wasmcm CLI not found on PATH or via -D"
                            + WitIntrospector.SYSTEM_PROPERTY
                            + "; build it with `cargo build -p wasmcm-cli`");
        }
        WorldManifest expected =
                new WitIntrospector(cli).fromWitSource(expectedWitSource);
        return introspectAndVerify(componentPath, expected);
    }

    // ---------------------------------------------------------------------
    // Guest-blob discovery.
    // ---------------------------------------------------------------------

    /**
     * Locate the guest {@code .wasm} blob per the system-property → classpath
     * → fallback-path search order and return its bytes. Returns
     * {@code null} when nothing matches — callers can use this to skip a
     * test cleanly on a fresh checkout that has not built the Rust guest.
     */
    public static byte[] locateGuestWasmOrNull() {
        String override = System.getProperty(SYSTEM_PROPERTY);
        if (override != null && !override.isEmpty()) {
            Path p = Paths.get(override);
            if (Files.isRegularFile(p)) {
                try {
                    return Files.readAllBytes(p);
                } catch (IOException e) {
                    return null;
                }
            }
        }
        try (InputStream is = WasmcmRuntimeGuestLoader.class
                .getClassLoader().getResourceAsStream(CLASSPATH_RESOURCE)) {
            if (is != null) {
                return is.readAllBytes();
            }
        } catch (IOException e) {
            // fall through
        }
        for (String rel : FALLBACK_PATHS) {
            Path p = Paths.get(rel);
            if (Files.isRegularFile(p)) {
                try {
                    return Files.readAllBytes(p);
                } catch (IOException e) {
                    // fall through
                }
            }
        }
        return null;
    }

    // ---------------------------------------------------------------------
    // Guest-export helpers.
    // ---------------------------------------------------------------------

    private int alloc(int size, int align) {
        long[] r = wasmcmAlloc.apply((long) size, (long) align);
        return (int) (r[0] & 0xFFFFFFFFL);
    }

    private void free(int ptr, int size) {
        wasmcmFree.apply((long) ptr, (long) size);
    }

    private void zero(int ptr, int len) {
        // Endive's Memory offers no bulk zero — chunk out a small byte[] buffer.
        byte[] zeros = new byte[len];
        memory.write(ptr, zeros);
    }

    private void checkGuestErr(int errPtr, String site) {
        int tag = memory.readInt(errPtr);
        if (tag == HOST_OK) {
            return;
        }
        int payloadLen = memory.readInt(errPtr + 4);
        int payloadPtr = memory.readInt(errPtr + 8);
        String msg = "";
        if (payloadLen > 0 && payloadPtr != 0) {
            byte[] mb = memory.readBytes(payloadPtr, payloadLen);
            msg = new String(mb, java.nio.charset.StandardCharsets.UTF_8);
        }
        throw new IllegalStateException(
                site + " failed: tag=" + tag + (msg.isEmpty() ? "" : " msg=" + msg));
    }

    // ---------------------------------------------------------------------
    // Import handler wiring.
    // ---------------------------------------------------------------------

    private Map<String, WasmFunctionHandle> buildImportHandlers() {
        Map<String, WasmFunctionHandle> h = new HashMap<>();
        h.put("host_compile", this::hostCompile);
        h.put("host_instantiate", this::hostInstantiate);
        h.put("host_instance_export_func", this::hostInstanceExportFunc);
        h.put("host_instance_export_memory", this::hostInstanceExportMemory);
        h.put("host_call", this::hostCall);
        h.put("host_memory_read", this::hostMemoryRead);
        h.put("host_memory_write", this::hostMemoryWrite);
        h.put("wasmcm_host_call", this::wasmcmHostCall);
        return h;
    }

    private WasmFunctionHandle trapUnimplemented(String name) {
        return (Instance inst, long... args) -> {
            throw new WasmEngineException(
                    "wasmcm-runtime-guest reached unimplemented host import env." + name);
        };
    }

    // ----- host_compile(u32 bytes_ptr, u32 bytes_len, u32 out_err_ptr) -> u64 -----
    private long[] hostCompile(Instance inst, long... args) {
        int bytesPtr = (int) args[0];
        int bytesLen = (int) args[1];
        int errPtr = (int) args[2];
        byte[] bytes = memory.readBytes(bytesPtr, bytesLen);
        try {
            ModuleHandle mh = adapter.compile(bytes);
            long raw = handleToRaw(mh.handle());
            modulesByRaw.put(raw, mh);
            return new long[] { raw };
        } catch (Error.Thrown e) {
            writeErr(errPtr, e.error());
            return new long[] { 0L };
        }
    }

    // ----- host_instantiate(u64 mh, u32 imports_ptr, u32 imports_len, u32 err) -> u64 -----
    private long[] hostInstantiate(Instance inst, long... args) {
        long mhRaw = args[0];
        // args[1] / args[2] would be the imports frame — the runtime always
        // passes (0, 0) at this milestone; ignore.
        int errPtr = (int) args[3];
        ModuleHandle mh = modulesByRaw.get(mhRaw);
        if (mh == null) {
            writeErrTag(errPtr, HOST_ERR_INVALID_HANDLE);
            return new long[] { 0L };
        }
        try {
            InstanceHandle ih = adapter.instantiate(mh, java.util.Collections.emptyList());
            long raw = handleToRaw(ih.handle());
            instancesByRaw.put(raw, ih);
            return new long[] { raw };
        } catch (Error.Thrown e) {
            writeErr(errPtr, e.error());
            return new long[] { 0L };
        }
    }

    // ----- host_instance_export_func(u64 ih, u32 name_ptr, u32 name_len, u32 err) -> u64 -----
    private long[] hostInstanceExportFunc(Instance inst, long... args) {
        long ihRaw = args[0];
        int namePtr = (int) args[1];
        int nameLen = (int) args[2];
        int errPtr = (int) args[3];
        InstanceHandle ih = instancesByRaw.get(ihRaw);
        if (ih == null) {
            writeErrTag(errPtr, HOST_ERR_INVALID_HANDLE);
            return new long[] { 0L };
        }
        String name = readString(namePtr, nameLen);
        try {
            Optional<FuncHandle> f = adapter.instanceExportFunc(ih, name);
            if (f.isPresent()) {
                long raw = handleToRaw(f.get().handle());
                funcsByRaw.put(raw, f.get());
                return new long[] { raw };
            }
            return new long[] { 0L };
        } catch (Error.Thrown e) {
            writeErr(errPtr, e.error());
            return new long[] { 0L };
        }
    }

    // ----- host_instance_export_memory(u64 ih, u32 name_ptr, u32 name_len, u32 err) -> u64 -----
    private long[] hostInstanceExportMemory(Instance inst, long... args) {
        long ihRaw = args[0];
        int namePtr = (int) args[1];
        int nameLen = (int) args[2];
        int errPtr = (int) args[3];
        InstanceHandle ih = instancesByRaw.get(ihRaw);
        if (ih == null) {
            writeErrTag(errPtr, HOST_ERR_INVALID_HANDLE);
            return new long[] { 0L };
        }
        String name = readString(namePtr, nameLen);
        try {
            Optional<MemoryHandle> m = adapter.instanceExportMemory(ih, name);
            if (m.isPresent()) {
                long raw = handleToRaw(m.get().handle());
                memoriesByRaw.put(raw, m.get());
                return new long[] { raw };
            }
            return new long[] { 0L };
        } catch (Error.Thrown e) {
            writeErr(errPtr, e.error());
            return new long[] { 0L };
        }
    }

    // ----- host_call(u64 fh, u32 args_ptr, u32 args_len, u32 rp_ptr, u32 rl_ptr, u32 err) -> u32 -----
    private long[] hostCall(Instance inst, long... args) {
        long fhRaw = args[0];
        int argsPtr = (int) args[1];
        int argsLen = (int) args[2];
        int outRpPtr = (int) args[3];
        int outRlPtr = (int) args[4];
        int errPtr = (int) args[5];

        FuncHandle fh = funcsByRaw.get(fhRaw);
        if (fh == null) {
            writeErrTag(errPtr, HOST_ERR_INVALID_HANDLE);
            return new long[] { 0L };
        }

        // args frame: u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } * count
        List<Value> callArgs = decodeCallFrame(argsPtr, argsLen);
        try {
            List<Value> results = adapter.call(fh, callArgs);
            // Encode results back with the same layout, re-entering
            // wasmcm_alloc to allocate scratch on the guest side.
            int resultLen = 4 + 24 * results.size();
            int resultPtr = alloc(resultLen, 8);
            memory.writeI32(resultPtr, results.size());
            for (int i = 0; i < results.size(); i++) {
                Value v = results.get(i);
                int base = resultPtr + 4 + i * 24;
                int tag = valTypeTag(v.type());
                long[] payload = valuePayload(v);
                memory.writeI32(base, tag);
                memory.writeI32(base + 4, 0);
                memory.writeLong(base + 8, payload[0]);
                memory.writeLong(base + 16, payload[1]);
            }
            memory.writeI32(outRpPtr, resultPtr);
            memory.writeI32(outRlPtr, resultLen);
            return new long[] { 0L };
        } catch (Error.Thrown e) {
            writeErr(errPtr, e.error());
            return new long[] { 0L };
        }
    }

    // ----- host_memory_read(u64 mh, u64 offset, u64 length, u32 dest_ptr, u32 err) -> u32 -----
    private long[] hostMemoryRead(Instance inst, long... args) {
        long mhRaw = args[0];
        long offset = args[1];
        long length = args[2];
        int destPtr = (int) args[3];
        int errPtr = (int) args[4];
        MemoryHandle mh = memoriesByRaw.get(mhRaw);
        if (mh == null) {
            writeErrTag(errPtr, HOST_ERR_INVALID_HANDLE);
            return new long[] { 0L };
        }
        try {
            byte[] bytes = adapter.memoryRead(mh, offset, length);
            memory.write(destPtr, bytes);
            return new long[] { 0L };
        } catch (Error.Thrown e) {
            writeErr(errPtr, e.error());
            return new long[] { 0L };
        }
    }

    // ----- wasmcm_host_call(u32 provider_handle, u32 func_idx, u32 args_ptr, u32 args_len,
    //                        u32 out_results_ptr, u32 out_results_len_ptr, u32 err) -> u32 -----
    //
    // Wall 3: routing hook for a component-level import satisfied via
    // ImportedInstance::HostCallback on the Rust runtime side. The
    // guest's per-callback closure encodes its ComponentValue args into
    // the codec frame (see wasmcm_runtime_guest::codec) and calls this
    // extern; we look up the registered dispatcher for the handle, run
    // it, allocate a fresh scratch buffer on the guest side for the
    // response, and hand back (ptr, len) in the out-slots.
    //
    // Missing dispatchers surface as HOST_ERR_INVALID_HANDLE; a
    // HostCallbackException the dispatcher throws surfaces as
    // HOST_ERR_IO with the exception message copied into a
    // wasmcm_alloc'd payload slot the guest frees after decoding.
    // Other unchecked throwables propagate — the caller of the guest
    // export that triggered the callback (typically callExport) sees
    // the stack.
    private long[] wasmcmHostCall(Instance inst, long... args) {
        int providerHandle = (int) args[0];
        int funcIdx = (int) args[1];
        int argsPtr = (int) args[2];
        int argsLen = (int) args[3];
        int outResultsPtrSlot = (int) args[4];
        int outResultsLenSlot = (int) args[5];
        int errPtr = (int) args[6];

        HostCallbackDispatcher dispatcher = hostCallbacks.get((long) providerHandle);
        if (dispatcher == null) {
            writeErrTag(errPtr, HOST_ERR_INVALID_HANDLE);
            memory.writeI32(outResultsPtrSlot, 0);
            memory.writeI32(outResultsLenSlot, 0);
            return new long[] { 0L };
        }

        byte[] argFrame = argsLen == 0 ? new byte[0] : memory.readBytes(argsPtr, argsLen);
        byte[] resultFrame;
        try {
            resultFrame = dispatcher.dispatch(funcIdx, argFrame);
        } catch (HostCallbackException e) {
            writeErrWithMessage(errPtr, HOST_ERR_IO, e.getMessage());
            memory.writeI32(outResultsPtrSlot, 0);
            memory.writeI32(outResultsLenSlot, 0);
            return new long[] { 0L };
        }
        if (resultFrame == null) {
            writeErrWithMessage(
                    errPtr, HOST_ERR_IO, "HostCallbackDispatcher returned null result frame");
            memory.writeI32(outResultsPtrSlot, 0);
            memory.writeI32(outResultsLenSlot, 0);
            return new long[] { 0L };
        }

        if (resultFrame.length == 0) {
            memory.writeI32(outResultsPtrSlot, 0);
            memory.writeI32(outResultsLenSlot, 0);
            return new long[] { 0L };
        }
        int resultPtr = alloc(resultFrame.length, 4);
        if (resultPtr == 0) {
            writeErrWithMessage(
                    errPtr,
                    HOST_ERR_IO,
                    "wasmcm_alloc returned 0 while writing host-callback result frame");
            memory.writeI32(outResultsPtrSlot, 0);
            memory.writeI32(outResultsLenSlot, 0);
            return new long[] { 0L };
        }
        memory.write(resultPtr, resultFrame);
        memory.writeI32(outResultsPtrSlot, resultPtr);
        memory.writeI32(outResultsLenSlot, resultFrame.length);
        return new long[] { 0L };
    }

    private void writeErrWithMessage(int errPtr, int tag, String msg) {
        if (msg == null || msg.isEmpty()) {
            writeErrTag(errPtr, tag);
            return;
        }
        byte[] bytes = msg.getBytes(java.nio.charset.StandardCharsets.UTF_8);
        int payloadPtr = alloc(bytes.length, 1);
        if (payloadPtr == 0) {
            // Best-effort: still write the tag so the guest surfaces a
            // typed error, even if the message is lost.
            writeErrTag(errPtr, tag);
            return;
        }
        memory.write(payloadPtr, bytes);
        memory.writeI32(errPtr, tag);
        memory.writeI32(errPtr + 4, bytes.length);
        memory.writeI32(errPtr + 8, payloadPtr);
        memory.writeI32(errPtr + 12, 0);
    }

    // ----- host_memory_write(u64 mh, u64 offset, u32 src_ptr, u64 length, u32 err) -> u32 -----
    private long[] hostMemoryWrite(Instance inst, long... args) {
        long mhRaw = args[0];
        long offset = args[1];
        int srcPtr = (int) args[2];
        long length = args[3];
        int errPtr = (int) args[4];
        MemoryHandle mh = memoriesByRaw.get(mhRaw);
        if (mh == null) {
            writeErrTag(errPtr, HOST_ERR_INVALID_HANDLE);
            return new long[] { 0L };
        }
        try {
            byte[] bytes = memory.readBytes(srcPtr, (int) length);
            adapter.memoryWrite(mh, offset, bytes);
            return new long[] { 0L };
        } catch (Error.Thrown e) {
            writeErr(errPtr, e.error());
            return new long[] { 0L };
        }
    }

    // ---------------------------------------------------------------------
    // Value / handle wire codec.
    // ---------------------------------------------------------------------

    private List<Value> decodeCallFrame(int ptr, int len) {
        if (len == 0) return java.util.Collections.emptyList();
        int count = memory.readInt(ptr);
        List<Value> out = new ArrayList<>(count);
        for (int i = 0; i < count; i++) {
            int base = ptr + 4 + i * 24;
            int tag = memory.readInt(base);
            long lo = memory.readLong(base + 8);
            long hi = memory.readLong(base + 16);
            out.add(decodeValue(tag, lo, hi));
        }
        return out;
    }

    private static Value decodeValue(int tag, long lo, long hi) {
        switch (tag) {
            case 0: return Value.i32((int) lo);
            case 1: return Value.i64(lo);
            case 2: return Value.f32(Float.intBitsToFloat((int) lo));
            case 3: return Value.f64(Double.longBitsToDouble(lo));
            case 4: return Value.v128(lo, hi);
            case 5: return Value.funcref(lo);
            case 6: return Value.externref(lo);
            default:
                throw new IllegalStateException("unknown value tag " + tag);
        }
    }

    private static int valTypeTag(ValType t) {
        switch (t) {
            case I32: return 0;
            case I64: return 1;
            case F32: return 2;
            case F64: return 3;
            case V128: return 4;
            case FUNCREF: return 5;
            case EXTERNREF: return 6;
            default: throw new IllegalStateException(t.name());
        }
    }

    private static long[] valuePayload(Value v) {
        switch (v.type()) {
            case I32: return new long[] { ((long) v.asI32()) & 0xFFFFFFFFL, 0L };
            case I64: return new long[] { v.asI64(), 0L };
            case F32: return new long[] {
                    ((long) Float.floatToRawIntBits(v.asF32())) & 0xFFFFFFFFL, 0L };
            case F64: return new long[] {
                    Double.doubleToRawLongBits(v.asF64()), 0L };
            case V128: return new long[] { v.v128Lo(), v.v128Hi() };
            case FUNCREF: return new long[] { v.funcrefId(), 0L };
            case EXTERNREF: return new long[] { v.externrefId(), 0L };
            default: throw new IllegalStateException(v.type().name());
        }
    }

    private String readString(int ptr, int len) {
        byte[] b = memory.readBytes(ptr, len);
        return new String(b, java.nio.charset.StandardCharsets.UTF_8);
    }

    /**
     * Encode a Java {@link Handle} as an opaque {@code u64} the guest passes
     * back unchanged. Mirrors {@code wasmcm_host_api::Handle::to_raw}'s
     * layout but shifts the slot by 1 to reserve {@code 0} for "null" — the
     * Rust {@code HandleTable} reserves slot 0 in the store itself, whereas
     * the local {@link WasmcmEndiveAdapter}'s {@code Store<V>} allocates
     * from slot 0. Without this offset the first handle the adapter mints
     * would collide with the guest's null sentinel and every downstream
     * lookup would resolve as "not found".
     */
    private static long handleToRaw(Handle<?> h) {
        long gen = ((long) h.generation()) & 0xFFFFFFFFL;
        long slotPlusOne = (((long) h.index()) & 0xFFFFFFFFL) + 1L;
        return (gen << 32) | slotPlusOne;
    }

    private void writeErrTag(int errPtr, int tag) {
        memory.writeI32(errPtr, tag);
        memory.writeI32(errPtr + 4, 0);
        memory.writeI32(errPtr + 8, 0);
        memory.writeI32(errPtr + 12, 0);
    }

    private void writeErr(int errPtr, Error err) {
        int tag;
        switch (err.kind()) {
            case MALFORMED: tag = HOST_ERR_MALFORMED; break;
            case INVALID: tag = HOST_ERR_INVALID; break;
            case UNLINKABLE: tag = HOST_ERR_UNLINKABLE; break;
            case UNINSTANTIABLE: tag = HOST_ERR_UNINSTANTIABLE; break;
            case COMPILE: tag = HOST_ERR_COMPILE; break;
            case TRAP: tag = HOST_ERR_TRAP; break;
            case UNSUPPORTED_FEATURE: tag = HOST_ERR_UNSUPPORTED; break;
            case INVALID_HANDLE: tag = HOST_ERR_INVALID_HANDLE; break;
            case IO: tag = HOST_ERR_IO; break;
            default: tag = HOST_ERR_IO; break;
        }
        writeErrTag(errPtr, tag);
    }
}
