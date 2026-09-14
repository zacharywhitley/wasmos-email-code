package run.tegmentum.wasip2.endive.wasmcm;

/**
 * A wasmcm resource handle: a u32 index into the host's resource table. Wraps a raw {@code int}
 * (interpreted as unsigned) so {@code own<T>} / {@code borrow<T>} values are structurally distinct
 * from bare {@link ComponentValue.U32} payloads at the type level.
 *
 * <p>Mirrors {@code wasmcm_canonical::ResourceHandle}.
 */
public final class ResourceHandle {

  private final int handle;

  public ResourceHandle(int handle) {
    this.handle = handle;
  }

  /** Raw handle bits (unsigned). Use {@link Integer#toUnsignedLong(int)} for display. */
  public int handle() {
    return handle;
  }

  @Override
  public boolean equals(Object o) {
    if (this == o) {
      return true;
    }
    if (!(o instanceof ResourceHandle)) {
      return false;
    }
    return handle == ((ResourceHandle) o).handle;
  }

  @Override
  public int hashCode() {
    return Integer.hashCode(handle);
  }

  @Override
  public String toString() {
    return "ResourceHandle(" + Integer.toUnsignedLong(handle) + ")";
  }
}
