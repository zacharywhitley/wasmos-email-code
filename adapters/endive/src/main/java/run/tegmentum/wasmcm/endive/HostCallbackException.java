package run.tegmentum.wasmcm.endive;

/**
 * Checked exception a {@link HostCallbackDispatcher} throws to surface
 * a controlled failure back through the guest ABI as
 * {@code HOST_ERR_IO}. Any other unchecked throwable escapes to the
 * caller of the guest export that triggered the callback (typically
 * {@link WasmcmRuntimeGuestLoader#callExport}) unchanged.
 */
public final class HostCallbackException extends Exception {

    private static final long serialVersionUID = 1L;

    public HostCallbackException(String message) {
        super(message);
    }

    public HostCallbackException(String message, Throwable cause) {
        super(message, cause);
    }
}
