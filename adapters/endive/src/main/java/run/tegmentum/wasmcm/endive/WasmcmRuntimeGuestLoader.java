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
 * <h2>ADR-008 status — raw-extern path (stays)</h2>
 *
 * <p>ADR-008 §Consequences names this loader as the JVM lane's <b>raw-extern
 * transport</b>: it drives the fifteen {@code wasmcm_*} exports plus the
 * forty-seven {@code env.host_*} imports directly, bypassing the WIT-native
 * Component Model surface. Post-ADR-008 the runtime-guest additionally
 * exports the {@code wasmos:host/embedder-api@0.1.0} WIT world's resource
 * methods (see {@code crates/wasmcm-runtime-guest/src/wit_bindings.rs} —
 * the wit-bindgen scaffold), and additionally imports two canonical-ABI
 * resource-table helpers from {@code [export]wasmos:host/embedder-api@0.1.0}
 * ({@code [resource-new]host-provider}, {@code [resource-drop]host-provider};
 * more resources bring more of the same). The loader's import binding loop
 * stubs those with a trap-on-call handler — reaching them means someone
 * drove the guest through its WIT resource constructor, which the raw-extern
 * path deliberately does not do; the WIT-native path
 * ({@link run.tegmentum.wasip2.endive.WasmtimeCmEmbedderRuntime}, in the
 * wasi-rs adapter) is where those imports get real handlers via
 * {@code wasm-tools component new}.</p>
 *
 * <p>Additive-migration guarantee (ADR-008 §Per-embedder migration):
 * this class stays as-is for Endive-only deployments that do not want to
 * bring wasmtime4j-provider. When Task 36's projection ("collapses
 * WasmcmRuntimeGuestLoader.java 1,722&rarr;~200 LOC") lands via a
 * future round that flips <em>this same test/production wire</em> onto
 * the componentized blob, the shrinkable surface is:</p>
 *
 * <ul>
 *   <li>The 47 {@code env.host_*} handler methods
 *       ({@code hostCompile}/{@code hostInstantiate}/... — everything registered in
 *       {@code buildImportHandlers()}) — their bodies move into the
 *       runtime-guest's own {@code env::host_*} adapter Task 37 lands.</li>
 *   <li>The four {@code wasmcm_*} export-driver methods
 *       ({@link #parseComponent}, {@link #instantiate},
 *       {@link #instantiateWithImports}, {@link #callExport}) and the
 *       two per-instance introspection paths ({@link #instanceIntrospect},
 *       {@link #instanceVerifyWorld}) — replaced by
 *       {@code ComponentInstance.invokeWit(...)} against the WIT export
 *       names on {@link run.tegmentum.wasip2.endive.WasmtimeCmEmbedderRuntime}.</li>
 *   <li>All of {@link WasmcmEndiveAdapter} (789 LOC) — the componentized
 *       blob has its own {@code cabi_realloc} + canonical-ABI plumbing.</li>
 * </ul>
 *
 * <p>What survives at ~200 LOC: the boot shim ({@link #locateGuestWasmOrNull},
 * classpath+system-property discovery of the blob) plus a thin ctor that
 * builds an {@code Instance} — everything else is dead code the shrink
 * round deletes. Not landed here because raw-extern must keep working; the
 * two paths coexist per ADR-008 §Options considered (c).</p>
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

    // Wall 8 extern-binding kinds — mirror
    // wasmcm_runtime_guest::host_imports::HOST_EBK_*.
    private static final int HOST_EBK_CORE_FUNC = 1;
    private static final int HOST_EBK_MEMORY = 2;
    private static final int HOST_EBK_TABLE = 3;
    private static final int HOST_EBK_GLOBAL = 4;

    // Wall 9 extern-type kinds for the module import/export descriptor
    // codec — mirror wasmcm_runtime_guest::host_imports::HOST_ETK_*.
    private static final int HOST_ETK_FUNC = 1;
    private static final int HOST_ETK_MEMORY = 2;
    private static final int HOST_ETK_TABLE = 3;
    private static final int HOST_ETK_GLOBAL = 4;

    // Value-type tags — mirror wasmcm_runtime_guest::host_imports::HOST_VT_*.
    private static final int HOST_VT_I32 = 0;
    private static final int HOST_VT_I64 = 1;
    private static final int HOST_VT_F32 = 2;
    private static final int HOST_VT_F64 = 3;
    private static final int HOST_VT_V128 = 4;
    private static final int HOST_VT_FUNCREF = 5;
    private static final int HOST_VT_EXTERNREF = 6;

    // ADR-010 Phase 2A WIT imports — module identifiers used at the
    // core-Wasm import binding boundary. Post-Task-48, the guest blob's
    // 12 transport + 1 embedder-callback host imports are namespaced
    // under these WIT interface ids instead of `env.host_*`.
    private static final String WIT_MODULE_TRANSPORT = "wasmos:host/transport@0.1.0";
    private static final String WIT_MODULE_EMBEDDER_CALLBACKS = "wasmos:host/embedder-callbacks@0.1.0";

    private final WasmcmEndiveAdapter adapter;
    private final Instance guest;
    private final Memory memory;
    private final ExportFunction wasmcmAlloc;
    private final ExportFunction wasmcmFree;
    /**
     * Canonical-ABI realloc export the guest publishes (via
     * wit-bindgen's cabi_realloc scaffolding). ADR-010 Phase 2A uses it
     * to allocate memory <b>inside the guest's linear memory</b> for
     * return values that carry {@code list<u8>} / {@code string} bytes
     * (e.g. an {@code error.message} field) — the Canonical ABI
     * requires such values to live where the caller (guest) can decode
     * them, so the host synthesises them into the guest's own heap.
     */
    private final ExportFunction cabiRealloc;
    private final ExportFunction wasmcmParseV2;
    private final ExportFunction wasmcmInstantiateV2;
    private final ExportFunction wasmcmInstantiateWithImportsV2;
    private final ExportFunction wasmcmCallExportV2;
    private final ExportFunction wasmcmRegisterHostProvider;
    /**
     * Wall 8 — guest export the loader calls back into whenever a
     * synthesised host func (minted via {@code env.host_create_host_func})
     * is invoked. May legally be {@code null} on older guest blobs; when
     * a callback fires we surface a clean diagnostic instead of NPEing.
     */
    private final ExportFunction wasmcmDispatchHostFunc;
    /**
     * Per-instance JSON introspection export ({@code wasmcm_instance_introspect}).
     * May legally be {@code null} on older guest blobs — {@link
     * #instanceIntrospect(long)} surfaces a clean diagnostic when the
     * caller asks for a shape the blob has not published yet.
     */
    private final ExportFunction wasmcmInstanceIntrospect;
    /**
     * Per-instance world-satisfaction check ({@code wasmcm_instance_verify_world}).
     * Same optional-on-older-blobs contract as {@link #wasmcmInstanceIntrospect}.
     */
    private final ExportFunction wasmcmInstanceVerifyWorld;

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
    private final Map<Long, TableHandle> tablesByRaw = new HashMap<>();

    public WasmcmRuntimeGuestLoader(byte[] guestBytes) {
        this(guestBytes, new WasmcmEndiveAdapter());
    }

    public WasmcmRuntimeGuestLoader(byte[] guestBytes, WasmcmEndiveAdapter adapter) {
        this.adapter = adapter;
        WasmModule module = Parser.parse(guestBytes);

        ImportValues.Builder ivb = ImportValues.builder();
        // Legacy `env.host_*` handlers survive as a fallback for guest
        // blobs built before ADR-010 Phase 2A retired the raw extern
        // wire (`a3acaae`); a Phase-2A+ blob has zero `env.*` imports.
        Map<String, WasmFunctionHandle> envHandlers = buildImportHandlers();
        // ADR-010 Phase 2A WIT handlers — Canonical-ABI-shaped wrappers
        // around the same adapter surface `envHandlers` reaches.
        Map<String, WasmFunctionHandle> transportHandlers = buildTransportImportHandlers();
        Map<String, WasmFunctionHandle> embedderCallbacksHandlers =
                buildEmbedderCallbacksImportHandlers();
        ImportSection imports = module.importSection();
        TypeSection types = module.typeSection();
        for (int i = 0; i < imports.importCount(); i++) {
            Import imp = imports.getImport(i);
            if (!(imp instanceof FunctionImport)) {
                continue;
            }
            FunctionImport fi = (FunctionImport) imp;
            FunctionType ft = types.getType(fi.typeIndex());
            String moduleName = imp.module();
            if ("env".equals(moduleName)) {
                WasmFunctionHandle handler = envHandlers.get(fi.name());
                if (handler == null) {
                    // Provide a trap-on-call stub so the module still links.
                    handler = trapUnimplemented(fi.name());
                }
                ivb.addFunction(new ImportFunction("env", fi.name(), ft, handler));
                continue;
            }
            // ADR-010 Phase 2A: the runtime-guest binds the CM-native
            // `wasmos:host/transport@0.1.0` (12 primitives) and
            // `wasmos:host/embedder-callbacks@0.1.0` (host-call)
            // interfaces at the core-Wasm import boundary via
            // wit-bindgen. The raw C-ABI signatures are gone; each
            // handler unpacks Canonical-ABI-shaped arguments and writes
            // the `result<T, error>` return into the caller-supplied
            // ret area (see `buildTransportImportHandlers`).
            if (WIT_MODULE_TRANSPORT.equals(moduleName)) {
                WasmFunctionHandle handler = transportHandlers.get(fi.name());
                if (handler == null) {
                    handler = trapUnimplementedWit(moduleName, fi.name());
                }
                ivb.addFunction(new ImportFunction(moduleName, fi.name(), ft, handler));
                continue;
            }
            if (WIT_MODULE_EMBEDDER_CALLBACKS.equals(moduleName)) {
                WasmFunctionHandle handler = embedderCallbacksHandlers.get(fi.name());
                if (handler == null) {
                    handler = trapUnimplementedWit(moduleName, fi.name());
                }
                ivb.addFunction(new ImportFunction(moduleName, fi.name(), ft, handler));
                continue;
            }
            // ADR-008 wit-bindgen guest scaffold: `wasmcm_runtime_guest.wasm`
            // additionally imports canonical-ABI resource-table hooks
            // (`[resource-new]host-provider`, `[resource-drop]host-provider`,
            // and future WIT resources) from
            // `[export]wasmos:host/embedder-api@0.1.0`. These are supplied
            // by `wasm-tools component new` when the blob is loaded as a
            // real CM component (the WIT-native path). The raw-extern path
            // this loader implements never reaches the WIT resource
            // constructors, so trap-on-call stubs are safe and correct —
            // if the wit-bindgen scaffold somehow re-entered, we surface a
            // clean diagnostic instead of an obscure linker error.
            if (moduleName != null && moduleName.startsWith("[export]wasmos:host/")) {
                ivb.addFunction(
                        new ImportFunction(
                                moduleName, fi.name(), ft, witScaffoldStub(moduleName, fi.name())));
                continue;
            }
            // Any other unknown module import surfaces as a link failure
            // (same behaviour as before ADR-010), so a genuinely-broken
            // build does not silently boot.
        }

        this.guest = Instance.builder(module).withImportValues(ivb.build()).build();
        this.memory = guest.exports().memory("memory");
        this.wasmcmAlloc = guest.exports().function("wasmcm_alloc");
        this.wasmcmFree = guest.exports().function("wasmcm_free");
        // ADR-010 Phase 2A: `cabi_realloc` is exported by wit-bindgen's
        // Rust scaffold; the host uses it to allocate return-buffer
        // space *inside* the guest for Canonical-ABI values (e.g. the
        // `message: string` field of an error record). Older guest
        // blobs may not carry it — look up defensively; handlers that
        // need it check for null and surface a clean diagnostic.
        ExportFunction cabi;
        try {
            cabi = guest.exports().function("cabi_realloc");
        } catch (RuntimeException ignore) {
            cabi = null;
        }
        this.cabiRealloc = cabi;
        this.wasmcmParseV2 = guest.exports().function("wasmcm_parse_v2");
        this.wasmcmInstantiateV2 = guest.exports().function("wasmcm_instantiate_v2");
        this.wasmcmInstantiateWithImportsV2 =
                guest.exports().function("wasmcm_instantiate_with_imports_v2");
        this.wasmcmCallExportV2 = guest.exports().function("wasmcm_call_export_v2");
        this.wasmcmRegisterHostProvider =
                guest.exports().function("wasmcm_register_host_provider");
        // Optional — a guest built before Wall 8 will not export this
        // symbol. Look it up defensively; the extern-handlers below
        // surface a clean HOST_ERR_UNSUPPORTED if the guest reaches
        // for host_create_host_func against such a blob.
        ExportFunction dispatch;
        try {
            dispatch = guest.exports().function("wasmcm_dispatch_host_func");
        } catch (RuntimeException ignore) {
            dispatch = null;
        }
        this.wasmcmDispatchHostFunc = dispatch;
        // Optional per-instance introspection exports — blobs built
        // before Task 27's `bindgen 2.x` follow-on lacked them; look up
        // defensively so an older blob still boots and the caller sees
        // a clean UnsupportedOperationException only if they actually
        // reach for one of these.
        ExportFunction introspect;
        try {
            introspect = guest.exports().function("wasmcm_instance_introspect");
        } catch (RuntimeException ignore) {
            introspect = null;
        }
        this.wasmcmInstanceIntrospect = introspect;
        ExportFunction verify;
        try {
            verify = guest.exports().function("wasmcm_instance_verify_world");
        } catch (RuntimeException ignore) {
            verify = null;
        }
        this.wasmcmInstanceVerifyWorld = verify;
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
        // wasmcm_alloc routes to the guest's 64 KiB dispatch-scratch
        // stack. Component blobs frequently exceed that (e.g. P3 HTTP
        // is ~140 KiB), and prior to 2026-07-26 the loader treated the
        // null return as "write anyway" — which clobbered the guest's
        // static .data region at address 0 and manifested downstream as
        // a *wasm32-only* wasmparser trap in dlmalloc::dealloc (the
        // corrupt bytes in `wasmparser::Error`'s `String` were literally
        // slices of the just-written component). See
        // `docs/wasmparser-p3-wasm32-bisection.md`.
        //
        // Detect the null return and grow memory instead — the fresh
        // page top is a safe placement that leaves .data untouched.
        boolean grewForFixture = false;
        int bytesPtr = alloc(componentBytes.length, 1);
        int growPagesFromBase = 0;
        if (bytesPtr == 0) {
            int requiredPages = (componentBytes.length + 65535) / 65536 + 1;
            int currentPages = memory.pages();
            int growResult = memory.grow(requiredPages);
            if (growResult < 0) {
                throw new IllegalStateException(
                        "wasmcm_alloc returned 0 and memory.grow(+" + requiredPages
                                + " pages) failed for a " + componentBytes.length
                                + "-byte component (current=" + currentPages + " pages)");
            }
            bytesPtr = currentPages * 65536;
            growPagesFromBase = requiredPages;
            grewForFixture = true;
        }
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
            if (!grewForFixture) {
                free(bytesPtr, componentBytes.length);
            }
            // No free path for the grown region — it stays reserved for
            // the life of the guest instance. Component-loading is
            // one-shot; the cost is bounded by the fixture size.
            @SuppressWarnings("unused")
            int _acknowledgeGrow = growPagesFromBase;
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
     * Drive {@code wasmcm_instance_introspect} on a live instance and
     * return the rendered JSON manifest string.
     *
     * <p>The guest owns the JSON emission (via
     * {@code wasmcm_tools_core::component_json::emit_json}) so the
     * output is byte-identical to what {@code wasmcm inspect --wit
     * --format=json} produces natively — see the parity assertion in
     * {@code wasmcm-tools-guest}'s test suite.</p>
     *
     * <p>Wire discipline: two calls into the guest. The first passes
     * {@code (0, 0)} to learn the required buffer size; the second
     * hands the guest a scratch buffer sized to that count and reads
     * back the UTF-8 bytes.</p>
     *
     * @throws IllegalStateException if {@code instanceHandle} is
     *     stale (guest returns {@code 0}) or the guest blob predates
     *     the introspection export.
     */
    public String instanceIntrospect(long instanceHandle) {
        if (wasmcmInstanceIntrospect == null) {
            throw new IllegalStateException(
                    "wasmcm_instance_introspect: guest blob does not export this symbol "
                            + "(pre-`bindgen 2.x` follow-on build) — rebuild wasmcm-runtime-guest "
                            + "from wasm-cm main");
        }
        // Size query: (out_ptr=0, out_cap=0) -> u32 needed.
        long[] sizeCall = wasmcmInstanceIntrospect.apply(instanceHandle, 0L, 0L);
        int needed = (int) (sizeCall[0] & 0xFFFFFFFFL);
        if (needed == 0) {
            throw new IllegalStateException(
                    "wasmcm_instance_introspect: unknown instance handle " + instanceHandle);
        }
        int bufPtr = alloc(needed, 1);
        try {
            long[] r = wasmcmInstanceIntrospect.apply(
                    instanceHandle, (long) bufPtr, (long) needed);
            int written = (int) (r[0] & 0xFFFFFFFFL);
            if (written == 0 || written > needed) {
                throw new IllegalStateException(
                        "wasmcm_instance_introspect: second call returned unexpected byte count "
                                + written + " (needed=" + needed + ")");
            }
            byte[] bytes = memory.readBytes(bufPtr, written);
            return new String(bytes, java.nio.charset.StandardCharsets.UTF_8);
        } finally {
            free(bufPtr, needed);
        }
    }

    /**
     * Drive {@code wasmcm_instance_verify_world} against a live instance
     * and a self-contained WIT-source string. Returns {@code null} on
     * a successful match; on mismatch, returns the diagnostic message
     * the guest wrote into the standard {@code out_err_ptr} slot.
     *
     * <p>The guest routes the check through
     * {@code wasmcm_tools_core::validate_against::compare_world} — the
     * same subtype walker {@code wasmcm validate --against} uses
     * natively. Extras on the component side (imports/exports the WIT
     * did not declare) are tolerated; the WIT is treated as a
     * requirement floor, not a specification ceiling.</p>
     *
     * <p>WIT-source contract mirrors {@link #introspectAndVerify(java.nio.file.Path, String)}:
     * self-contained text only. {@code use ns:pkg/…} clauses across
     * packages will not resolve on the {@code push_str} path — the
     * guest export has no {@code deps/} tree.</p>
     *
     * @return {@code null} on match; the guest-side diagnostic string
     *     on mismatch.
     * @throws IllegalStateException if the instance handle is stale,
     *     the expected WIT is unparseable / has no unique world, or
     *     the guest blob predates the export.
     */
    public String instanceVerifyWorld(long instanceHandle, String expectedWit) {
        if (wasmcmInstanceVerifyWorld == null) {
            throw new IllegalStateException(
                    "wasmcm_instance_verify_world: guest blob does not export this symbol "
                            + "(pre-`bindgen 2.x` follow-on build) — rebuild wasmcm-runtime-guest "
                            + "from wasm-cm main");
        }
        byte[] wit = expectedWit.getBytes(java.nio.charset.StandardCharsets.UTF_8);
        int witPtr = wit.length == 0 ? 0 : alloc(wit.length, 1);
        try {
            if (wit.length > 0) {
                memory.write(witPtr, wit);
            }
            int errPtr = alloc(16, 4);
            try {
                zero(errPtr, 16);
                long[] r = wasmcmInstanceVerifyWorld.apply(
                        instanceHandle, (long) witPtr, (long) wit.length, (long) errPtr);
                int rc = (int) (r[0] & 0xFFFFFFFFL);
                if (rc == HOST_OK) {
                    return null;
                }
                // Read the diagnostic the guest wrote to the err slot,
                // matching `checkGuestErr` but returning the message
                // rather than throwing — mismatches are the primary
                // successful outcome of this export.
                int tag = memory.readInt(errPtr);
                int payloadLen = memory.readInt(errPtr + 4);
                int payloadPtr = memory.readInt(errPtr + 8);
                String msg = "";
                if (payloadLen > 0 && payloadPtr != 0) {
                    byte[] mb = memory.readBytes(payloadPtr, payloadLen);
                    msg = new String(mb, java.nio.charset.StandardCharsets.UTF_8);
                }
                if (tag == HOST_ERR_INVALID_HANDLE) {
                    throw new IllegalStateException(
                            "wasmcm_instance_verify_world: "
                                    + (msg.isEmpty() ? "invalid instance handle" : msg));
                }
                return msg.isEmpty()
                        ? "wasmcm_instance_verify_world: mismatch (tag=" + tag + ")"
                        : msg;
            } finally {
                free(errPtr, 16);
            }
        } finally {
            if (witPtr != 0) {
                free(witPtr, wit.length);
            }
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
        h.put("host_instantiate_with_imports", this::hostInstantiateWithImports);
        h.put("host_instance_export_func", this::hostInstanceExportFunc);
        h.put("host_instance_export_memory", this::hostInstanceExportMemory);
        h.put("host_call", this::hostCall);
        h.put("host_memory_read", this::hostMemoryRead);
        h.put("host_memory_write", this::hostMemoryWrite);
        h.put("wasmcm_host_call", this::wasmcmHostCall);
        h.put("host_create_host_func", this::hostCreateHostFunc);
        // Wall-27b two-tier dispatch stub. JVM has no native suspender;
        // the suspending mint delegates to the sync body.
        h.put("host_create_host_func_suspending", this::hostCreateHostFunc);
        h.put("host_module_imports_count", this::hostModuleImportsCount);
        h.put("host_module_exports_count", this::hostModuleExportsCount);
        h.put("host_module_import_at", this::hostModuleImportAt);
        h.put("host_module_export_at", this::hostModuleExportAt);
        return h;
    }

    private WasmFunctionHandle trapUnimplemented(String name) {
        return (Instance inst, long... args) -> {
            throw new WasmEngineException(
                    "wasmcm-runtime-guest reached unimplemented host import env." + name);
        };
    }

    /**
     * Trap-on-call stub for a wit-bindgen scaffold import from
     * {@code [export]wasmos:host/*}. Reaching one of these on the raw-extern
     * path means someone drove the guest through its WIT resource
     * constructor — which the raw-extern path does not use — and the
     * scaffold's canonical-ABI resource-table helper fired. Surface a clean
     * diagnostic naming the specific import so the miswiring is obvious.
     *
     * <p>ADR-008 §Consequences on the raw-extern surface: unchanged.
     * These stubs only exist to make the module link when it carries the
     * additive wit-bindgen scaffold exports; they are never called on the
     * raw-extern path in practice.</p>
     */
    private WasmFunctionHandle witScaffoldStub(String module, String name) {
        return (Instance inst, long... args) -> {
            throw new WasmEngineException(
                    "wasmcm-runtime-guest reached wit-bindgen scaffold import "
                            + module + "." + name
                            + " via the raw-extern loader path — this loader does not "
                            + "drive the wasmos:host/embedder-api WIT resource "
                            + "constructors. Use the WIT-native path (componentized "
                            + "blob loaded through webassembly4j's Component surface, "
                            + "e.g. wasmtime4j-provider) if you want the WIT export "
                            + "wire.");
        };
    }

    private WasmFunctionHandle trapUnimplementedWit(String module, String name) {
        return (Instance inst, long... args) -> {
            throw new WasmEngineException(
                    "wasmcm-runtime-guest asked for unimplemented WIT import "
                            + module + "." + name
                            + " (Phase 2C only wires the primitives the runtime-guest "
                            + "actually reaches in the sandwich fixture; more can be "
                            + "wired incrementally as workloads demand)");
        };
    }

    // =====================================================================
    // ADR-010 Phase 2C — WIT-native import handlers.
    //
    // Each handler binds a `wasmos:host/transport@0.1.0` or
    // `wasmos:host/embedder-callbacks@0.1.0` import at the core-Wasm
    // level, decoding Canonical-ABI-shaped arguments (list<u8> ->
    // (ptr, len); string -> (ptr, len); u64 handles verbatim) and
    // writing `result<T, error>` returns into a caller-supplied ret
    // area passed as the trailing i32 parameter.
    //
    // Ret area layouts (wit-bindgen 0.36 for wasm32):
    //   result<u64, error>       : 24 bytes  (disc@0, pad, body@8)
    //   result<u32, error>       : 20 bytes  (disc@0, body@4)
    //   result<f32, error>       : 20 bytes  (disc@0, body@4)
    //   result<f64, error>       : 24 bytes  (disc@0, pad, body@8)
    //   result<_,   error>       : 20 bytes  (disc@0, err-body@4)
    //   result<list<u8>, error>  : 20 bytes  (disc@0, body@4)
    //   result<list<u8>, string> : 12 bytes  (disc@0, body@4)
    //
    // `error = { tag: u32, message: string, trap-subtag: u32 }` is a
    // 16-byte struct: tag@0, msg_ptr@4, msg_len@8, trap_subtag@12.
    // Strings that live in the ret area (message, list contents) are
    // allocated inside the guest via `cabi_realloc`.
    // =====================================================================

    private Map<String, WasmFunctionHandle> buildTransportImportHandlers() {
        Map<String, WasmFunctionHandle> h = new HashMap<>();
        h.put("host-compile", this::witHostCompile);
        h.put("host-instantiate", this::witHostInstantiate);
        h.put("host-instantiate-with-imports", this::witHostInstantiateWithImports);
        h.put("host-instance-export-func", this::witHostInstanceExportFunc);
        h.put("host-instance-export-memory", this::witHostInstanceExportMemory);
        h.put("host-instance-export-table", this::witHostInstanceExportTable);
        h.put("host-call", this::witHostCall);
        h.put("host-create-host-func", this::witHostCreateHostFunc);
        h.put("host-create-host-func-suspending", this::witHostCreateHostFunc);
        h.put("host-memory-read", this::witHostMemoryRead);
        h.put("host-memory-write", this::witHostMemoryWrite);
        h.put("host-module-imports-count", this::witHostModuleImportsCount);
        h.put("host-module-import-at", this::witHostModuleImportAt);
        h.put("host-func-type-size", this::witHostFuncTypeSize);
        h.put("host-func-type-of", this::witHostFuncTypeOf);
        return h;
    }

    private Map<String, WasmFunctionHandle> buildEmbedderCallbacksImportHandlers() {
        Map<String, WasmFunctionHandle> h = new HashMap<>();
        h.put("host-call", this::witEmbedderCallbacksHostCall);
        return h;
    }

    // ----- cabi_realloc helper --------------------------------------------

    /** Allocate {@code size} bytes with {@code align} inside the guest
     * via {@code cabi_realloc(0, 0, align, size)}. Returns 0 on OOM. */
    private int guestAlloc(int size, int align) {
        if (size == 0) {
            return 0;
        }
        if (cabiRealloc == null) {
            throw new WasmEngineException(
                    "wasmcm-runtime-guest exposes no `cabi_realloc` export; ADR-010 "
                            + "Phase 2A WIT import handlers require it to synthesise "
                            + "list<u8> / string return values in guest memory");
        }
        long[] r = cabiRealloc.apply(0L, 0L, (long) align, (long) size);
        return (int) (r[0] & 0xFFFFFFFFL);
    }

    // ----- Canonical-ABI error / result writers ---------------------------

    private static int witErrTagOfKind(Error.Kind kind) {
        switch (kind) {
            case MALFORMED: return HOST_ERR_MALFORMED;
            case INVALID: return HOST_ERR_INVALID;
            case UNLINKABLE: return HOST_ERR_UNLINKABLE;
            case UNINSTANTIABLE: return HOST_ERR_UNINSTANTIABLE;
            case COMPILE: return HOST_ERR_COMPILE;
            case TRAP: return HOST_ERR_TRAP;
            case UNSUPPORTED_FEATURE: return HOST_ERR_UNSUPPORTED;
            case INVALID_HANDLE: return HOST_ERR_INVALID_HANDLE;
            case IO: return HOST_ERR_IO;
            default: return HOST_ERR_IO;
        }
    }

    private static int trapSubtagOfError(Error err) {
        if (err.kind() != Error.Kind.TRAP) {
            return 0;
        }
        TrapCode tc = err.trap();
        if (tc == null) return 0;
        switch (tc.kind()) {
            case UNREACHABLE: return 0;
            case MEMORY_OUT_OF_BOUNDS: return 1;
            case TABLE_OUT_OF_BOUNDS: return 2;
            case INDIRECT_CALL_TYPE_MISMATCH: return 3;
            case INTEGER_DIVIDE_BY_ZERO: return 4;
            case INTEGER_OVERFLOW: return 5;
            case INVALID_CONVERSION_TO_INTEGER: return 6;
            case NULL_REFERENCE: return 7;
            case CAST_FAILURE: return 8;
            case STACK_OVERFLOW: return 9;
            case INTERRUPTED: return 10;
            default: return 11;
        }
    }

    /** Write a 16-byte error record at {@code recordPtr}:
     * {@code tag(u32) | msg_ptr(u32) | msg_len(u32) | trap_subtag(u32)}. */
    private void writeWitErrorRecord(int recordPtr, int tag, String msg, int trapSubtag) {
        int msgPtr = 0;
        int msgLen = 0;
        if (msg != null && !msg.isEmpty()) {
            byte[] bytes = msg.getBytes(java.nio.charset.StandardCharsets.UTF_8);
            int p = guestAlloc(bytes.length, 1);
            if (p != 0) {
                memory.write(p, bytes);
                msgPtr = p;
                msgLen = bytes.length;
            }
        }
        memory.writeI32(recordPtr, tag);
        memory.writeI32(recordPtr + 4, msgPtr);
        memory.writeI32(recordPtr + 8, msgLen);
        memory.writeI32(recordPtr + 12, trapSubtag);
    }

    /** Write disc=1 + error record into ret area:
     * disc byte at ret_ptr, error record at ret_ptr+bodyOffset. */
    private void writeResultErr(
            int retPtr, int bodyOffset, int tag, String msg, int trapSubtag) {
        memory.writeI32(retPtr, 1);
        writeWitErrorRecord(retPtr + bodyOffset, tag, msg, trapSubtag);
    }

    private void writeResultErrFromError(int retPtr, int bodyOffset, Error err) {
        writeResultErr(
                retPtr, bodyOffset,
                witErrTagOfKind(err.kind()),
                err.message(),
                trapSubtagOfError(err));
    }

    /** Write disc=0 (ok) at ret_ptr. Caller writes body separately. */
    private void writeResultOkDisc(int retPtr) {
        memory.writeI32(retPtr, 0);
    }

    private void writeInvalidHandleErr(int retPtr, int bodyOffset, String site) {
        memory.writeI32(retPtr, 1);
        writeWitErrorRecord(
                retPtr + bodyOffset, HOST_ERR_INVALID_HANDLE, site + ": invalid handle", 0);
    }

    // ----- Transport handlers ---------------------------------------------

    // host-compile: func(bytes: list<u8>) -> result<module-handle, error>
    // wire: (i32 bytes_ptr, i32 bytes_len, i32 ret_ptr); ret area 24B; body@8
    private long[] witHostCompile(Instance inst, long... args) {
        int bytesPtr = (int) args[0];
        int bytesLen = (int) args[1];
        int retPtr = (int) args[2];
        byte[] bytes = bytesLen == 0 ? new byte[0] : memory.readBytes(bytesPtr, bytesLen);
        try {
            ModuleHandle mh = adapter.compile(bytes);
            long raw = handleToRaw(mh.handle());
            modulesByRaw.put(raw, mh);
            writeResultOkDisc(retPtr);
            memory.writeLong(retPtr + 8, raw);
        } catch (Error.Thrown e) {
            writeResultErrFromError(retPtr, 8, e.error());
        }
        return new long[0];
    }

    // host-instantiate: func(module-handle: u64) -> result<instance-handle, error>
    // wire: (i64 module_handle, i32 ret_ptr); ret area 24B; body@8
    private long[] witHostInstantiate(Instance inst, long... args) {
        long mhRaw = args[0];
        int retPtr = (int) args[1];
        ModuleHandle mh = modulesByRaw.get(mhRaw);
        if (mh == null) {
            writeInvalidHandleErr(retPtr, 8, "host-instantiate");
            return new long[0];
        }
        try {
            InstanceHandle ih = adapter.instantiate(mh, java.util.Collections.emptyList());
            long raw = handleToRaw(ih.handle());
            instancesByRaw.put(raw, ih);
            writeResultOkDisc(retPtr);
            memory.writeLong(retPtr + 8, raw);
        } catch (Error.Thrown e) {
            writeResultErrFromError(retPtr, 8, e.error());
        }
        return new long[0];
    }

    // host-instantiate-with-imports:
    //   func(mh: module-handle, imports-frame: list<u8>) -> result<instance-handle, error>
    // wire: (i64 mh, i32 frame_ptr, i32 frame_len, i32 ret_ptr); ret area 24B; body@8
    private long[] witHostInstantiateWithImports(Instance inst, long... args) {
        long mhRaw = args[0];
        int framePtr = (int) args[1];
        int frameLen = (int) args[2];
        int retPtr = (int) args[3];
        ModuleHandle mh = modulesByRaw.get(mhRaw);
        if (mh == null) {
            writeInvalidHandleErr(retPtr, 8, "host-instantiate-with-imports");
            return new long[0];
        }
        List<ExternImport> imports;
        try {
            imports = decodeImportsFrame(framePtr, frameLen);
        } catch (IllegalStateException e) {
            writeResultErr(retPtr, 8, HOST_ERR_INVALID, e.getMessage(), 0);
            return new long[0];
        }
        try {
            InstanceHandle ih = adapter.instantiate(mh, imports);
            long raw = handleToRaw(ih.handle());
            instancesByRaw.put(raw, ih);
            writeResultOkDisc(retPtr);
            memory.writeLong(retPtr + 8, raw);
        } catch (Error.Thrown e) {
            writeResultErrFromError(retPtr, 8, e.error());
        }
        return new long[0];
    }

    // host-instance-export-func:
    //   func(ih: instance-handle, name: string) -> result<func-handle, error>
    // wire: (i64 ih, i32 name_ptr, i32 name_len, i32 ret_ptr); ret area 24B; body@8
    private long[] witHostInstanceExportFunc(Instance inst, long... args) {
        long ihRaw = args[0];
        int namePtr = (int) args[1];
        int nameLen = (int) args[2];
        int retPtr = (int) args[3];
        InstanceHandle ih = instancesByRaw.get(ihRaw);
        if (ih == null) {
            writeInvalidHandleErr(retPtr, 8, "host-instance-export-func");
            return new long[0];
        }
        String name = readString(namePtr, nameLen);
        try {
            Optional<FuncHandle> f = adapter.instanceExportFunc(ih, name);
            long raw = 0L;
            if (f.isPresent()) {
                raw = handleToRaw(f.get().handle());
                funcsByRaw.put(raw, f.get());
            }
            // Note: raw-extern wire treated `f.isEmpty()` as ok+0; the
            // WIT wire returns ok(0) too — the caller checks the handle
            // (0 == not present) rather than the discriminant here.
            writeResultOkDisc(retPtr);
            memory.writeLong(retPtr + 8, raw);
        } catch (Error.Thrown e) {
            writeResultErrFromError(retPtr, 8, e.error());
        }
        return new long[0];
    }

    // host-instance-export-memory:
    //   func(ih: instance-handle, name: string) -> result<memory-handle, error>
    // wire: (i64 ih, i32 name_ptr, i32 name_len, i32 ret_ptr); ret area 24B; body@8
    private long[] witHostInstanceExportMemory(Instance inst, long... args) {
        long ihRaw = args[0];
        int namePtr = (int) args[1];
        int nameLen = (int) args[2];
        int retPtr = (int) args[3];
        InstanceHandle ih = instancesByRaw.get(ihRaw);
        if (ih == null) {
            writeInvalidHandleErr(retPtr, 8, "host-instance-export-memory");
            return new long[0];
        }
        String name = readString(namePtr, nameLen);
        try {
            Optional<MemoryHandle> m = adapter.instanceExportMemory(ih, name);
            long raw = 0L;
            if (m.isPresent()) {
                raw = handleToRaw(m.get().handle());
                memoriesByRaw.put(raw, m.get());
            }
            writeResultOkDisc(retPtr);
            memory.writeLong(retPtr + 8, raw);
        } catch (Error.Thrown e) {
            writeResultErrFromError(retPtr, 8, e.error());
        }
        return new long[0];
    }

    // host-instance-export-table:
    //   func(ih: instance-handle, name: string) -> result<table-handle, error>
    // wire: (i64 ih, i32 name_ptr, i32 name_len, i32 ret_ptr); ret area 24B; body@8
    // Mirror of witHostInstanceExportFunc / witHostInstanceExportMemory — the
    // only wire difference is the resource type. Reached when adapter-wasm-cm's
    // bag-of-exports form re-projects a CoreTable through the componentized
    // runtime-guest (M11 CoreTable wiring surfaced this import in the sandwich).
    private long[] witHostInstanceExportTable(Instance inst, long... args) {
        long ihRaw = args[0];
        int namePtr = (int) args[1];
        int nameLen = (int) args[2];
        int retPtr = (int) args[3];
        InstanceHandle ih = instancesByRaw.get(ihRaw);
        if (ih == null) {
            writeInvalidHandleErr(retPtr, 8, "host-instance-export-table");
            return new long[0];
        }
        String name = readString(namePtr, nameLen);
        try {
            Optional<TableHandle> t = adapter.instanceExportTable(ih, name);
            long raw = 0L;
            if (t.isPresent()) {
                raw = handleToRaw(t.get().handle());
                tablesByRaw.put(raw, t.get());
            }
            writeResultOkDisc(retPtr);
            memory.writeLong(retPtr + 8, raw);
        } catch (Error.Thrown e) {
            writeResultErrFromError(retPtr, 8, e.error());
        }
        return new long[0];
    }

    // host-call: func(fh: func-handle, args-frame: list<u8>)
    //   -> result<list<u8>, error>
    // wire: (i64 fh, i32 args_ptr, i32 args_len, i32 ret_ptr); ret area 20B; body@4
    private long[] witHostCall(Instance inst, long... args) {
        long fhRaw = args[0];
        int argsPtr = (int) args[1];
        int argsLen = (int) args[2];
        int retPtr = (int) args[3];
        FuncHandle fh = funcsByRaw.get(fhRaw);
        if (fh == null) {
            writeInvalidHandleErr(retPtr, 4, "host-call");
            return new long[0];
        }
        List<Value> callArgs = decodeCallFrame(argsPtr, argsLen);
        try {
            List<Value> results = adapter.call(fh, callArgs);
            // Encode results as the value frame the guest's codec
            // decodes back on the other side.
            int resultLen = 4 + 24 * results.size();
            int resultPtr = guestAlloc(resultLen, 8);
            if (resultPtr == 0 && resultLen != 0) {
                memory.writeI32(retPtr, 1);
                writeWitErrorRecord(retPtr + 4, HOST_ERR_IO,
                        "host-call: cabi_realloc failed for result frame", 0);
                return new long[0];
            }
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
            writeResultOkDisc(retPtr);
            memory.writeI32(retPtr + 4, resultPtr);
            memory.writeI32(retPtr + 8, resultLen);
        } catch (Error.Thrown e) {
            writeResultErrFromError(retPtr, 4, e.error());
        }
        return new long[0];
    }

    // host-create-host-func:
    //   func(callback-id: u64, ty: list<u8>) -> result<func-handle, error>
    // wire: (i64 cb_id, i32 ty_ptr, i32 ty_len, i32 ret_ptr); ret area 24B; body@8
    private long[] witHostCreateHostFunc(Instance inst, long... args) {
        long callbackId = args[0];
        int tyPtr = (int) args[1];
        int tyLen = (int) args[2];
        int retPtr = (int) args[3];
        if (wasmcmDispatchHostFunc == null) {
            memory.writeI32(retPtr, 1);
            writeWitErrorRecord(retPtr + 8, HOST_ERR_UNSUPPORTED,
                    "guest blob does not export wasmcm_dispatch_host_func", 0);
            return new long[0];
        }
        FuncType type;
        try {
            type = decodeFuncType(tyPtr, tyLen);
        } catch (RuntimeException e) {
            memory.writeI32(retPtr, 1);
            writeWitErrorRecord(retPtr + 8, HOST_ERR_INVALID,
                    "host-create-host-func: malformed type descriptor: " + e.getMessage(), 0);
            return new long[0];
        }
        ExportFunction trampoline = buildHostFuncTrampoline(callbackId, type);
        try {
            FuncHandle fh = adapter.createHostFunc(type, trampoline);
            long raw = handleToRaw(fh.handle());
            funcsByRaw.put(raw, fh);
            writeResultOkDisc(retPtr);
            memory.writeLong(retPtr + 8, raw);
        } catch (Error.Thrown e) {
            writeResultErrFromError(retPtr, 8, e.error());
        }
        return new long[0];
    }

    // host-memory-read:
    //   func(mh: memory-handle, offset: u64, length: u64)
    //     -> result<list<u8>, error>
    // wire: (i64 mh, i64 offset, i64 length, i32 ret_ptr); ret area 20B; body@4
    private long[] witHostMemoryRead(Instance inst, long... args) {
        long mhRaw = args[0];
        long offset = args[1];
        long length = args[2];
        int retPtr = (int) args[3];
        MemoryHandle mh = memoriesByRaw.get(mhRaw);
        if (mh == null) {
            writeInvalidHandleErr(retPtr, 4, "host-memory-read");
            return new long[0];
        }
        try {
            byte[] bytes = adapter.memoryRead(mh, offset, length);
            int listPtr = 0;
            if (bytes.length > 0) {
                listPtr = guestAlloc(bytes.length, 1);
                if (listPtr == 0) {
                    memory.writeI32(retPtr, 1);
                    writeWitErrorRecord(retPtr + 4, HOST_ERR_IO,
                            "host-memory-read: cabi_realloc failed", 0);
                    return new long[0];
                }
                memory.write(listPtr, bytes);
            }
            writeResultOkDisc(retPtr);
            memory.writeI32(retPtr + 4, listPtr);
            memory.writeI32(retPtr + 8, bytes.length);
        } catch (Error.Thrown e) {
            writeResultErrFromError(retPtr, 4, e.error());
        }
        return new long[0];
    }

    // host-memory-write:
    //   func(mh: memory-handle, offset: u64, src: list<u8>) -> result<_, error>
    // wire: (i64 mh, i64 offset, i32 src_ptr, i32 src_len, i32 ret_ptr);
    // ret area 20B; err body@4
    private long[] witHostMemoryWrite(Instance inst, long... args) {
        long mhRaw = args[0];
        long offset = args[1];
        int srcPtr = (int) args[2];
        int srcLen = (int) args[3];
        int retPtr = (int) args[4];
        MemoryHandle mh = memoriesByRaw.get(mhRaw);
        if (mh == null) {
            writeInvalidHandleErr(retPtr, 4, "host-memory-write");
            return new long[0];
        }
        try {
            byte[] bytes = srcLen == 0 ? new byte[0] : memory.readBytes(srcPtr, srcLen);
            adapter.memoryWrite(mh, offset, bytes);
            writeResultOkDisc(retPtr);
        } catch (Error.Thrown e) {
            writeResultErrFromError(retPtr, 4, e.error());
        }
        return new long[0];
    }

    // host-module-imports-count: func(mh: module-handle) -> u32
    // wire: (i64 mh) -> i32
    private long[] witHostModuleImportsCount(Instance inst, long... args) {
        long mhRaw = args[0];
        ModuleHandle mh = modulesByRaw.get(mhRaw);
        if (mh == null) {
            return new long[] { 0L };
        }
        return new long[] { (long) adapter.moduleImports(mh).size() };
    }

    // host-module-import-at: func(mh: module-handle, index: u32) -> list<u8>
    // wire: (i64 mh, i32 index, i32 ret_ptr); ret area 8B (ptr, len)
    private long[] witHostModuleImportAt(Instance inst, long... args) {
        long mhRaw = args[0];
        int index = (int) args[1];
        int retPtr = (int) args[2];
        ModuleHandle mh = modulesByRaw.get(mhRaw);
        if (mh == null) {
            memory.writeI32(retPtr, 0);
            memory.writeI32(retPtr + 4, 0);
            return new long[0];
        }
        List<HostEngine.Pair<ImportKey, ExternalType>> list = adapter.moduleImports(mh);
        if (index < 0 || index >= list.size()) {
            memory.writeI32(retPtr, 0);
            memory.writeI32(retPtr + 4, 0);
            return new long[0];
        }
        HostEngine.Pair<ImportKey, ExternalType> row = list.get(index);
        byte[] bytes = encodeImportDescriptor(row.first(), row.second());
        int p = guestAlloc(bytes.length, 1);
        if (p == 0) {
            memory.writeI32(retPtr, 0);
            memory.writeI32(retPtr + 4, 0);
            return new long[0];
        }
        memory.write(p, bytes);
        memory.writeI32(retPtr, p);
        memory.writeI32(retPtr + 4, bytes.length);
        return new long[0];
    }

    // host-func-type-size: func(fh: func-handle) -> u32
    // wire: (i64 fh) -> i32.  Returns 0 on missing / stale handle
    // (matches the raw-extern lane's `host_func_type_size == 0`
    // sentinel documented in `wit/wasmos-host/transport.wit`).
    private long[] witHostFuncTypeSize(Instance inst, long... args) {
        long fhRaw = args[0];
        FuncHandle fh = funcsByRaw.get(fhRaw);
        if (fh == null) {
            return new long[] { 0L };
        }
        FuncType ft = adapter.funcTypeOf(fh);
        // Layout: `u32 params_len | u32 results_len | u8[params_len] | u8[results_len]`
        int size = 8 + ft.params().size() + ft.results().size();
        return new long[] { (long) size };
    }

    // host-func-type-of: func(fh: func-handle) -> list<u8>
    // wire: (i64 fh, i32 ret_ptr); ret area 8B (ptr, len).  Empty on
    // missing / stale handle.
    private long[] witHostFuncTypeOf(Instance inst, long... args) {
        long fhRaw = args[0];
        int retPtr = (int) args[1];
        FuncHandle fh = funcsByRaw.get(fhRaw);
        if (fh == null) {
            memory.writeI32(retPtr, 0);
            memory.writeI32(retPtr + 4, 0);
            return new long[0];
        }
        FuncType ft = adapter.funcTypeOf(fh);
        byte[] bytes = encodeFuncType(ft);
        int p = guestAlloc(bytes.length, 1);
        if (p == 0) {
            memory.writeI32(retPtr, 0);
            memory.writeI32(retPtr + 4, 0);
            return new long[0];
        }
        memory.write(p, bytes);
        memory.writeI32(retPtr, p);
        memory.writeI32(retPtr + 4, bytes.length);
        return new long[0];
    }

    // Encode a FuncType per the layout the raw-extern lane's
    // `host_func_type_of` writes and the guest-side `decodeFuncType`
    // reads: `u32 params_len | u32 results_len | u8[params_len] |
    // u8[results_len]`.  Tag bytes are the HOST_VT_* constants.
    private static byte[] encodeFuncType(FuncType ft) {
        int paramsLen = ft.params().size();
        int resultsLen = ft.results().size();
        byte[] out = new byte[8 + paramsLen + resultsLen];
        // params_len LE.
        out[0] = (byte) (paramsLen & 0xFF);
        out[1] = (byte) ((paramsLen >>> 8) & 0xFF);
        out[2] = (byte) ((paramsLen >>> 16) & 0xFF);
        out[3] = (byte) ((paramsLen >>> 24) & 0xFF);
        // results_len LE.
        out[4] = (byte) (resultsLen & 0xFF);
        out[5] = (byte) ((resultsLen >>> 8) & 0xFF);
        out[6] = (byte) ((resultsLen >>> 16) & 0xFF);
        out[7] = (byte) ((resultsLen >>> 24) & 0xFF);
        for (int i = 0; i < paramsLen; i++) {
            out[8 + i] = (byte) valTypeTag(ft.params().get(i));
        }
        for (int i = 0; i < resultsLen; i++) {
            out[8 + paramsLen + i] = (byte) valTypeTag(ft.results().get(i));
        }
        return out;
    }

    // ----- Embedder-callbacks handler ------------------------------------

    // host-call:
    //   func(provider-handle: u32, func-idx: u32, args: list<u8>)
    //     -> result<list<u8>, string>
    // wire: (i32 provider, i32 func, i32 args_ptr, i32 args_len, i32 ret_ptr);
    // ret area 12B — disc@0, body@4 (list ptr+len)
    private long[] witEmbedderCallbacksHostCall(Instance inst, long... args) {
        int providerHandle = (int) args[0];
        int funcIdx = (int) args[1];
        int argsPtr = (int) args[2];
        int argsLen = (int) args[3];
        int retPtr = (int) args[4];

        HostCallbackDispatcher dispatcher = hostCallbacks.get((long) providerHandle);
        if (dispatcher == null) {
            writeEmbedderCallbackErr(
                    retPtr, "no HostCallbackDispatcher registered for providerHandle=" + providerHandle);
            return new long[0];
        }
        byte[] argFrame = argsLen == 0 ? new byte[0] : memory.readBytes(argsPtr, argsLen);
        byte[] resultFrame;
        try {
            resultFrame = dispatcher.dispatch(funcIdx, argFrame);
        } catch (HostCallbackException e) {
            writeEmbedderCallbackErr(retPtr, e.getMessage());
            return new long[0];
        }
        if (resultFrame == null) {
            resultFrame = new byte[0];
        }
        int listPtr = 0;
        if (resultFrame.length > 0) {
            listPtr = guestAlloc(resultFrame.length, 1);
            if (listPtr == 0) {
                writeEmbedderCallbackErr(
                        retPtr, "cabi_realloc failed while returning host-call result frame");
                return new long[0];
            }
            memory.write(listPtr, resultFrame);
        }
        writeResultOkDisc(retPtr);
        memory.writeI32(retPtr + 4, listPtr);
        memory.writeI32(retPtr + 8, resultFrame.length);
        return new long[0];
    }

    private void writeEmbedderCallbackErr(int retPtr, String msg) {
        memory.writeI32(retPtr, 1);
        byte[] bytes = msg == null ? new byte[0] : msg.getBytes(java.nio.charset.StandardCharsets.UTF_8);
        int strPtr = 0;
        int strLen = 0;
        if (bytes.length > 0) {
            int p = guestAlloc(bytes.length, 1);
            if (p != 0) {
                memory.write(p, bytes);
                strPtr = p;
                strLen = bytes.length;
            }
        }
        memory.writeI32(retPtr + 4, strPtr);
        memory.writeI32(retPtr + 8, strLen);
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

    // ----- host_create_host_func(u64 callback_id, u32 ty_ptr, u32 ty_len, u32 err) -> u64 -----
    //
    // Wall 8: the Rust runtime asked us to materialise a real core-engine
    // FuncHandle backed by the guest closure registered under
    // `callback_id`. Decode the func-type blob the guest wrote at
    // `(ty_ptr, ty_len)`, build a synthetic ExportFunction that
    // trampolines through the guest's `wasmcm_dispatch_host_func` export,
    // register it on the adapter, and return the raw handle.
    //
    // The guest side keeps its own callback registry keyed by
    // `callback_id`; the Java side does not consult that registry
    // itself, it just faithfully forwards `callback_id` back on every
    // trampoline invocation.
    private long[] hostCreateHostFunc(Instance inst, long... args) {
        long callbackId = args[0];
        int tyPtr = (int) args[1];
        int tyLen = (int) args[2];
        int errPtr = (int) args[3];

        if (wasmcmDispatchHostFunc == null) {
            writeErrWithMessage(
                    errPtr,
                    HOST_ERR_UNSUPPORTED,
                    "guest blob does not export wasmcm_dispatch_host_func "
                            + "(pre-Wall-8 build)");
            return new long[] { 0L };
        }
        FuncType type;
        try {
            type = decodeFuncType(tyPtr, tyLen);
        } catch (RuntimeException e) {
            writeErrWithMessage(
                    errPtr,
                    HOST_ERR_INVALID,
                    "host_create_host_func: malformed type descriptor: " + e.getMessage());
            return new long[] { 0L };
        }
        ExportFunction trampoline = buildHostFuncTrampoline(callbackId, type);
        try {
            FuncHandle fh = adapter.createHostFunc(type, trampoline);
            long raw = handleToRaw(fh.handle());
            funcsByRaw.put(raw, fh);
            return new long[] { raw };
        } catch (Error.Thrown e) {
            writeErr(errPtr, e.error());
            return new long[] { 0L };
        }
    }

    // ----- host_instantiate_with_imports(u64 mh, u32 frame_ptr, u32 frame_len, u32 err) -> u64 -----
    //
    // Wall 8: imports-aware sibling to host_instantiate. Decode the
    // frame (see wasmcm_runtime_guest::host_imports docs for wire
    // layout), map each row to an ExternImport, and drive the adapter.
    private long[] hostInstantiateWithImports(Instance inst, long... args) {
        long mhRaw = args[0];
        int framePtr = (int) args[1];
        int frameLen = (int) args[2];
        int errPtr = (int) args[3];

        ModuleHandle mh = modulesByRaw.get(mhRaw);
        if (mh == null) {
            writeErrTag(errPtr, HOST_ERR_INVALID_HANDLE);
            return new long[] { 0L };
        }
        List<ExternImport> imports;
        try {
            imports = decodeImportsFrame(framePtr, frameLen);
        } catch (IllegalStateException e) {
            writeErrWithMessage(errPtr, HOST_ERR_INVALID, e.getMessage());
            return new long[] { 0L };
        }
        try {
            InstanceHandle ih = adapter.instantiate(mh, imports);
            long raw = handleToRaw(ih.handle());
            instancesByRaw.put(raw, ih);
            return new long[] { raw };
        } catch (Error.Thrown e) {
            writeErr(errPtr, e.error());
            return new long[] { 0L };
        }
    }

    // ----- host_module_imports_count(u64 mh) -> u32 -----
    //
    // Wall 9: enumerate the compiled module's import table. Returns 0
    // on a stale / unknown handle (matches the trait's infallible
    // contract on the Rust side).
    private long[] hostModuleImportsCount(Instance inst, long... args) {
        long mhRaw = args[0];
        ModuleHandle mh = modulesByRaw.get(mhRaw);
        if (mh == null) {
            return new long[] { 0L };
        }
        List<HostEngine.Pair<ImportKey, ExternalType>> list = adapter.moduleImports(mh);
        return new long[] { (long) list.size() };
    }

    // ----- host_module_exports_count(u64 mh) -> u32 -----
    private long[] hostModuleExportsCount(Instance inst, long... args) {
        long mhRaw = args[0];
        ModuleHandle mh = modulesByRaw.get(mhRaw);
        if (mh == null) {
            return new long[] { 0L };
        }
        List<HostEngine.Pair<String, ExternalType>> list = adapter.moduleExports(mh);
        return new long[] { (long) list.size() };
    }

    // ----- host_module_import_at(u64 mh, u32 i, u32 out_ptr, u32 out_cap) -> u32 -----
    //
    // Wall 9: descriptor codec. Returns the number of bytes needed to
    // encode the ith import descriptor and writes them into (out_ptr,
    // out_cap) iff cap >= needed AND out_ptr != 0. Wire layout is
    // documented on the Rust extern declaration in
    // wasmcm_runtime_guest::host_imports.
    private long[] hostModuleImportAt(Instance inst, long... args) {
        long mhRaw = args[0];
        int index = (int) args[1];
        int outPtr = (int) args[2];
        int outCap = (int) args[3];
        ModuleHandle mh = modulesByRaw.get(mhRaw);
        if (mh == null) {
            return new long[] { 0L };
        }
        List<HostEngine.Pair<ImportKey, ExternalType>> list = adapter.moduleImports(mh);
        if (index < 0 || index >= list.size()) {
            return new long[] { 0L };
        }
        HostEngine.Pair<ImportKey, ExternalType> row = list.get(index);
        byte[] bytes = encodeImportDescriptor(row.first(), row.second());
        if (outPtr != 0 && outCap >= bytes.length) {
            memory.write(outPtr, bytes);
        }
        return new long[] { (long) bytes.length };
    }

    // ----- host_module_export_at(u64 mh, u32 i, u32 out_ptr, u32 out_cap) -> u32 -----
    private long[] hostModuleExportAt(Instance inst, long... args) {
        long mhRaw = args[0];
        int index = (int) args[1];
        int outPtr = (int) args[2];
        int outCap = (int) args[3];
        ModuleHandle mh = modulesByRaw.get(mhRaw);
        if (mh == null) {
            return new long[] { 0L };
        }
        List<HostEngine.Pair<String, ExternalType>> list = adapter.moduleExports(mh);
        if (index < 0 || index >= list.size()) {
            return new long[] { 0L };
        }
        HostEngine.Pair<String, ExternalType> row = list.get(index);
        byte[] bytes = encodeExportDescriptor(row.first(), row.second());
        if (outPtr != 0 && outCap >= bytes.length) {
            memory.write(outPtr, bytes);
        }
        return new long[] { (long) bytes.length };
    }

    /**
     * Wire-encode an import descriptor per the wall-9 layout on
     * {@code host_module_import_at}:
     * {@code u32 mod_len | u32 name_len | u32 kind | u32 payload_len |
     * u8[mod_len] | u8[name_len] | u8[payload_len]}.
     */
    private static byte[] encodeImportDescriptor(ImportKey key, ExternalType ext) {
        byte[] modBytes = key.module().getBytes(java.nio.charset.StandardCharsets.UTF_8);
        byte[] nameBytes = key.name().getBytes(java.nio.charset.StandardCharsets.UTF_8);
        int kind = externTypeKind(ext);
        byte[] payload = encodeExternPayload(ext);
        java.nio.ByteBuffer bb = java.nio.ByteBuffer
                .allocate(16 + modBytes.length + nameBytes.length + payload.length)
                .order(java.nio.ByteOrder.LITTLE_ENDIAN);
        bb.putInt(modBytes.length);
        bb.putInt(nameBytes.length);
        bb.putInt(kind);
        bb.putInt(payload.length);
        bb.put(modBytes);
        bb.put(nameBytes);
        bb.put(payload);
        return bb.array();
    }

    /**
     * Wire-encode an export descriptor per the wall-9 layout on
     * {@code host_module_export_at}.
     */
    private static byte[] encodeExportDescriptor(String name, ExternalType ext) {
        byte[] nameBytes = name.getBytes(java.nio.charset.StandardCharsets.UTF_8);
        int kind = externTypeKind(ext);
        byte[] payload = encodeExternPayload(ext);
        java.nio.ByteBuffer bb = java.nio.ByteBuffer
                .allocate(12 + nameBytes.length + payload.length)
                .order(java.nio.ByteOrder.LITTLE_ENDIAN);
        bb.putInt(nameBytes.length);
        bb.putInt(kind);
        bb.putInt(payload.length);
        bb.put(nameBytes);
        bb.put(payload);
        return bb.array();
    }

    private static int externTypeKind(ExternalType ext) {
        switch (ext.kind()) {
            case FUNC:
                return HOST_ETK_FUNC;
            case MEMORY:
                return HOST_ETK_MEMORY;
            case TABLE:
                return HOST_ETK_TABLE;
            case GLOBAL:
                return HOST_ETK_GLOBAL;
            default:
                throw new IllegalStateException("unknown extern kind " + ext.kind());
        }
    }

    /**
     * Encode the kind-specific payload for an ExternalType. Layouts:
     * see the Rust extern declaration on
     * {@code host_module_import_at} for the authoritative reference.
     */
    private static byte[] encodeExternPayload(ExternalType ext) {
        switch (ext.kind()) {
            case FUNC: {
                FuncType ft = ext.func();
                int paramsLen = ft.params().size();
                int resultsLen = ft.results().size();
                java.nio.ByteBuffer bb = java.nio.ByteBuffer
                        .allocate(8 + paramsLen + resultsLen)
                        .order(java.nio.ByteOrder.LITTLE_ENDIAN);
                bb.putInt(paramsLen);
                bb.putInt(resultsLen);
                for (ValType v : ft.params()) {
                    bb.put((byte) valTypeTag(v));
                }
                for (ValType v : ft.results()) {
                    bb.put((byte) valTypeTag(v));
                }
                return bb.array();
            }
            case MEMORY: {
                MemoryType mt = ext.memory();
                java.nio.ByteBuffer bb = java.nio.ByteBuffer.allocate(19)
                        .order(java.nio.ByteOrder.LITTLE_ENDIAN);
                bb.putLong(mt.minPages());
                bb.putLong(mt.maxPages().orElse(0L));
                bb.put((byte) (mt.maxPages().isPresent() ? 1 : 0));
                bb.put((byte) (mt.shared() ? 1 : 0));
                bb.put((byte) (mt.is64() ? 1 : 0));
                return bb.array();
            }
            case TABLE: {
                TableType tt = ext.table();
                java.nio.ByteBuffer bb = java.nio.ByteBuffer.allocate(10)
                        .order(java.nio.ByteOrder.LITTLE_ENDIAN);
                bb.put((byte) valTypeTag(tt.element()));
                bb.put((byte) (tt.max().isPresent() ? 1 : 0));
                bb.putInt(tt.min());
                bb.putInt(tt.max().orElse(0));
                return bb.array();
            }
            case GLOBAL: {
                GlobalType gt = ext.global();
                java.nio.ByteBuffer bb = java.nio.ByteBuffer.allocate(2)
                        .order(java.nio.ByteOrder.LITTLE_ENDIAN);
                bb.put((byte) valTypeTag(gt.content()));
                bb.put((byte) (gt.mutable() ? 1 : 0));
                return bb.array();
            }
            default:
                throw new IllegalStateException("unknown extern kind " + ext.kind());
        }
    }

    /**
     * Build a synthetic {@link ExportFunction} that, when invoked by
     * Endive (either through a direct {@code adapter.call} or through
     * an imported-func bind on another instance), packages its
     * {@code long[]} args into the wasmcm value-frame wire format and
     * trampolines back into the guest's {@code
     * wasmcm_dispatch_host_func} export.
     *
     * <p>The result frame the guest writes lives on its dispatch scratch
     * stack; we read it, decode into {@code long[]}, then free it via
     * {@code wasmcm_free(ptr, len)} to keep the scratch balanced.</p>
     */
    private ExportFunction buildHostFuncTrampoline(long callbackId, FuncType type) {
        return (long... rawArgs) -> {
            // Pack args into a value frame. Layout:
            //   u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } * count
            int argCount = type.params().size();
            int argFrameLen = 4 + 24 * argCount;
            int argFramePtr = argCount == 0 ? 0 : alloc(argFrameLen, 8);
            try {
                if (argCount != 0) {
                    memory.writeI32(argFramePtr, argCount);
                    int flatIdx = 0;
                    for (int i = 0; i < argCount; i++) {
                        ValType vt = type.params().get(i);
                        int tag = valTypeTag(vt);
                        long lo;
                        long hi = 0L;
                        switch (vt) {
                            case I32:
                                lo = ((long) (int) rawArgs[flatIdx++]) & 0xFFFFFFFFL;
                                break;
                            case I64:
                                lo = rawArgs[flatIdx++];
                                break;
                            case F32:
                                lo = ((long) (int) rawArgs[flatIdx++]) & 0xFFFFFFFFL;
                                break;
                            case F64:
                                lo = rawArgs[flatIdx++];
                                break;
                            case V128:
                                lo = rawArgs[flatIdx++];
                                hi = rawArgs[flatIdx++];
                                break;
                            case FUNCREF:
                            case EXTERNREF:
                                lo = rawArgs[flatIdx++];
                                break;
                            default:
                                throw new IllegalStateException(vt.name());
                        }
                        int base = argFramePtr + 4 + i * 24;
                        memory.writeI32(base, tag);
                        memory.writeI32(base + 4, 0);
                        memory.writeLong(base + 8, lo);
                        memory.writeLong(base + 16, hi);
                    }
                }
                int outPtrSlot = alloc(4, 4);
                int outLenSlot = alloc(4, 4);
                int errPtr = alloc(16, 4);
                try {
                    zero(outPtrSlot, 4);
                    zero(outLenSlot, 4);
                    zero(errPtr, 16);
                    wasmcmDispatchHostFunc.apply(
                            callbackId,
                            (long) argFramePtr,
                            (long) argFrameLen,
                            (long) outPtrSlot,
                            (long) outLenSlot,
                            (long) errPtr);
                    checkGuestErr(errPtr, "wasmcm_dispatch_host_func");
                    int resultPtr = memory.readInt(outPtrSlot);
                    int resultLen = memory.readInt(outLenSlot);
                    long[] flatResults = unpackHostFuncResults(type, resultPtr, resultLen);
                    if (resultPtr != 0 && resultLen != 0) {
                        free(resultPtr, resultLen);
                    }
                    return flatResults;
                } finally {
                    free(errPtr, 16);
                    free(outLenSlot, 4);
                    free(outPtrSlot, 4);
                }
            } finally {
                if (argFramePtr != 0) {
                    free(argFramePtr, argFrameLen);
                }
            }
        };
    }

    private long[] unpackHostFuncResults(FuncType type, int frameptr, int framelen) {
        int expected = type.results().size();
        if (expected == 0 || framelen == 0 || frameptr == 0) {
            return new long[0];
        }
        int count = memory.readInt(frameptr);
        if (count != expected) {
            throw new IllegalStateException(
                    "wasmcm_dispatch_host_func returned " + count
                            + " results but signature declared " + expected);
        }
        int flatWidth = 0;
        for (ValType vt : type.results()) {
            flatWidth += (vt == ValType.V128 ? 2 : 1);
        }
        long[] flat = new long[flatWidth];
        int flatIdx = 0;
        for (int i = 0; i < count; i++) {
            int base = frameptr + 4 + i * 24;
            long lo = memory.readLong(base + 8);
            long hi = memory.readLong(base + 16);
            ValType vt = type.results().get(i);
            switch (vt) {
                case I32:
                case F32:
                    flat[flatIdx++] = (int) lo;
                    break;
                case I64:
                case F64:
                case FUNCREF:
                case EXTERNREF:
                    flat[flatIdx++] = lo;
                    break;
                case V128:
                    flat[flatIdx++] = lo;
                    flat[flatIdx++] = hi;
                    break;
                default:
                    throw new IllegalStateException(vt.name());
            }
        }
        return flat;
    }

    /** Decode a func-type descriptor at {@code (ptr, len)} — see
     *  {@code wasmcm_runtime_guest::host_engine} for the wire layout. */
    private FuncType decodeFuncType(int ptr, int len) {
        if (len < 8) {
            throw new IllegalStateException("func-type blob too short: " + len);
        }
        int paramsLen = memory.readInt(ptr);
        int resultsLen = memory.readInt(ptr + 4);
        if (8 + paramsLen + resultsLen > len) {
            throw new IllegalStateException(
                    "func-type blob length header (" + paramsLen + " + " + resultsLen
                            + ") exceeds buffer length " + len);
        }
        List<ValType> params = new ArrayList<>(paramsLen);
        for (int i = 0; i < paramsLen; i++) {
            int tag = memory.read(ptr + 8 + i) & 0xFF;
            params.add(valTypeOfTag(tag));
        }
        List<ValType> results = new ArrayList<>(resultsLen);
        for (int i = 0; i < resultsLen; i++) {
            int tag = memory.read(ptr + 8 + paramsLen + i) & 0xFF;
            results.add(valTypeOfTag(tag));
        }
        return new FuncType(params, results);
    }

    private static ValType valTypeOfTag(int tag) {
        switch (tag) {
            case HOST_VT_I32: return ValType.I32;
            case HOST_VT_I64: return ValType.I64;
            case HOST_VT_F32: return ValType.F32;
            case HOST_VT_F64: return ValType.F64;
            case HOST_VT_V128: return ValType.V128;
            case HOST_VT_FUNCREF: return ValType.FUNCREF;
            case HOST_VT_EXTERNREF: return ValType.EXTERNREF;
            default:
                throw new IllegalStateException("unknown val-type tag " + tag);
        }
    }

    /** Decode the imports frame produced by
     *  {@code HostEngineWasm::instantiate} on a non-empty imports list.
     *  Row layout: 32 bytes each — see the Rust
     *  {@code host_instantiate_with_imports} extern for the wire format. */
    private List<ExternImport> decodeImportsFrame(int ptr, int len) {
        if (len == 0) {
            return java.util.Collections.emptyList();
        }
        if (len < 4) {
            throw new IllegalStateException("imports frame too short for count header");
        }
        int count = memory.readInt(ptr);
        int expected = 4 + 32 * count;
        if (len < expected) {
            throw new IllegalStateException(
                    "imports frame shorter than declared count implies (need " + expected + ")");
        }
        List<ExternImport> out = new ArrayList<>(count);
        for (int i = 0; i < count; i++) {
            int rowBase = ptr + 4 + i * 32;
            int modPtr = memory.readInt(rowBase);
            int modLen = memory.readInt(rowBase + 4);
            int namePtr = memory.readInt(rowBase + 8);
            int nameLen = memory.readInt(rowBase + 12);
            int kind = memory.readInt(rowBase + 16);
            long handleRaw = memory.readLong(rowBase + 24);
            String moduleStr = modLen == 0 ? "" : readString(modPtr, modLen);
            String nameStr = nameLen == 0 ? "" : readString(namePtr, nameLen);
            ImportKey key = new ImportKey(moduleStr, nameStr);
            ExternBinding binding;
            switch (kind) {
                case HOST_EBK_CORE_FUNC: {
                    FuncHandle fh = funcsByRaw.get(handleRaw);
                    if (fh == null) {
                        throw new IllegalStateException(
                                "imports frame references unknown func handle "
                                        + Long.toUnsignedString(handleRaw)
                                        + " for (" + moduleStr + ", " + nameStr + ")");
                    }
                    binding = ExternBinding.coreFunc(fh);
                    break;
                }
                case HOST_EBK_MEMORY: {
                    MemoryHandle mh = memoriesByRaw.get(handleRaw);
                    if (mh == null) {
                        throw new IllegalStateException(
                                "imports frame references unknown memory handle "
                                        + Long.toUnsignedString(handleRaw)
                                        + " for (" + moduleStr + ", " + nameStr + ")");
                    }
                    binding = ExternBinding.memory(mh);
                    break;
                }
                case HOST_EBK_TABLE: {
                    TableHandle th = tablesByRaw.get(handleRaw);
                    if (th == null) {
                        throw new IllegalStateException(
                                "imports frame references unknown table handle "
                                        + Long.toUnsignedString(handleRaw)
                                        + " for (" + moduleStr + ", " + nameStr + ")");
                    }
                    binding = ExternBinding.table(th);
                    break;
                }
                case HOST_EBK_GLOBAL:
                    // Globals are the last extern kind on this decoder;
                    // no in-tree loader produces `globalsByRaw` yet
                    // because `witHostInstanceExportGlobal` isn't
                    // wired. Surface a specific diagnostic until a
                    // guest actually requests a global binding on this
                    // adapter — that will trigger the paired
                    // export-global wiring alongside a `globalsByRaw`
                    // table populated identically to `tablesByRaw`
                    // above.
                    throw new IllegalStateException(
                            "imports frame requests global binding kind for ("
                                    + moduleStr + ", " + nameStr
                                    + ") — global bindings not yet wired on this loader "
                                    + "(pair with a `witHostInstanceExportGlobal` handler and "
                                    + "a `globalsByRaw` cache mirroring `tablesByRaw`)");
                default:
                    throw new IllegalStateException(
                            "imports frame carries unknown binding kind " + kind);
            }
            out.add(new ExternImport(key, binding));
        }
        return out;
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
        // Round-trip the adapter's message via a wasmcm_alloc'd
        // payload buffer so the guest surfaces the human-readable text
        // to callers of `checkGuestErr`, not just the tag.
        String msg = err.message();
        if (msg != null && !msg.isEmpty()) {
            writeErrWithMessage(errPtr, tag, msg);
        } else {
            writeErrTag(errPtr, tag);
        }
    }
}
