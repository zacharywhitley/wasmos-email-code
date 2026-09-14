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
 * Loader-level parse + instantiate probe against the P3-family
 * fixtures produced by wasi-rs's componentization crates.
 *
 * <p>History (2026-07-26): this test previously reproduced a
 * "wasm32-only wasmparser trap in dlmalloc::dealloc" whose corrupt
 * bytes were slices of the interned {@code "already-exists"} enum
 * label carried by {@code tegmentum:common/errors@0.1.0}. Bisection
 * eventually identified the cause as a loader bug rather than a
 * wasmparser bug: {@link WasmcmRuntimeGuestLoader#parseComponent} was
 * calling {@code wasmcm_alloc(len, 1)} for a 140 KB blob whose length
 * exceeded the guest's 64 KB dispatch-scratch stack, receiving
 * {@code 0} back, and then writing 140 KB starting at address 0 —
 * clobbering the guest's {@code .rodata} section where wasmparser's
 * static error-message strings live. Native x86_64 was untouched
 * because the parser's static data lives at a virtual-memory offset
 * far from address 0, not at guest-linear offset 0.</p>
 *
 * <p>The loader now detects the null return, calls {@code memory.grow}
 * for a fresh region, and writes there — {@code .rodata} stays
 * intact. Both probes below should now succeed by outcome; if either
 * ever traps again, it is a real regression (either the loader lost
 * the null-check or the fix stopped covering some path).</p>
 *
 * <p>See {@code docs/wasmparser-p3-wasm32-bisection.md} for the full
 * diagnostic story and the false-flag trap-address decode.</p>
 */
final class AdapterWasmCmProbeTest {

    private static final Path ADAPTER = Path.of(
            System.getProperty("user.home"),
            "git/wasi-rs/dist/adapter-wasm-cm.component.wasm");

    private static final Path HTTP_CM = Path.of(
            System.getProperty("user.home"),
            "git/wasi-rs/target/wasm32-unknown-unknown/release/wasi_p3_http_cm.component.wasm");

    /**
     * Regression guard for the null-alloc / .data-clobber bug: parse
     * the same fixture that once reproduced the trap and require it
     * to complete cleanly.
     */
    @Test
    void httpCmParsesCleanly_regressionGuardForNullAllocClobber() throws IOException {
        byte[] guest = WasmcmRuntimeGuestLoader.locateGuestWasmOrNull();
        assumeTrue(guest != null, "wasmcm_runtime_guest.wasm not found");
        assumeTrue(Files.isRegularFile(HTTP_CM),
                "wasi_p3_http_cm.component.wasm missing at " + HTTP_CM);
        byte[] bytes = Files.readAllBytes(HTTP_CM);
        WasmcmRuntimeGuestLoader loader = new WasmcmRuntimeGuestLoader(guest);
        long componentHandle = loader.parseComponent(bytes);
        assertNotEquals(0L, componentHandle,
                "parseComponent on wasi_p3_http_cm should return a non-zero handle");
    }

    /**
     * End-to-end shape the wasi-rs smoke test exercises: parse the
     * P3 adapter component, register the imports it declares, and
     * instantiate. Verifies the whole parse-then-instantiate chain
     * on a real P3 blob.
     */
    @Test
    void adapterParseAndInstantiate() throws IOException {
        byte[] guest = WasmcmRuntimeGuestLoader.locateGuestWasmOrNull();
        assumeTrue(guest != null, "wasmcm_runtime_guest.wasm not found");
        assumeTrue(Files.isRegularFile(ADAPTER), "adapter fixture missing at " + ADAPTER);
        byte[] bytes = Files.readAllBytes(ADAPTER);

        WasmcmRuntimeGuestLoader loader = new WasmcmRuntimeGuestLoader(guest);
        long componentHandle = loader.parseComponent(bytes);
        assertNotEquals(0L, componentHandle, "parseComponent should succeed");

        // Register the imports declared by the adapter. Each is a
        // stub HostCallback — the point of this test is to reach the
        // instantiate path, not to invoke it. The list must stay in
        // sync with `adapter-wasm-cm.slots.json`; a stale list surfaces
        // as `component-level import '...' was not satisfied by the
        // caller` at instantiate time.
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
                "wasmos:host/websocket@0.1.0",
        };
        int[] numFuncs = { 0, 0, 0, 0, 0, 4, 1, 2, 1, 1 };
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
            String msg = e.getMessage() == null ? "" : e.getMessage();
            // The P3 adapter uses async / stream / thread component-
            // model features whose runtime dispatch lands
            // incrementally per the M12a-e sub-milestones described in
            // `docs/holdout-1-async-cm-scoping.md`.  M12a (error-
            // context), M12b (futures tier A), and M12c (async-task
            // minimal — task.return + context.{get,set} +
            // backpressure.{inc,dec}) are executable; M12d (streams
            // tier A), M12e (waitables + scheduler), and M12f
            // (threads) are still refused at instantiate.  Surface
            // any of those refusal messages as a skip so this test
            // stays a parse-then-instantiate progress gauge without
            // gating on the whole async-CM arc.
            assumeTrue(
                    !msg.contains("async component-model features")
                        && !msg.contains("component-model streams")
                        && !msg.contains("component-model threads")
                        && !msg.contains("component-model shared-everything threads")
                        && !msg.contains("scheduler-backed async resumption"),
                    "instantiateWithImports skipped: deferred CM features not yet "
                            + "implemented at this milestone: " + msg);
            fail("instantiateWithImports trap: " + e);
        }
    }
}
