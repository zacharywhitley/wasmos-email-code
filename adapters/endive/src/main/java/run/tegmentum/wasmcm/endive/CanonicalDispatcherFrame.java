package run.tegmentum.wasmcm.endive;

import java.util.List;

/**
 * v1 dispatcher-frame layout, verbatim from {@code docs/dispatcher-frame.md}.
 *
 * <p>Provides the reference {@link #alignUp}, {@link #frameAlign} and
 * {@link #frameSize} algorithms plus write / read helpers over a raw
 * {@code byte[]} scratch buffer. The buffer is later {@link
 * run.endive.runtime.Memory#write(int, byte[])}-copied into guest memory by
 * the {@link WasmcmEndiveAdapter}.</p>
 *
 * <p>Byte order is little-endian throughout (matches Wasm memory).</p>
 */
public final class CanonicalDispatcherFrame {

    private CanonicalDispatcherFrame() {}

    /** Rounds {@code x} up to the next multiple of {@code a}, where {@code a} is a power of two. */
    public static int alignUp(int x, int a) {
        if (a <= 0 || (a & (a - 1)) != 0) {
            throw new IllegalArgumentException("alignment must be a positive power of two: " + a);
        }
        return (x + a - 1) & ~(a - 1);
    }

    public static int frameAlign(List<ValType> types) {
        int a = 1;
        for (ValType t : types) {
            int ta = t.alignBytes();
            if (ta > a) {
                a = ta;
            }
        }
        return a;
    }

    public static int frameSize(List<ValType> types) {
        int off = 0;
        for (ValType t : types) {
            off = alignUp(off, t.alignBytes());
            off += t.sizeBytes();
        }
        return alignUp(off, frameAlign(types));
    }

    /** Returns the offset assigned to the {@code i}-th slot. */
    public static int slotOffset(List<ValType> types, int i) {
        int off = 0;
        for (int j = 0; j < i; j++) {
            ValType t = types.get(j);
            off = alignUp(off, t.alignBytes());
            off += t.sizeBytes();
        }
        return alignUp(off, types.get(i).alignBytes());
    }

    /** Serializes {@code values} into a fresh little-endian frame buffer. */
    public static byte[] writeFrame(List<ValType> types, List<Value> values) {
        if (types.size() != values.size()) {
            throw new IllegalArgumentException(
                    "arity mismatch: " + types.size() + " types vs " + values.size() + " values");
        }
        int size = frameSize(types);
        byte[] buf = new byte[size];
        int off = 0;
        for (int i = 0; i < types.size(); i++) {
            ValType t = types.get(i);
            off = alignUp(off, t.alignBytes());
            Value v = values.get(i);
            if (v.type() != t) {
                throw new IllegalArgumentException(
                        "slot " + i + " expected " + t + " but got " + v.type());
            }
            switch (t) {
                case I32:
                    putI32(buf, off, v.asI32());
                    break;
                case I64:
                    putI64(buf, off, v.asI64());
                    break;
                case F32:
                    putI32(buf, off, Float.floatToRawIntBits(v.asF32()));
                    break;
                case F64:
                    putI64(buf, off, Double.doubleToRawLongBits(v.asF64()));
                    break;
                case V128:
                    putI64(buf, off, v.v128Lo());
                    putI64(buf, off + 8, v.v128Hi());
                    break;
                case FUNCREF:
                    putI64(buf, off, v.funcrefId());
                    break;
                case EXTERNREF:
                    putI64(buf, off, v.externrefId());
                    break;
                default:
                    throw new IllegalStateException(t.name());
            }
            off += t.sizeBytes();
        }
        return buf;
    }

    /** Deserializes a little-endian frame buffer back into a value list. */
    public static Value[] readFrame(List<ValType> types, byte[] buf) {
        Value[] out = new Value[types.size()];
        int off = 0;
        for (int i = 0; i < types.size(); i++) {
            ValType t = types.get(i);
            off = alignUp(off, t.alignBytes());
            switch (t) {
                case I32:
                    out[i] = Value.i32(getI32(buf, off));
                    break;
                case I64:
                    out[i] = Value.i64(getI64(buf, off));
                    break;
                case F32:
                    out[i] = Value.f32(Float.intBitsToFloat(getI32(buf, off)));
                    break;
                case F64:
                    out[i] = Value.f64(Double.longBitsToDouble(getI64(buf, off)));
                    break;
                case V128:
                    out[i] = Value.v128(getI64(buf, off), getI64(buf, off + 8));
                    break;
                case FUNCREF:
                    out[i] = Value.funcref(getI64(buf, off));
                    break;
                case EXTERNREF:
                    out[i] = Value.externref(getI64(buf, off));
                    break;
                default:
                    throw new IllegalStateException(t.name());
            }
            off += t.sizeBytes();
        }
        return out;
    }

    private static void putI32(byte[] buf, int off, int v) {
        buf[off]     = (byte) (v & 0xFF);
        buf[off + 1] = (byte) ((v >>> 8) & 0xFF);
        buf[off + 2] = (byte) ((v >>> 16) & 0xFF);
        buf[off + 3] = (byte) ((v >>> 24) & 0xFF);
    }

    private static void putI64(byte[] buf, int off, long v) {
        buf[off]     = (byte) (v & 0xFF);
        buf[off + 1] = (byte) ((v >>> 8) & 0xFF);
        buf[off + 2] = (byte) ((v >>> 16) & 0xFF);
        buf[off + 3] = (byte) ((v >>> 24) & 0xFF);
        buf[off + 4] = (byte) ((v >>> 32) & 0xFF);
        buf[off + 5] = (byte) ((v >>> 40) & 0xFF);
        buf[off + 6] = (byte) ((v >>> 48) & 0xFF);
        buf[off + 7] = (byte) ((v >>> 56) & 0xFF);
    }

    private static int getI32(byte[] buf, int off) {
        return (buf[off] & 0xFF)
                | ((buf[off + 1] & 0xFF) << 8)
                | ((buf[off + 2] & 0xFF) << 16)
                | ((buf[off + 3] & 0xFF) << 24);
    }

    private static long getI64(byte[] buf, int off) {
        return ((long) buf[off] & 0xFFL)
                | (((long) buf[off + 1] & 0xFFL) << 8)
                | (((long) buf[off + 2] & 0xFFL) << 16)
                | (((long) buf[off + 3] & 0xFFL) << 24)
                | (((long) buf[off + 4] & 0xFFL) << 32)
                | (((long) buf[off + 5] & 0xFFL) << 40)
                | (((long) buf[off + 6] & 0xFFL) << 48)
                | (((long) buf[off + 7] & 0xFFL) << 56);
    }
}
