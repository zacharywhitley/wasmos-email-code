package run.tegmentum.wasip2.endive;

import java.util.Objects;

/**
 * Memory-mode context attached to a {@code host-provider} via {@link
 * WasmcmEmbedderRuntime#attachMemory} / {@link WasmtimeCmEmbedderRuntime#attachMemory}.
 *
 * <p>Mirrors the {@code record host-provider-memory { memory: u64, realloc: u64, string-encoding:
 * string-encoding }} declaration in {@code wasmos:host/embedder.wit} (Holdout-3.5 memory-mode
 * landing at wasm-cm@9c2d606). The two {@code long} fields are opaque host-side handles the
 * runtime-guest passes back verbatim into {@code wasmcm_host_api::MemoryHandle::from_raw} / {@code
 * FuncHandle::from_raw} on the Rust side — the guest never interprets them; the host owns the
 * underlying tables.
 *
 * <p>Backwards compatibility: providers that never call {@link WasmcmEmbedderRuntime#attachMemory}
 * keep working unchanged — the guest's {@code ImportedInstance::HostCallback.memory} field remains
 * {@code None} and {@code synthesize_canon_lower_func} falls back to the caller-supplied
 * opts-derived memory context, preserving pre-Holdout-3.5 behaviour verbatim.
 *
 * <p>Java 11 compile target: this is a {@code final class} rather than a {@code record}. The
 * generated SPI counterpart at {@link ai.tegmentum.wasmos.embedder.generated.HostProviderMemory}
 * follows the same shape; this wasi-rs-side facade layers on a typed {@link StringEncoding} enum in
 * place of the SPI's sealed-interface variant so callers get exhaustive-switch ergonomics.
 */
public final class HostProviderMemory {

  private final long memory;
  private final long realloc;
  private final StringEncoding stringEncoding;

  /**
   * @param memory opaque host-side memory handle. Mapped through {@code
   *     wasmcm_host_api::MemoryHandle::from_raw} on the guest side; the host owns the underlying
   *     table (e.g. a slot in the caller's own memory registry).
   * @param realloc opaque host-side realloc-function handle. Same lifetime rules as {@code memory}.
   *     The runtime-guest invokes it via a host callback when the memory region needs to grow to
   *     satisfy a canon-lower with an outgoing string / list.
   * @param stringEncoding canonical-ABI string encoding hint. Must match the encoding the
   *     provider's memory buffer speaks — a mismatch surfaces as {@code
   *     error-code::host-callback-failed} at dispatch time.
   */
  public HostProviderMemory(long memory, long realloc, StringEncoding stringEncoding) {
    this.memory = memory;
    this.realloc = realloc;
    this.stringEncoding = Objects.requireNonNull(stringEncoding, "stringEncoding");
  }

  public long memory() {
    return memory;
  }

  public long realloc() {
    return realloc;
  }

  public StringEncoding stringEncoding() {
    return stringEncoding;
  }

  /**
   * Convert to the SPI-generated shape so the caller can invoke {@link
   * ai.tegmentum.wasmos.embedder.generated.HostProvider#attachMemory} directly — the {@link
   * WasmcmEmbedderRuntime#attachMemory} / {@link WasmtimeCmEmbedderRuntime#attachMemory}
   * convenience methods use this internally.
   */
  public ai.tegmentum.wasmos.embedder.generated.HostProviderMemory toSpi() {
    return new ai.tegmentum.wasmos.embedder.generated.HostProviderMemory(
        memory, realloc, stringEncoding.toSpi());
  }

  /** Round-trip inverse of {@link #toSpi()}. */
  public static HostProviderMemory fromSpi(
      ai.tegmentum.wasmos.embedder.generated.HostProviderMemory spi) {
    if (spi == null) {
      throw new IllegalArgumentException("spi must not be null");
    }
    return new HostProviderMemory(
        spi.memory(), spi.realloc(), StringEncoding.fromSpi(spi.stringEncoding()));
  }

  @Override
  public boolean equals(Object obj) {
    if (this == obj) {
      return true;
    }
    if (!(obj instanceof HostProviderMemory)) {
      return false;
    }
    HostProviderMemory that = (HostProviderMemory) obj;
    return memory == that.memory
        && realloc == that.realloc
        && stringEncoding == that.stringEncoding;
  }

  @Override
  public int hashCode() {
    return Objects.hash(memory, realloc, stringEncoding);
  }

  @Override
  public String toString() {
    return "HostProviderMemory[memory=0x"
        + Long.toHexString(memory)
        + ", realloc=0x"
        + Long.toHexString(realloc)
        + ", stringEncoding="
        + stringEncoding
        + "]";
  }
}
