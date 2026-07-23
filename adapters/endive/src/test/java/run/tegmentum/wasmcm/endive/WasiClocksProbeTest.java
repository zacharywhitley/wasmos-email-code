package run.tegmentum.wasmcm.endive;

import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.LinkedHashMap;
import java.util.Map;
import org.junit.jupiter.api.Test;

/**
 * Loader-level probe: mirror the Rust {@code probe_wasi_p2_clocks}
 * flow directly through {@link WasmcmRuntimeGuestLoader} to pin down
 * the JVM lane's honest wall.
 *
 * <p>Wall 8 (this round) landed:
 * {@code HostEngineWasm::create_host_func} now overrides the trait
 * default and mints a real core-engine {@link FuncHandle} via a new
 * {@code env.host_create_host_func} extern + companion
 * {@code wasmcm_dispatch_host_func} export. The paired
 * {@code HostEngineWasm::instantiate} extension serialises CoreFunc /
 * Memory / Table / Global handle bindings through
 * {@code env.host_instantiate_with_imports}.</p>
 *
 * <p>With Wall 8 out of the way, the JVM sandwich now advances into
 * Wall 9 — {@code HostEngineWasm::module_imports} at
 * {@code crates/wasmcm-runtime-guest/src/host_engine.rs:262} still
 * returns an empty vector (the variable-length import-descriptor
 * codec is not yet wired on either side of the extern). The runtime's
 * {@code instantiate_with_ref_imports} at
 * {@code crates/wasmcm-runtime/src/lib.rs:828} therefore builds an
 * empty {@code ext_imports} for a target module that actually
 * declares imports, and the Java adapter's own linker step surfaces
 * that mismatch as
 * {@code HOST_ERR_UNLINKABLE: "missing import: <mod>.<name>"}. When
 * the module_imports introspection lands, flip the assertion to
 * {@code assertNotEquals(0L, instance)} and add a full-export walk.</p>
 */
final class WasiClocksProbeTest {

    /** Fallback path — the fixture lives in the sibling wasi-p2-rs checkout. */
    private static final Path CLOCKS = Path.of(
            System.getProperty("user.home"),
            "git/wasi-p2-rs/dist/wasi_p2_clocks.component.wasm");

    @Test
    void hostEngineWasmReachesWall9ModuleImportsIntrospection() throws IOException {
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

        // Wall 8 cleared: `create_host_func` succeeds and the runtime
        // synthesises the callback-backed FuncHandle. The next wall
        // (Wall 9) is the missing module_imports introspection —
        // surfaces as HOST_ERR_UNLINKABLE (tag=3) with a "missing
        // import: <interface>.<name>" message coming out of Endive's
        // own linker.
        IllegalStateException ex = assertThrows(
                IllegalStateException.class,
                () -> loader.instantiateWithImports(componentHandle, imports),
                "instantiation should fail at Wall 9 (module_imports introspection "
                        + "not yet wired)");
        String msg = ex.getMessage();
        assertTrue(
                msg != null && msg.contains("tag=3"),
                "expected tag=3 (HOST_ERR_UNLINKABLE) but was: " + msg);
        assertTrue(
                msg.contains("missing import:"),
                "expected 'missing import' wall from the linker but was: " + msg);
        // The specific interface name in the message is a strong signal
        // Wall 8 actually worked: the runtime got as far as materialising
        // the CoreFunc binding it wanted to hand in, then discovered the
        // module wants an import the empty `module_imports` stub can't
        // enumerate.
        assertTrue(
                msg.contains("wasip2:host/primitives")
                        || msg.contains("wasi:io/poll"),
                "expected the missing-import message to name a wasi_p2 interface "
                        + "(confirming we walked past the create_host_func wall); was: "
                        + msg);
    }
}
