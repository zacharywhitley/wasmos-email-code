package run.tegmentum.wasip2.endive;

import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Test;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

/**
 * Wasm-independent tests of {@link JvmHostPrimitives}.
 *
 * <p>These run on every fresh checkout without any Rust build; the
 * end-to-end shape-proof is {@link WasiP2ClocksSmokeTest}, which is
 * skipped when the wasm blob is absent.</p>
 */
class JvmHostPrimitivesTest {

    @Test
    @DisplayName("monotonic clock is non-decreasing across consecutive calls")
    void monotonic() {
        HostPrimitives h = JvmHostPrimitives.defaults();
        long a = h.clockMonotonicNowNs();
        long b = h.clockMonotonicNowNs();
        assertTrue(b >= a, "expected b (" + b + ") >= a (" + a + ")");
    }

    @Test
    @DisplayName("random bytes return the requested length")
    void random() {
        HostPrimitives h = JvmHostPrimitives.defaults();
        byte[] a = h.randomGetBytes(32);
        byte[] b = h.randomGetBytes(32);
        assertEquals(32, a.length);
        assertEquals(32, b.length);
        // With 256 bits, collision probability is negligible.
        assertNotEquals(java.util.Arrays.toString(a), java.util.Arrays.toString(b));
    }

    @Test
    @DisplayName("wall clock returns a plausible epoch nanosecond count")
    void wall() {
        HostPrimitives h = JvmHostPrimitives.defaults();
        long now = h.clockWallNowNs();
        // Any value past year 2000 (~9.46e17 ns since epoch) is fine for the assertion.
        assertTrue(now > 946_684_800_000_000_000L, "wall time too small: " + now);
    }
}
