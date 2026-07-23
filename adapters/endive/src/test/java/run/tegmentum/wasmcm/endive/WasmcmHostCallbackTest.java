package run.tegmentum.wasmcm.endive;

import static org.junit.jupiter.api.Assertions.assertDoesNotThrow;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Test;

/**
 * Wall 3 (full-sandwich): Java-side dispatcher wiring for a
 * component-level import satisfied via
 * {@code ImportedInstance::HostCallback} on the Rust runtime.
 *
 * <p>These tests exercise the API surface {@link WasmcmRuntimeGuestLoader}
 * grew for the wall — {@link WasmcmRuntimeGuestLoader#registerHostCallback}
 * plus the {@code env.wasmcm_host_call} import handler wiring. They
 * do not exercise the full round-trip from a guest-triggered
 * component-level import call through the callback, because the
 * Rust-side runtime's canon-lower &rArr; core-func chain that would
 * eventually invoke the closure is still deferred alongside the
 * {@code CoreInstance::Instantiate}-with-args + {@code
 * resolve_core_func}-on-{@code Origin::Canon} gaps in
 * {@code wasmcm-runtime}. See {@link HostCallbackDispatcher}'s
 * class-level docs for the deferred dispatch chain.</p>
 *
 * <p>What we CAN validate here at Wall 3:</p>
 * <ol>
 *   <li>The loader still constructs cleanly after adding the new
 *       {@code env.wasmcm_host_call} import — a hard failure would
 *       surface as an Endive linker error inside the loader
 *       constructor (Endive requires every declared import to have
 *       a bound handler or a trap stub).</li>
 *   <li>{@link WasmcmRuntimeGuestLoader#registerHostCallback} accepts
 *       a dispatcher without throwing, and null unregisters cleanly.</li>
 *   <li>Registering a callback under a handle that
 *       {@link WasmcmRuntimeGuestLoader#registerHostProvider}
 *       returned round-trips through the loader's internal table
 *       (proved indirectly — the loader accepts both operations
 *       without surfacing an error).</li>
 * </ol>
 */
final class WasmcmHostCallbackTest {

    @Test
    @DisplayName("loader constructor still links after adding env.wasmcm_host_call")
    void loaderLinksWithWasmcmHostCallImport() {
        byte[] guest = WasmcmRuntimeGuestLoader.locateGuestWasmOrNull();
        assumeTrue(
                guest != null,
                "wasmcm_runtime_guest.wasm not found; build with `cargo build "
                        + "-p wasmcm-runtime-guest --target wasm32-unknown-unknown --release`");

        // The loader constructor walks the guest module's imports and
        // binds a handler for every env.* function. Wall 2 added
        // env.wasmcm_host_call to the guest's import list; if the
        // handler map did not include it, Endive would either trap
        // at link time or fall through to the trap-on-call stub.
        // Either way, a constructor that returns cleanly is proof
        // the wiring took hold.
        assertDoesNotThrow(() -> new WasmcmRuntimeGuestLoader(guest));
    }

    @Test
    @DisplayName("registerHostCallback stores and clears without throwing")
    void registerHostCallbackAcceptsRegistrationAndNullUnregister() {
        byte[] guest = WasmcmRuntimeGuestLoader.locateGuestWasmOrNull();
        assumeTrue(guest != null, "wasmcm_runtime_guest.wasm not found");
        WasmcmRuntimeGuestLoader loader = new WasmcmRuntimeGuestLoader(guest);

        long providerHandle =
                loader.registerHostProvider("wasip2:host/primitives@0.1.0", 4);
        assertNotEquals(0L, providerHandle, "registerHostProvider returned null handle");

        HostCallbackDispatcher dispatcher = (funcIdx, argFrame) -> new byte[0];
        // First call: store.
        loader.registerHostCallback(providerHandle, dispatcher);
        // Second call: overwrite.
        loader.registerHostCallback(providerHandle, dispatcher);
        // Third call: unregister via null.
        loader.registerHostCallback(providerHandle, null);
        // Registering under a handle we never provisioned is legal —
        // the guest simply never dispatches through an un-instantiated
        // handle. Prove the loader tolerates it.
        loader.registerHostCallback(99_999L, dispatcher);
    }
}
