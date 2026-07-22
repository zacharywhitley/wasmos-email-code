package run.tegmentum.wasmcm.endive;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.Collections;
import java.util.List;
import java.util.Optional;
import org.junit.jupiter.api.Test;

/**
 * End-to-end smoke test: compile a hand-authored 3-instruction "add" module,
 * instantiate it through {@link WasmcmEndiveAdapter}, call the export, assert
 * the result. Also exercises the module-introspection surface.
 *
 * <p>The module is authored inline as raw bytes rather than via {@code wat2wasm}
 * so the test has no build-time toolchain dependency.</p>
 */
final class WasmcmEndiveAdapterTest {

    /**
     * (module
     *   (func (export "add") (param i32 i32) (result i32)
     *     local.get 0
     *     local.get 1
     *     i32.add))
     */
    private static final byte[] ADD_MODULE = new byte[] {
            // magic + version
            0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00,
            // Type section: 1 type: (i32, i32) -> i32
            0x01, 0x07,
                0x01, 0x60, 0x02, 0x7F, 0x7F, 0x01, 0x7F,
            // Function section: 1 function with type-index 0
            0x03, 0x02, 0x01, 0x00,
            // Export section: 1 export "add" (func 0)
            0x07, 0x07,
                0x01,
                0x03, 'a', 'd', 'd',
                0x00, 0x00,
            // Code section: 1 body { locals: none, local.get 0, local.get 1, i32.add, end }
            0x0A, 0x09,
                0x01,
                0x07,               // body size
                0x00,               // 0 local groups
                0x20, 0x00,         // local.get 0
                0x20, 0x01,         // local.get 1
                0x6A,               // i32.add
                0x0B,               // end
    };

    @Test
    void engineCapabilitiesReportEndiveDefaults() {
        WasmcmEndiveAdapter a = new WasmcmEndiveAdapter();
        EngineCapabilities caps = a.engineCapabilities();
        assertTrue(caps.multiValue);
        assertTrue(caps.simd);
        assertTrue(caps.gc);
        // memory64 not on the Endive roadmap yet.
        assertEquals(false, caps.memory64);
    }

    @Test
    void compileInstantiateCallAdd() {
        WasmcmEndiveAdapter a = new WasmcmEndiveAdapter();

        ModuleHandle mh = a.compile(ADD_MODULE);

        // No imports declared by the module → module-imports is empty.
        assertEquals(0, a.moduleImports(mh).size());

        // module-exports advertises "add" as a func.
        List<HostEngine.Pair<String, ExternalType>> exports = a.moduleExports(mh);
        assertEquals(1, exports.size());
        assertEquals("add", exports.get(0).first());
        assertEquals(ExternalType.Kind.FUNC, exports.get(0).second().kind());

        InstanceHandle ih = a.instantiate(mh, Collections.emptyList());

        Optional<FuncHandle> fh = a.instanceExportFunc(ih, "add");
        assertTrue(fh.isPresent());

        FuncType ft = a.funcTypeOf(fh.get());
        assertEquals(List.of(ValType.I32, ValType.I32), ft.params());
        assertEquals(List.of(ValType.I32), ft.results());

        List<Value> result = a.call(fh.get(), List.of(Value.i32(40), Value.i32(2)));
        assertEquals(1, result.size());
        assertEquals(42, result.get(0).asI32());
    }

    @Test
    void invalidHandleAfterFreshAdapterProducesInvalidHandle() {
        WasmcmEndiveAdapter fresh = new WasmcmEndiveAdapter();
        WasmcmEndiveAdapter other = new WasmcmEndiveAdapter();
        ModuleHandle mh = fresh.compile(ADD_MODULE);
        // Handle minted against `fresh` cannot resolve on `other`.
        Error.Thrown thrown = org.junit.jupiter.api.Assertions.assertThrows(
                Error.Thrown.class, () -> other.moduleImports(mh));
        assertEquals(Error.Kind.INVALID_HANDLE, thrown.error().kind());
    }
}
