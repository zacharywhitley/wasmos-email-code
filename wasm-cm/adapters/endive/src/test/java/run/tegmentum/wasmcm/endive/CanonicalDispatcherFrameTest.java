package run.tegmentum.wasmcm.endive;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;

import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import org.junit.jupiter.api.Test;

/**
 * Verifies the reference algorithm from {@code docs/dispatcher-frame.md} matches
 * the tabulated examples in §Examples. Divergence here is a wire-format bug
 * per the doc.
 */
final class CanonicalDispatcherFrameTest {

    @Test
    void alignUpMatchesReferenceFormula() {
        assertEquals(0, CanonicalDispatcherFrame.alignUp(0, 4));
        assertEquals(4, CanonicalDispatcherFrame.alignUp(1, 4));
        assertEquals(8, CanonicalDispatcherFrame.alignUp(5, 4));
        assertEquals(16, CanonicalDispatcherFrame.alignUp(9, 8));
        assertEquals(16, CanonicalDispatcherFrame.alignUp(16, 16));
    }

    @Test
    void alignUpRejectsNonPowerOfTwo() {
        assertThrows(IllegalArgumentException.class,
                () -> CanonicalDispatcherFrame.alignUp(4, 3));
        assertThrows(IllegalArgumentException.class,
                () -> CanonicalDispatcherFrame.alignUp(4, 0));
    }

    @Test
    void frameSizeExamplesFromSpec() {
        // From dispatcher-frame.md §Examples:
        //   ()                       -> 0
        //   (i32)                    -> 4
        //   (i32 i32)                -> 8
        //   (i32 i64)                -> 16
        //   (i32 v128)               -> 32
        //   (i32 f64 i32)            -> 24
        //   (externref)              -> 8
        assertEquals(0,  CanonicalDispatcherFrame.frameSize(Collections.emptyList()));
        assertEquals(4,  CanonicalDispatcherFrame.frameSize(List.of(ValType.I32)));
        assertEquals(8,  CanonicalDispatcherFrame.frameSize(List.of(ValType.I32, ValType.I32)));
        assertEquals(16, CanonicalDispatcherFrame.frameSize(List.of(ValType.I32, ValType.I64)));
        assertEquals(32, CanonicalDispatcherFrame.frameSize(List.of(ValType.I32, ValType.V128)));
        assertEquals(24, CanonicalDispatcherFrame.frameSize(List.of(ValType.I32, ValType.F64, ValType.I32)));
        assertEquals(8,  CanonicalDispatcherFrame.frameSize(List.of(ValType.EXTERNREF)));
    }

    @Test
    void frameAlignExamples() {
        assertEquals(1,  CanonicalDispatcherFrame.frameAlign(Collections.emptyList()));
        assertEquals(4,  CanonicalDispatcherFrame.frameAlign(List.of(ValType.I32)));
        assertEquals(8,  CanonicalDispatcherFrame.frameAlign(List.of(ValType.I32, ValType.I64)));
        assertEquals(16, CanonicalDispatcherFrame.frameAlign(List.of(ValType.I32, ValType.V128)));
    }

    @Test
    void slotOffsetsMatchExamples() {
        List<ValType> sig = List.of(ValType.I32, ValType.F64, ValType.I32);
        assertEquals(0,  CanonicalDispatcherFrame.slotOffset(sig, 0));
        assertEquals(8,  CanonicalDispatcherFrame.slotOffset(sig, 1));
        assertEquals(16, CanonicalDispatcherFrame.slotOffset(sig, 2));
    }

    @Test
    void roundTripSerializesLittleEndian() {
        List<ValType> types = List.of(ValType.I32, ValType.I64, ValType.F32);
        List<Value> values = List.of(Value.i32(0x11223344), Value.i64(0x7FFFFFFFFFFFFFFFL), Value.f32(3.5f));
        byte[] frame = CanonicalDispatcherFrame.writeFrame(types, values);
        // frame size: i32(4) + pad(4) + i64(8) + f32(4) + pad(4 to 8) = 24
        assertEquals(24, frame.length);
        // i32 at offset 0, little-endian 0x11223344 -> 44 33 22 11
        assertArrayEquals(new byte[] {0x44, 0x33, 0x22, 0x11},
                Arrays.copyOfRange(frame, 0, 4));
        Value[] back = CanonicalDispatcherFrame.readFrame(types, frame);
        assertEquals(values.get(0), back[0]);
        assertEquals(values.get(1), back[1]);
        assertEquals(values.get(2), back[2]);
    }
}
