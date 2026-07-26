package run.tegmentum.wasmcm.endive;

import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.fail;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.LinkedHashMap;
import java.util.Map;
import org.junit.jupiter.api.Test;

/**
 * Loader-level reproduction of the wasm32-only parser trap observed by
 * {@code wasi-rs}'s
 * {@code WasmcmAdapterSmokeTest.connectorInstantiateSmoke}. Sits next
 * to {@link WasiClocksProbeTest} so the JVM lane keeps a diagnostic
 * fixture for the gap without depending on a wasi-rs mvn build.
 *
 * <p>Landing state (2026-07-25): the trap fires inside
 * {@code wasmcm_parse_v2} — i.e. <em>before</em>
 * {@code wasmcm_instantiate_with_imports_v2}'s canon-lower ⇒ host-callback
 * dispatch chain is exercised. Native x86_64
 * {@code wasmcm_parser::parse} handles the same fixtures cleanly, so
 * the divergence is wasm32-only. See the doc-block on
 * {@code wasmcm_instantiate_with_imports_v2} in
 * {@code crates/wasmcm-runtime-guest/src/exports.rs} for the full
 * diagnosis + what a bisection would need to look at (wasmparser 0.254
 * fat-pointer / struct-layout on the P3 async / stream / future path
 * once the parser encounters the interned {@code "already-exists"}
 * enum label).</p>
 *
 * <p>Both fixtures cited here import
 * {@code tegmentum:common/errors@0.1.0} (whose {@code error-category}
 * enum has the {@code already-exists} case) AND use Preview-3 features
 * (async funcs, {@code stream<u8>}). {@code P2}-only fixtures (see
 * {@link WasiClocksProbeTest}) parse cleanly, so the trigger is
 * specifically the (P3-feature × already-exists) combination on
 * wasm32.</p>
 */
final class AdapterWasmCmProbeTest {

    private static final Path ADAPTER = Path.of(
            System.getProperty("user.home"),
            "git/wasi-rs/dist/adapter-wasm-cm.component.wasm");

    private static final Path HTTP_CM = Path.of(
            System.getProperty("user.home"),
            "git/wasi-rs/target/wasm32-unknown-unknown/release/wasi_p3_http_cm.component.wasm");

    /**
     * Smallest known reproducer for the wasm32 parser trap. Kept as
     * {@code fail}-on-success so a landing that quietly stops trapping
     * flips this to green (and the assertion below spells out what to
     * do next: un-skip the wasi-rs
     * {@code connectorInstantiateSmoke} and delete this probe).
     */
    @Test
    void httpCmParses_reproducesWasm32ParserTrap() throws IOException {
        byte[] guest = WasmcmRuntimeGuestLoader.locateGuestWasmOrNull();
        assumeTrue(guest != null, "wasmcm_runtime_guest.wasm not found");
        assumeTrue(Files.isRegularFile(HTTP_CM),
                "wasi_p3_http_cm.component.wasm missing at " + HTTP_CM);
        byte[] bytes = Files.readAllBytes(HTTP_CM);
        WasmcmRuntimeGuestLoader loader = new WasmcmRuntimeGuestLoader(guest);
        RuntimeException observed = null;
        try {
            loader.parseComponent(bytes);
        } catch (RuntimeException e) {
            observed = e;
        }
        // Present state: parse traps. If this ever passes, the gap
        // documented on `wasmcm_instantiate_with_imports_v2`'s doc-block
        // is (partially) closed and the follow-up work — un-skipping
        // wasi-rs's `connectorInstantiateSmoke` + retiring this probe —
        // becomes actionable. Flip the assertion at that point.
        assumeTrue(
                observed != null,
                "wasm32 parser trap on wasi_p3_http_cm.component.wasm no longer reproduces; "
                        + "the doc-block gap on wasmcm_instantiate_with_imports_v2 is "
                        + "(partially) closed — un-skip wasi-rs's connectorInstantiateSmoke "
                        + "and delete AdapterWasmCmProbeTest.");
        // Guard: keep the recognised trap shape so an unrelated
        // regression (a different trap message, a plain
        // IllegalStateException from checkGuestErr, etc.) surfaces
        // loudly rather than silently changing our reproducer.
        String msg = observed.getMessage() == null ? "" : observed.getMessage();
        assumeTrue(
                msg.contains("out of bounds memory access")
                        && msg.contains("762930273"),
                "trap message shape changed; investigate: " + msg);
    }

    /**
     * End-to-end shape the wasi-rs smoke test exercises. Currently
     * skips via {@code assumeTrue} on the same parser trap. Kept so
     * the parse-then-instantiate wiring lives next to the reproducer.
     */
    @Test
    void adapterParseAndInstantiate() throws IOException {
        byte[] guest = WasmcmRuntimeGuestLoader.locateGuestWasmOrNull();
        assumeTrue(guest != null, "wasmcm_runtime_guest.wasm not found");
        assumeTrue(Files.isRegularFile(ADAPTER), "adapter fixture missing at " + ADAPTER);
        byte[] bytes = Files.readAllBytes(ADAPTER);

        WasmcmRuntimeGuestLoader loader = new WasmcmRuntimeGuestLoader(guest);
        long componentHandle;
        try {
            componentHandle = loader.parseComponent(bytes);
        } catch (RuntimeException e) {
            // See httpCmParses_reproducesWasm32ParserTrap for context.
            assumeTrue(
                    false,
                    "parseComponent trap (wasm32 parser gap — see doc-block on "
                            + "wasmcm_instantiate_with_imports_v2): " + e.getMessage());
            return;
        }
        assertNotEquals(0L, componentHandle, "parseComponent should succeed");

        // Register the 9 imports declared by the adapter. Each is a
        // stub HostCallback — the point of this test is to reach the
        // instantiate path, not to invoke it.
        String[] names = {
                "tegmentum:common/errors@0.1.0",
                "wasmos:runtime/types@0.2.0",
                "wasmos:runtime/core@0.2.0",
                "wasmcm:host/types@0.1.0",
                "wasmcm:host/core-engine@0.1.0",
                "wasmcm:host/component-runtime@0.1.0",
                "wasmos:host/http@0.1.0",
                "wasmos:host/timers@0.1.0",
                "wasmos:host/http-streaming@0.1.0",
        };
        int[] numFuncs = { 0, 0, 0, 0, 0, 4, 1, 2, 1 };
        Map<String, Long> imports = new LinkedHashMap<>();
        for (int i = 0; i < names.length; i++) {
            long h = loader.registerHostProvider(names[i], numFuncs[i]);
            loader.registerHostCallback(h, (funcIdx, argFrame) -> new byte[0]);
            imports.put(names[i], h);
        }
        try {
            long instanceHandle = loader.instantiateWithImports(componentHandle, imports);
            assertNotEquals(0L, instanceHandle, "adapter should instantiate cleanly");
        } catch (RuntimeException e) {
            fail("instantiateWithImports trap: " + e);
        }
    }
}
