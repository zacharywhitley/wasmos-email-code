package run.tegmentum.wasmcm.endive;

/**
 * Wall 3 of the full-sandwich walls: Java-side fulfilment path for a
 * component-level import satisfied via
 * {@code wasmcm_runtime::ImportedInstance::HostCallback}.
 *
 * <p>The Rust {@code wasmcm-runtime-guest} builds an
 * {@code ImportedInstance::HostCallback} per row of the
 * {@code wasmcm_instantiate_with_imports_v2} imports frame. Each
 * closure captures a {@code provider_handle} and, when the runtime
 * eventually dispatches through it, invokes the guest's
 * {@code env.wasmcm_host_call} extern. This interface is what the
 * loader routes that extern to: given the {@code funcIdx} the guest
 * asked for and the argument frame the guest encoded (via the codec
 * documented on {@code wasmcm_runtime_guest::codec}), produce the
 * corresponding results frame in the same layout.</p>
 *
 * <p>Frame layout — {@code [u32 total_bytes][u32 count][value*]} — is
 * exactly what {@link WasmcmRuntimeGuestLoader#callExport} carries in
 * either direction; a Java implementation can share whatever codec
 * shim it already has for call arguments. An empty results frame is
 * legal (return {@code new byte[0]} when the dispatched function has
 * no return value); a null return is treated as an error.</p>
 *
 * <p>Errors surface by throwing — the loader catches
 * {@link HostCallbackException} and marshals it into the
 * {@code out_err_ptr} slot via {@code HOST_ERR_IO}. Any other unchecked
 * throwable escapes to the caller of the guest export that triggered
 * the callback (typically {@code callExport}); this keeps the Java
 * side free to fail loudly without inventing an error code for every
 * possible dispatcher-side failure.</p>
 *
 * <h2>Deferred dispatch chain</h2>
 *
 * <p>Wall 2 lands the runtime-side wiring (ImportedInstance enum +
 * closure that trampolines through {@code wasmcm_host_call}). The
 * runtime's canon-lower &rArr; core-func chain that actually invokes
 * the closure at call time is still gated behind gaps in
 * {@code CoreInstance::Instantiate { args: non-empty }} and
 * {@code resolve_core_func} on {@code Origin::Canon}. Until those
 * gaps close, the dispatcher's {@code dispatch} is reachable only via
 * a direct-drive path (a Java test that hand-invokes a dispatcher
 * returned from the runtime's {@code host_callback_dispatch}), not
 * from a guest export that triggers a component-level import call.</p>
 */
@FunctionalInterface
public interface HostCallbackDispatcher {

    /**
     * Fulfil one component-level import call for the provider this
     * dispatcher was registered under.
     *
     * @param funcIdx 0-based function slot inside the interface.
     *     Bounded by the {@code numFuncs} value the caller passed to
     *     {@link WasmcmRuntimeGuestLoader#registerHostProvider}; the
     *     Rust runtime side will eventually enforce this via its
     *     {@code HostCallback::num_funcs} field.
     * @param argFrame the argument frame the guest encoded, in the
     *     shape documented on {@code wasmcm_runtime_guest::codec}
     *     ({@code [u32 total_bytes][u32 count][value*]}). Never
     *     {@code null}; an empty frame is legal when the function
     *     takes no arguments.
     * @return the results frame in the same layout. Return a
     *     zero-length {@code byte[]} for functions with no results.
     *     Must not be {@code null}.
     * @throws HostCallbackException to surface a controlled failure
     *     as a HOST_ERR_IO through the guest ABI.
     */
    byte[] dispatch(int funcIdx, byte[] argFrame) throws HostCallbackException;
}
