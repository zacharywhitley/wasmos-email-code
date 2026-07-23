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
 * <p>Where the sibling Rust probe passes cleanly by wiring a
 * {@code WasmtimeCoreEngine} through
 * {@code Runtime::instantiate_with_imports}, the JVM sandwich routes
 * through {@code wasmcm_runtime_guest::host_engine::HostEngineWasm} —
 * the extern-C-backed {@link wasmcm_host_api::HostEngine} the runtime
 * calls from inside the guest wasm. That impl does <em>not</em>
 * override {@code create_host_func} (see
 * {@code crates/wasmcm-runtime-guest/src/host_engine.rs} — no matching
 * fn; the trait default in
 * {@code crates/wasmcm-host-api/src/engine.rs:271} returns
 * {@code Error::UnsupportedFeature("adapter does not implement
 * create_host_func")}). The Rust runtime hits this at
 * {@code crates/wasmcm-runtime/src/lib.rs:2114} inside
 * {@code Runtime::mint_host_callback_handle} while synthesising the
 * canon-lower ⇒ {@code ImportedInstance::HostCallback} core-func
 * bridge — before the extern {@code wasmcm_host_call} return path is
 * ever exercised.</p>
 *
 * <p>This test locks in that honest wall — if a future change to
 * {@code HostEngineWasm} implements {@code create_host_func} (plus
 * the paired {@code instantiate}-with-func-imports plumbing on both
 * the guest-Rust and Java sides), it will flip loudly.</p>
 */
final class WasiClocksProbeTest {

    /** Fallback path — the fixture lives in the sibling wasi-p2-rs checkout. */
    private static final Path CLOCKS = Path.of(
            System.getProperty("user.home"),
            "git/wasi-p2-rs/dist/wasi_p2_clocks.component.wasm");

    @Test
    void hostEngineWasmDoesNotYetImplementCreateHostFunc() throws IOException {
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

        IllegalStateException ex = assertThrows(
                IllegalStateException.class,
                () -> loader.instantiateWithImports(componentHandle, imports),
                "instantiation should still fail — HostEngineWasm cannot mint the "
                        + "callback-backed FuncHandle a HostCallback import requires");
        String msg = ex.getMessage();
        // tag=7 == HOST_ERR_UNSUPPORTED. The message text mirrors the
        // default HostEngine::create_host_func impl at
        // crates/wasmcm-host-api/src/engine.rs:271-278.
        assertTrue(
                msg != null && msg.contains("tag=7"),
                "expected tag=7 (HOST_ERR_UNSUPPORTED) but was: " + msg);
        assertTrue(
                msg.contains("adapter does not implement create_host_func"),
                "expected create_host_func gap message but was: " + msg);
    }
}
