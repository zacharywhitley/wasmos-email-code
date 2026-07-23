package run.tegmentum.wasmcm.endive;

import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.LinkedHashMap;
import java.util.Map;
import org.junit.jupiter.api.Test;

/**
 * Loader-level probe: mirror the Rust {@code probe_wasi_p2_clocks}
 * flow directly through {@link WasmcmRuntimeGuestLoader}.
 *
 * <p>Wall 9 (this round) landed: the variable-length import descriptor
 * codec + the paired {@code host_module_{imports_count,import_at}} host
 * handlers are wired on both sides of the ABI. The guest's
 * {@code HostEngineWasm::module_imports} now returns real descriptors
 * so the runtime's {@code instantiate_with_ref_imports} builds a full
 * {@code ext_imports} list and Endive's linker sees every declared
 * import bound.</p>
 *
 * <p>With Wall 9 out of the way, the wasi_p2_clocks component
 * instantiates cleanly through the JVM lane — this test asserts a
 * non-zero instance handle. If a Wall 10 surfaces (e.g. an ImportedInstance::
 * Component gap, a Resource wiring gap), it will fail here with a fresh
 * diagnostic and the assertions get flipped again per the milestone
 * discipline.</p>
 */
final class WasiClocksProbeTest {

    /** Fallback path — the fixture lives in the sibling wasi-p2-rs checkout. */
    private static final Path CLOCKS = Path.of(
            System.getProperty("user.home"),
            "git/wasi-p2-rs/dist/wasi_p2_clocks.component.wasm");

    @Test
    void wasiClocksInstantiatesCleanlyThroughJvmLane() throws IOException {
        byte[] guest = WasmcmRuntimeGuestLoader.locateGuestWasmOrNull();
        assumeTrue(guest != null, "wasmcm_runtime_guest.wasm not found");
        assumeTrue(Files.isRegularFile(CLOCKS), "wasi_p2_clocks fixture missing: " + CLOCKS);
        byte[] bytes = Files.readAllBytes(CLOCKS);

        WasmcmRuntimeGuestLoader loader = new WasmcmRuntimeGuestLoader(guest);
        long componentHandle = loader.parseComponent(bytes);
        assertNotEquals(0L, componentHandle, "parseComponent should succeed");

        // Register every interface the component imports — matches the
        // Rust probe's imports map. wasi:io/poll@0.2.3 is a
        // resource-type-only import in this component (num_funcs=0);
        // we still register a dispatcher so the guest's cross-check
        // against the provider table succeeds.
        long primsHandle = loader.registerHostProvider("wasip2:host/primitives@0.1.0", 3);
        long pollHandle = loader.registerHostProvider("wasi:io/poll@0.2.3", 0);
        assertNotEquals(0L, primsHandle);
        assertNotEquals(0L, pollHandle);

        loader.registerHostCallback(primsHandle, (funcIdx, argFrame) -> new byte[0]);
        loader.registerHostCallback(pollHandle, (funcIdx, argFrame) -> new byte[0]);

        Map<String, Long> imports = new LinkedHashMap<>();
        imports.put("wasip2:host/primitives@0.1.0", primsHandle);
        imports.put("wasi:io/poll@0.2.3", pollHandle);

        // Wall 9 cleared: module_imports introspection is wired, so
        // the runtime's instantiate_with_ref_imports builds a full
        // ext_imports list from the compiled module's declared imports
        // and Endive's linker successfully binds every row. A non-zero
        // handle is the exit criterion — mirrors the Rust probe's
        // "walks through without bailing" assertion.
        long instanceHandle = loader.instantiateWithImports(componentHandle, imports);
        assertNotEquals(
                0L,
                instanceHandle,
                "wasi_p2_clocks should instantiate cleanly after Wall 9");
    }
}
