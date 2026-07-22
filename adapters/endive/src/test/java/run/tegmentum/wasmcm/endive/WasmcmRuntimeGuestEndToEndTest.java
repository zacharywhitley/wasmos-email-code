package run.tegmentum.wasmcm.endive;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import org.junit.jupiter.api.Test;

/**
 * End-to-end acceptance for the M8 exit criterion:
 * a real WebAssembly component (the {@code 01-scalar} fixture — an
 * {@code add: func(u32, u32) -> u32} component) runs through the portable
 * {@code wasmcm_runtime_guest.wasm} blob on top of unmodified Endive with the
 * {@link WasmcmEndiveAdapter} providing the {@code env.host_*} primitives.
 *
 * <p>The test is skipped cleanly if the guest blob is not present — a fresh
 * checkout that has not run {@code cargo build -p wasmcm-runtime-guest
 * --target wasm32-unknown-unknown --release} still gets a green
 * {@code mvn test}.</p>
 */
final class WasmcmRuntimeGuestEndToEndTest {

    private static final byte[] SCALAR_COMPONENT = loadClasspath("scalar-component.wasm");

    @Test
    void scalarComponentThroughGuestBlob() {
        byte[] guest = WasmcmRuntimeGuestLoader.locateGuestWasmOrNull();
        assumeTrue(guest != null, () ->
                "wasmcm_runtime_guest.wasm not found on the classpath or fallback paths; "
                        + "build it with `cargo build -p wasmcm-runtime-guest "
                        + "--target wasm32-unknown-unknown --release` or set -D"
                        + WasmcmRuntimeGuestLoader.SYSTEM_PROPERTY + "=/path/to/blob.wasm");
        assumeTrue(SCALAR_COMPONENT != null,
                "scalar-component.wasm test resource missing");

        WasmcmRuntimeGuestLoader loader = new WasmcmRuntimeGuestLoader(guest);

        long componentHandle = loader.parseComponent(SCALAR_COMPONENT);
        assertNotEquals(0L, componentHandle, "parseComponent returned null handle");

        long instanceHandle = loader.instantiate(componentHandle);
        assertNotEquals(0L, instanceHandle, "instantiate returned null handle");

        // Encode `add(2, 3)` per wasmcm_runtime_guest::codec:
        // [u32 total][u32 count][{u32 tag=U32, u32 payload_le} x count].
        byte[] argFrame = encodeAddArgs(2, 3);
        byte[] resultFrame = loader.callExport(instanceHandle, "add", argFrame);
        assertTrue(resultFrame.length >= 16,
                "unexpectedly short result frame: " + resultFrame.length + " bytes");

        // Decode [u32 total][u32 count=1][u32 tag=U32][u32 payload=5].
        ByteBuffer bb = ByteBuffer.wrap(resultFrame).order(ByteOrder.LITTLE_ENDIAN);
        int total = bb.getInt();
        int count = bb.getInt();
        int tag = bb.getInt();
        int payload = bb.getInt();
        assertEquals(resultFrame.length, total, "frame total-bytes mismatch");
        assertEquals(1, count, "expected one result");
        assertEquals(6, tag, "expected U32 tag (wasmcm_runtime_guest::codec::TAG_U32)");
        assertEquals(5, payload, "add(2, 3) should be 5");
    }

    // ---- helpers ----

    private static byte[] encodeAddArgs(int a, int b) {
        // 4 (total) + 4 (count) + 2 * (4 tag + 4 payload) = 24 bytes.
        int total = 24;
        ByteBuffer bb = ByteBuffer.allocate(total).order(ByteOrder.LITTLE_ENDIAN);
        bb.putInt(total);
        bb.putInt(2); // count
        bb.putInt(6); // TAG_U32
        bb.putInt(a);
        bb.putInt(6);
        bb.putInt(b);
        return bb.array();
    }

    private static byte[] loadClasspath(String resource) {
        try (InputStream is = WasmcmRuntimeGuestEndToEndTest.class
                .getClassLoader().getResourceAsStream(resource)) {
            if (is == null) return null;
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buf = new byte[8192];
            int n;
            while ((n = is.read(buf)) > 0) out.write(buf, 0, n);
            return out.toByteArray();
        } catch (IOException e) {
            return null;
        }
    }
}
