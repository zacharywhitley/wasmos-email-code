package run.tegmentum.wasip2.endive;

/**
 * Java equivalent of the {@code wasip2:host/primitives} WIT interface
 * (see {@code wit/host-primitives.wit}).
 *
 * <p>An implementation is the entire scope of what the shim needs to
 * satisfy every wasi-p2-* Rust crate's core-Wasm imports. See
 * {@link JvmHostPrimitives} for the reference implementation against
 * plain {@code java.io} / {@code java.nio} / {@code java.time} /
 * {@code java.security}.</p>
 *
 * <h2>Byte-level boundary</h2>
 *
 * <p>Strings and byte lists cross the boundary as
 * {@code (length, read)} pairs. The Rust wrapper in
 * {@code wasi_p2_common::host_primitives} handles the two-call
 * sequence; this Java interface is only responsible for producing the
 * right bytes.</p>
 *
 * <h2>Errors</h2>
 *
 * <p>Fallible operations return {@code int}: non-negative on success
 * (with the meaning documented per method), negative on failure. The
 * negative codes are the ones enumerated in {@link HostErrorCode}.</p>
 */
public interface HostPrimitives {

    // ------------------------------------------------------------------
    // Args.
    // ------------------------------------------------------------------

    int argsCount();

    /**
     * Return the raw UTF-8 bytes of argv[{@code index}]. Callers own the
     * returned array; the implementation must return a defensive copy
     * if it holds the underlying storage.
     */
    byte[] argsGet(int index);

    // ------------------------------------------------------------------
    // Environment.
    // ------------------------------------------------------------------

    int envCount();

    byte[] envNameAt(int index);

    byte[] envValueAt(int index);

    /**
     * Look up an env var by name. Returns {@code null} if unset. The
     * caller must not mutate the returned array.
     */
    byte[] envLookup(byte[] name);

    // ------------------------------------------------------------------
    // Exit.
    // ------------------------------------------------------------------

    /**
     * Terminate the guest with the given exit code. Callers must
     * treat this as never-returning; the shim signals the Endive
     * runtime by throwing a {@link WasiP2EndiveShim.ExitTrap}.
     */
    void procExit(int status);

    // ------------------------------------------------------------------
    // Clocks.
    // ------------------------------------------------------------------

    /**
     * Nanoseconds since an unspecified but monotonically increasing
     * epoch. Guaranteed non-decreasing on the same process.
     */
    long clockMonotonicNowNs();

    /** Nanoseconds since the Unix epoch. */
    long clockWallNowNs();

    /** Best-effort resolution of the monotonic clock, in nanoseconds. */
    long clockMonotonicResolutionNs();

    // ------------------------------------------------------------------
    // Random.
    // ------------------------------------------------------------------

    /** Fill {@code n} bytes of cryptographic-strength randomness. */
    byte[] randomGetBytes(int n);

    // ------------------------------------------------------------------
    // Byte streams.
    // ------------------------------------------------------------------

    /**
     * Read up to {@code maxLen} bytes from stdin. Returns a zero-length
     * array on EOF. Failures return {@code null}; the shim maps that to
     * {@link HostErrorCode#IO}.
     */
    byte[] streamStdinRead(int maxLen);

    /**
     * Write {@code bytes} to stdout. Returns the number of bytes
     * accepted, or a negative {@link HostErrorCode} on failure.
     */
    int streamStdoutWrite(byte[] bytes);

    /**
     * Write {@code bytes} to stderr. Returns the number of bytes
     * accepted, or a negative {@link HostErrorCode} on failure.
     */
    int streamStderrWrite(byte[] bytes);

    // ------------------------------------------------------------------
    // Filesystem.
    // ------------------------------------------------------------------

    int fsPreopenCount();

    byte[] fsPreopenName(int index);

    /**
     * Open {@code path} under preopen {@code dir}. Returns the
     * descriptor id on success, a negative {@link HostErrorCode} on
     * failure.
     */
    int fsOpen(int dir, byte[] path, int flags);

    /**
     * Read up to {@code maxLen} bytes from {@code fd}. Returns the
     * bytes on success (empty on EOF) or {@code null} on failure.
     */
    byte[] fsRead(int fd, int maxLen);

    int fsWrite(int fd, byte[] bytes);

    int fsClose(int fd);

    /**
     * File-kind discriminator. Must match the ordinal encoding used by
     * the Rust {@code FsKind} enum on the guest side.
     */
    enum FsKind {
        REGULAR_FILE,
        DIRECTORY,
        SYMLINK,
        OTHER,
    }

    /** File metadata; kept trivial for the scaffold. */
    final class FsStat {
        private final FsKind kind;
        private final long sizeBytes;
        private final long mtimeNs;

        public FsStat(FsKind kind, long sizeBytes, long mtimeNs) {
            this.kind = kind;
            this.sizeBytes = sizeBytes;
            this.mtimeNs = mtimeNs;
        }

        public FsKind kind() {
            return kind;
        }

        public long sizeBytes() {
            return sizeBytes;
        }

        public long mtimeNs() {
            return mtimeNs;
        }
    }

    /**
     * Stat the descriptor. Returns {@code null} on failure; the shim
     * maps that to {@link HostErrorCode#IO}.
     */
    FsStat fsStat(int fd);
}
