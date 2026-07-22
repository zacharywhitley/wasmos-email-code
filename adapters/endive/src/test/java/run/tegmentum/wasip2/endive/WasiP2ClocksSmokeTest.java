package run.tegmentum.wasip2.endive;

import org.junit.jupiter.api.Assumptions;
import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Test;

import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

/**
 * End-to-end shape-proof of the wasi-p2-rs sandwich.
 *
 * <p>Loads {@code wasi_p2_clocks.wasm} (built by
 * {@code cargo build -p wasi-p2-clocks --target wasm32-unknown-unknown --release})
 * on top of Endive with a {@link JvmHostPrimitives} shim, calls the
 * exported {@code wasi_clocks_monotonic_now} twice, and asserts that
 * the second value is strictly greater than the first — the smallest
 * possible test of the whole sandwich (guest wasm -> extern C ->
 * Endive import trampoline -> Java shim -> {@code System.nanoTime()}
 * -> back).</p>
 *
 * <p>Safe on a fresh checkout: if the {@code .wasm} blob isn't present
 * (i.e. nobody has built it yet) the test is <strong>skipped</strong>,
 * not <strong>failed</strong>. See {@link WasiP2EndiveShim#locateWasmOrNull}
 * for the search order.</p>
 */
class WasiP2ClocksSmokeTest {

    @Test
    @DisplayName("wasi_p2_clocks.wasm: monotonic clock advances between two calls")
    void monotonicAdvances() {
        byte[] wasm = WasiP2EndiveShim.locateWasmOrNull("wasi_p2_clocks");
        Assumptions.assumeTrue(
                wasm != null,
                () -> "wasi_p2_clocks.wasm not present -- run "
                        + "'cargo build -p wasi-p2-clocks --target wasm32-unknown-unknown --release' "
                        + "or set -Dwasi.p2.rs.wasm.dir=...");

        WasiP2EndiveShim shim = WasiP2EndiveShim.load(wasm, new JvmHostPrimitives());
        assertNotNull(shim);

        long first = shim.run("wasi_clocks_monotonic_now")[0];
        // Busy-wait until nanoTime() has definitely moved. `System.nanoTime()` on some
        // platforms has 100+ ns granularity; a plain second call sometimes returns
        // the same value.
        long deadline = System.nanoTime() + 1_000_000L;
        while (System.nanoTime() < deadline) {
            // spin
        }
        long second = shim.run("wasi_clocks_monotonic_now")[0];

        assertTrue(
                Long.compareUnsigned(second, first) > 0,
                () -> "expected second monotonic-now (" + second
                        + ") > first (" + first + ")");
    }

    @Test
    @DisplayName("wasi_p2_clocks.wasm: monotonic resolution is a positive nanosecond count")
    void resolutionIsPositive() {
        byte[] wasm = WasiP2EndiveShim.locateWasmOrNull("wasi_p2_clocks");
        Assumptions.assumeTrue(wasm != null,
                "wasi_p2_clocks.wasm not present -- see monotonicAdvances");

        WasiP2EndiveShim shim = WasiP2EndiveShim.load(wasm, new JvmHostPrimitives());
        long resolution = shim.run("wasi_clocks_monotonic_resolution")[0];
        assertTrue(
                Long.compareUnsigned(resolution, 0L) > 0,
                () -> "expected positive monotonic resolution, got " + resolution);
    }
}
