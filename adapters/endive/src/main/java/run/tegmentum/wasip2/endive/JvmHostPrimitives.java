package run.tegmentum.wasip2.endive;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.StandardOpenOption;
import java.security.SecureRandom;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Reference implementation of {@link HostPrimitives} against the JVM's stock APIs — {@link System},
 * {@link java.io.InputStream}, {@link java.nio.file.Files}, {@link java.security.SecureRandom},
 * {@link java.time.Instant} via {@link System#currentTimeMillis()}, {@link System#nanoTime()}.
 *
 * <p>Everything here is deliberately minimal: this is the JVM edge of the sandwich, not a
 * WASI-in-Java runtime. See {@code wit/host-primitives.wit} for the contract.
 *
 * <p>Instances are cheap; callers typically create one per Endive runtime that will host
 * wasi-p2-*.wasm modules. The class is safe to share across threads only if the underlying JVM
 * streams ({@link System#in}, {@link System#out}) are being treated as thread safe by the embedder.
 */
public final class JvmHostPrimitives implements HostPrimitives {

  private final List<String> args;
  private final LinkedHashMap<String, String> env;
  private final InputStream stdin;
  private final OutputStream stdout;
  private final OutputStream stderr;
  private final SecureRandom random;
  private final List<Path> preopens;

  /**
   * Per-instance monotonic epoch, in nanoseconds. Every call to {@link #clockMonotonicNowNs()}
   * returns the elapsed nanoseconds since this reference, so callers cannot infer the JVM's uptime.
   */
  private final long monotonicEpochNs;

  // fd -> open channel state. AtomicInteger avoids fd 0 (reserved for the
  // "invalid" sentinel across the boundary).
  private final AtomicInteger nextFd = new AtomicInteger(1);
  private final Map<Integer, OpenFd> openFds = new HashMap<>();

  /** Convenience: JVM defaults for args, env, stdio; empty preopen set. */
  public JvmHostPrimitives() {
    this(
        Collections.singletonList("wasi-p2-guest"),
        new LinkedHashMap<>(System.getenv()),
        System.in,
        System.out,
        System.err,
        Collections.emptyList());
  }

  /**
   * Full constructor for tests / embedders that need to control the process view exposed to the
   * guest.
   */
  public JvmHostPrimitives(
      List<String> args,
      LinkedHashMap<String, String> env,
      InputStream stdin,
      OutputStream stdout,
      OutputStream stderr,
      List<Path> preopens) {
    this.args = new ArrayList<>(args);
    this.env = new LinkedHashMap<>(env);
    this.stdin = stdin;
    this.stdout = stdout;
    this.stderr = stderr;
    this.random = new SecureRandom();
    this.preopens = new ArrayList<>(preopens);
    this.monotonicEpochNs = System.nanoTime();
  }

  // ------------------------------------------------------------------
  // Args.
  // ------------------------------------------------------------------

  @Override
  public int argsCount() {
    return args.size();
  }

  @Override
  public byte[] argsGet(int index) {
    return args.get(index).getBytes(StandardCharsets.UTF_8);
  }

  // ------------------------------------------------------------------
  // Environment.
  // ------------------------------------------------------------------

  @Override
  public int envCount() {
    return env.size();
  }

  @Override
  public byte[] envNameAt(int index) {
    return entryAt(index).getKey().getBytes(StandardCharsets.UTF_8);
  }

  @Override
  public byte[] envValueAt(int index) {
    return entryAt(index).getValue().getBytes(StandardCharsets.UTF_8);
  }

  @Override
  public byte[] envLookup(byte[] name) {
    String key = new String(name, StandardCharsets.UTF_8);
    String v = env.get(key);
    return v == null ? null : v.getBytes(StandardCharsets.UTF_8);
  }

  private Map.Entry<String, String> entryAt(int index) {
    int i = 0;
    for (Map.Entry<String, String> e : env.entrySet()) {
      if (i == index) {
        return e;
      }
      i++;
    }
    throw new IndexOutOfBoundsException("env index " + index + " out of " + env.size());
  }

  // ------------------------------------------------------------------
  // Exit.
  // ------------------------------------------------------------------

  @Override
  public void procExit(int status) {
    // The shim catches this and translates it into a synthetic trap;
    // we deliberately do NOT call System.exit(...) because that would
    // kill the embedding host along with the guest.
    throw new WasiP2EndiveShim.ExitTrap(status);
  }

  // ------------------------------------------------------------------
  // Clocks.
  // ------------------------------------------------------------------

  @Override
  public long clockMonotonicNowNs() {
    long delta = System.nanoTime() - monotonicEpochNs;
    return delta < 0 ? 0 : delta;
  }

  @Override
  public long clockWallNowNs() {
    long ms = System.currentTimeMillis();
    return Math.multiplyExact(ms, 1_000_000L);
  }

  @Override
  public long clockMonotonicResolutionNs() {
    // System.nanoTime resolution is platform-dependent; report 1 ns as a
    // best-effort ceiling since the guest primarily needs "positive".
    return 1L;
  }

  // ------------------------------------------------------------------
  // Random.
  // ------------------------------------------------------------------

  @Override
  public byte[] randomGetBytes(int n) {
    byte[] out = new byte[n];
    random.nextBytes(out);
    return out;
  }

  // ------------------------------------------------------------------
  // Byte streams.
  // ------------------------------------------------------------------

  @Override
  public byte[] streamStdinRead(int maxLen) {
    if (maxLen <= 0) {
      return new byte[0];
    }
    try {
      int avail = stdin.available();
      int cap = Math.max(1, Math.min(avail == 0 ? maxLen : avail, maxLen));
      byte[] buf = new byte[cap];
      int n = stdin.read(buf, 0, cap);
      if (n <= 0) {
        return new byte[0];
      }
      return n == cap ? buf : Arrays.copyOf(buf, n);
    } catch (IOException e) {
      return null;
    }
  }

  @Override
  public int streamStdoutWrite(byte[] bytes) {
    return writeAll(stdout, bytes);
  }

  @Override
  public int streamStderrWrite(byte[] bytes) {
    return writeAll(stderr, bytes);
  }

  private int writeAll(OutputStream sink, byte[] bytes) {
    try {
      sink.write(bytes);
      if (sink instanceof PrintStream) {
        ((PrintStream) sink).flush();
      } else {
        sink.flush();
      }
      return bytes.length;
    } catch (IOException e) {
      return HostErrorCode.IO.code();
    }
  }

  // ------------------------------------------------------------------
  // Filesystem.
  // ------------------------------------------------------------------

  @Override
  public int fsPreopenCount() {
    return preopens.size();
  }

  @Override
  public byte[] fsPreopenName(int index) {
    return preopens.get(index).toString().getBytes(StandardCharsets.UTF_8);
  }

  @Override
  public int fsOpen(int dir, byte[] path, int flags) {
    if (dir < 0 || dir >= preopens.size()) {
      return HostErrorCode.INVALID_ARGUMENT.code();
    }
    Path base = preopens.get(dir);
    Path candidate = base.resolve(new String(path, StandardCharsets.UTF_8)).normalize();
    if (!candidate.startsWith(base.normalize())) {
      return HostErrorCode.PERMISSION_DENIED.code();
    }
    Set<StandardOpenOption> opts = openOptionsFromFlags(flags);
    try {
      java.nio.channels.SeekableByteChannel ch =
          Files.newByteChannel(candidate, opts.toArray(new StandardOpenOption[0]));
      int fd = nextFd.getAndIncrement();
      openFds.put(fd, new OpenFd(candidate, ch));
      return fd;
    } catch (java.nio.file.NoSuchFileException e) {
      return HostErrorCode.NOT_FOUND.code();
    } catch (java.nio.file.AccessDeniedException e) {
      return HostErrorCode.PERMISSION_DENIED.code();
    } catch (IOException e) {
      return HostErrorCode.IO.code();
    }
  }

  private static Set<StandardOpenOption> openOptionsFromFlags(int flags) {
    Set<StandardOpenOption> out = new HashSet<>();
    boolean read = (flags & 0b0001) != 0;
    boolean write = (flags & 0b0010) != 0;
    boolean create = (flags & 0b0100) != 0;
    boolean truncate = (flags & 0b1000) != 0;
    if (read) {
      out.add(StandardOpenOption.READ);
    }
    if (write) {
      out.add(StandardOpenOption.WRITE);
    }
    if (create) {
      out.add(StandardOpenOption.CREATE);
    }
    if (truncate) {
      out.add(StandardOpenOption.TRUNCATE_EXISTING);
    }
    if (out.isEmpty()) {
      out.add(StandardOpenOption.READ);
    }
    return out;
  }

  @Override
  public byte[] fsRead(int fd, int maxLen) {
    OpenFd f = openFds.get(fd);
    if (f == null) {
      return null;
    }
    java.nio.ByteBuffer buf = java.nio.ByteBuffer.allocate(Math.max(0, maxLen));
    try {
      int n = f.channel.read(buf);
      if (n <= 0) {
        return new byte[0];
      }
      byte[] out = new byte[n];
      buf.flip();
      buf.get(out);
      return out;
    } catch (IOException e) {
      return null;
    }
  }

  @Override
  public int fsWrite(int fd, byte[] bytes) {
    OpenFd f = openFds.get(fd);
    if (f == null) {
      return HostErrorCode.INVALID_ARGUMENT.code();
    }
    try {
      int n = f.channel.write(java.nio.ByteBuffer.wrap(bytes));
      return n < 0 ? 0 : n;
    } catch (IOException e) {
      return HostErrorCode.IO.code();
    }
  }

  @Override
  public int fsClose(int fd) {
    OpenFd f = openFds.remove(fd);
    if (f == null) {
      return HostErrorCode.INVALID_ARGUMENT.code();
    }
    try {
      f.channel.close();
      return 0;
    } catch (IOException e) {
      return HostErrorCode.IO.code();
    }
  }

  @Override
  public FsStat fsStat(int fd) {
    OpenFd f = openFds.get(fd);
    if (f == null) {
      return null;
    }
    try {
      java.nio.file.attribute.BasicFileAttributes attrs =
          Files.readAttributes(f.path, java.nio.file.attribute.BasicFileAttributes.class);
      FsKind kind;
      if (attrs.isRegularFile()) {
        kind = FsKind.REGULAR_FILE;
      } else if (attrs.isDirectory()) {
        kind = FsKind.DIRECTORY;
      } else if (attrs.isSymbolicLink()) {
        kind = FsKind.SYMLINK;
      } else {
        kind = FsKind.OTHER;
      }
      return new FsStat(
          kind,
          attrs.size(),
          attrs.lastModifiedTime().to(java.util.concurrent.TimeUnit.NANOSECONDS));
    } catch (IOException e) {
      return null;
    }
  }

  @Override
  public FsStat fsStatAt(int dir, byte[] path, boolean followSymlinks) {
    Path target = resolveUnderPreopen(dir, path);
    if (target == null) {
      return null;
    }
    try {
      java.nio.file.LinkOption[] opts =
          followSymlinks
              ? new java.nio.file.LinkOption[0]
              : new java.nio.file.LinkOption[] {java.nio.file.LinkOption.NOFOLLOW_LINKS};
      java.nio.file.attribute.BasicFileAttributes attrs =
          Files.readAttributes(target, java.nio.file.attribute.BasicFileAttributes.class, opts);
      FsKind kind;
      if (attrs.isRegularFile()) {
        kind = FsKind.REGULAR_FILE;
      } else if (attrs.isDirectory()) {
        kind = FsKind.DIRECTORY;
      } else if (attrs.isSymbolicLink()) {
        kind = FsKind.SYMLINK;
      } else {
        kind = FsKind.OTHER;
      }
      return new FsStat(
          kind,
          attrs.size(),
          attrs.lastModifiedTime().to(java.util.concurrent.TimeUnit.NANOSECONDS));
    } catch (IOException e) {
      return null;
    }
  }

  @Override
  public int fsSync(int fd) {
    return syncImpl(fd, true);
  }

  @Override
  public int fsSyncData(int fd) {
    return syncImpl(fd, false);
  }

  private int syncImpl(int fd, boolean metadata) {
    OpenFd f = openFds.get(fd);
    if (f == null) {
      return HostErrorCode.INVALID_ARGUMENT.code();
    }
    if (f.channel instanceof java.nio.channels.FileChannel) {
      java.nio.channels.FileChannel fc = (java.nio.channels.FileChannel) f.channel;
      try {
        fc.force(metadata);
        return 0;
      } catch (IOException e) {
        return HostErrorCode.IO.code();
      }
    }
    // Non-FileChannel — no durable backing to sync. Treat as no-op.
    return 0;
  }

  @Override
  public int fsTruncate(int fd, long size) {
    OpenFd f = openFds.get(fd);
    if (f == null) {
      return HostErrorCode.INVALID_ARGUMENT.code();
    }
    if (size < 0) {
      return HostErrorCode.INVALID_ARGUMENT.code();
    }
    try {
      long current = f.channel.size();
      if (size < current) {
        f.channel.truncate(size);
      } else if (size > current) {
        // Extend with zeros. Preserve position.
        long pos = f.channel.position();
        f.channel.position(size - 1);
        f.channel.write(java.nio.ByteBuffer.wrap(new byte[] {0}));
        f.channel.position(pos);
      }
      return 0;
    } catch (IOException e) {
      return HostErrorCode.IO.code();
    }
  }

  @Override
  public int fsMkdirAt(int dir, byte[] path) {
    Path resolved = resolveUnderPreopen(dir, path);
    if (resolved == null) {
      return HostErrorCode.PERMISSION_DENIED.code();
    }
    try {
      Files.createDirectory(resolved);
      return 0;
    } catch (java.nio.file.FileAlreadyExistsException e) {
      return HostErrorCode.INVALID_ARGUMENT.code();
    } catch (java.nio.file.NoSuchFileException e) {
      return HostErrorCode.NOT_FOUND.code();
    } catch (IOException e) {
      return HostErrorCode.IO.code();
    }
  }

  @Override
  public int fsUnlinkAt(int dir, byte[] path) {
    Path resolved = resolveUnderPreopen(dir, path);
    if (resolved == null) {
      return HostErrorCode.PERMISSION_DENIED.code();
    }
    try {
      if (Files.isDirectory(resolved, java.nio.file.LinkOption.NOFOLLOW_LINKS)) {
        return HostErrorCode.INVALID_ARGUMENT.code();
      }
      Files.delete(resolved);
      return 0;
    } catch (java.nio.file.NoSuchFileException e) {
      return HostErrorCode.NOT_FOUND.code();
    } catch (IOException e) {
      return HostErrorCode.IO.code();
    }
  }

  @Override
  public int fsRmdirAt(int dir, byte[] path) {
    Path resolved = resolveUnderPreopen(dir, path);
    if (resolved == null) {
      return HostErrorCode.PERMISSION_DENIED.code();
    }
    try {
      if (!Files.isDirectory(resolved, java.nio.file.LinkOption.NOFOLLOW_LINKS)) {
        return HostErrorCode.INVALID_ARGUMENT.code();
      }
      Files.delete(resolved);
      return 0;
    } catch (java.nio.file.NoSuchFileException e) {
      return HostErrorCode.NOT_FOUND.code();
    } catch (java.nio.file.DirectoryNotEmptyException e) {
      return HostErrorCode.INVALID_ARGUMENT.code();
    } catch (IOException e) {
      return HostErrorCode.IO.code();
    }
  }

  @Override
  public int fsRenameAt(int fromDir, byte[] fromPath, int toDir, byte[] toPath) {
    Path src = resolveUnderPreopen(fromDir, fromPath);
    Path dst = resolveUnderPreopen(toDir, toPath);
    if (src == null || dst == null) {
      return HostErrorCode.PERMISSION_DENIED.code();
    }
    try {
      Files.move(src, dst, java.nio.file.StandardCopyOption.ATOMIC_MOVE);
      return 0;
    } catch (java.nio.file.NoSuchFileException e) {
      return HostErrorCode.NOT_FOUND.code();
    } catch (java.nio.file.AtomicMoveNotSupportedException e) {
      try {
        Files.move(src, dst, java.nio.file.StandardCopyOption.REPLACE_EXISTING);
        return 0;
      } catch (IOException ee) {
        return HostErrorCode.IO.code();
      }
    } catch (IOException e) {
      return HostErrorCode.IO.code();
    }
  }

  // ---------------------------------------------------------------
  // Step 2-tail fs primitives (docs/host-primitives-fs-sockets.md §3.1)
  //
  // fs-pread / fs-pwrite mirror POSIX pread/pwrite via
  // SeekableByteChannel.position() save/read/restore.  fs-symlink-at /
  // fs-link-at use java.nio.file.Files.createSymbolicLink /
  // createLink.  All follow the "resolve under a preopen or an
  // open-fd's Path" pattern established by the earlier step-1
  // primitives (fs-mkdir-at etc).
  // ---------------------------------------------------------------

  @Override
  public byte[] fsPread(int fd, long offset, int maxLen) {
    OpenFd f = openFds.get(fd);
    if (f == null) {
      return null;
    }
    java.nio.ByteBuffer buf = java.nio.ByteBuffer.allocate(Math.max(0, maxLen));
    try {
      long saved = f.channel.position();
      try {
        f.channel.position(offset);
        int n = f.channel.read(buf);
        if (n <= 0) {
          return new byte[0];
        }
        byte[] out = new byte[n];
        buf.flip();
        buf.get(out);
        return out;
      } finally {
        // Restore the descriptor's current position — pread must
        // NOT move it (POSIX semantics).
        f.channel.position(saved);
      }
    } catch (IOException e) {
      return null;
    }
  }

  @Override
  public int fsPwrite(int fd, long offset, byte[] bytes) {
    OpenFd f = openFds.get(fd);
    if (f == null) {
      return HostErrorCode.INVALID_ARGUMENT.code();
    }
    try {
      long saved = f.channel.position();
      try {
        f.channel.position(offset);
        int n = f.channel.write(java.nio.ByteBuffer.wrap(bytes));
        return n < 0 ? 0 : n;
      } finally {
        f.channel.position(saved);
      }
    } catch (IOException e) {
      return HostErrorCode.IO.code();
    }
  }

  @Override
  public int fsSymlinkAt(int dir, byte[] targetPath, byte[] linkPath) {
    Path link = resolveUnderPreopen(dir, linkPath);
    if (link == null) {
      return HostErrorCode.PERMISSION_DENIED.code();
    }
    // Target is stored verbatim — POSIX symlinkat semantics.  The
    // target string is NOT resolved to a Path (relative targets stay
    // relative to the link's containing directory at read time).
    String targetStr = new String(targetPath, StandardCharsets.UTF_8);
    try {
      Files.createSymbolicLink(link, java.nio.file.Paths.get(targetStr));
      return 0;
    } catch (java.nio.file.FileAlreadyExistsException e) {
      return HostErrorCode.INVALID_ARGUMENT.code();
    } catch (UnsupportedOperationException e) {
      // Windows w/o developer mode + some sandbox jails.  No
      // `unsupported` arm on host-error (yet) — surface as INTERNAL
      // which the guest treats as a generic failure.  When
      // `wouldblock` lands per §3.2 the same variant landing could
      // add `unsupported` and this arm can move.
      return HostErrorCode.INTERNAL.code();
    } catch (IOException e) {
      return HostErrorCode.IO.code();
    }
  }

  @Override
  public int fsLinkAt(
      int fromDir, byte[] fromPath, boolean followSymlinks, int toDir, byte[] toPath) {
    Path src = resolveUnderPreopen(fromDir, fromPath);
    Path dst = resolveUnderPreopen(toDir, toPath);
    if (src == null || dst == null) {
      return HostErrorCode.PERMISSION_DENIED.code();
    }
    try {
      // POSIX linkat with AT_SYMLINK_FOLLOW = 1 resolves the source
      // symlink and links the target inode; without it, the source's
      // own inode (which for a symlink is the symlink itself) is the
      // link target. Files.createLink follows Files.createLink's
      // native-linkat semantics (POSIX default is no-follow), so
      // pre-resolve via toRealPath when the caller asks to follow.
      Path effectiveSrc = followSymlinks ? src.toRealPath() : src;
      Files.createLink(dst, effectiveSrc);
      return 0;
    } catch (java.nio.file.FileAlreadyExistsException e) {
      return HostErrorCode.INVALID_ARGUMENT.code();
    } catch (java.nio.file.NoSuchFileException e) {
      return HostErrorCode.NOT_FOUND.code();
    } catch (UnsupportedOperationException e) {
      // Some filesystems (FAT/exFAT/CDFS) don't support hardlinks.
      // Same "no unsupported arm on host-error yet" note as
      // fsSymlinkAt above.
      return HostErrorCode.INTERNAL.code();
    } catch (IOException e) {
      return HostErrorCode.IO.code();
    }
  }

  // Cache for the successful readlink result so `fsReadlinkAt` can
  // return `byte[]` in one round-trip.  The codegen'd `_len`/`_read`
  // split would otherwise require two host calls with the same args;
  // instead the shim resolves once here and hands the byte[] straight
  // back — the Rust host mirror splits it into the two extern calls
  // itself.
  @Override
  public byte[] fsReadlinkAt(int dir, byte[] path) {
    Path link = resolveUnderPreopen(dir, path);
    if (link == null) {
      return null;
    }
    try {
      Path target = Files.readSymbolicLink(link);
      // Preserve the raw target string exactly as stored — do not
      // normalize or absolutize.
      return target.toString().getBytes(StandardCharsets.UTF_8);
    } catch (UnsupportedOperationException | IOException e) {
      return null;
    }
  }

  @Override
  public int fsSetTimes(int fd, long atimeNs, long mtimeNs) {
    OpenFd f = openFds.get(fd);
    if (f == null) {
      return HostErrorCode.INVALID_ARGUMENT.code();
    }
    try {
      applyTimes(f.path, atimeNs, mtimeNs, true);
      return 0;
    } catch (IOException e) {
      return HostErrorCode.IO.code();
    }
  }

  @Override
  public int fsSetTimesAt(
      int dir, byte[] path, long atimeNs, long mtimeNs, boolean followSymlinks) {
    Path target = resolveUnderPreopen(dir, path);
    if (target == null) {
      return HostErrorCode.PERMISSION_DENIED.code();
    }
    try {
      applyTimes(target, atimeNs, mtimeNs, followSymlinks);
      return 0;
    } catch (java.nio.file.NoSuchFileException e) {
      return HostErrorCode.NOT_FOUND.code();
    } catch (IOException e) {
      return HostErrorCode.IO.code();
    }
  }

  // UTIME_OMIT-equivalent: u64::MAX preserves the current value.
  private static void applyTimes(Path p, long atimeNs, long mtimeNs, boolean followSymlinks)
      throws IOException {
    java.nio.file.LinkOption[] opts =
        followSymlinks
            ? new java.nio.file.LinkOption[0]
            : new java.nio.file.LinkOption[] {java.nio.file.LinkOption.NOFOLLOW_LINKS};
    java.nio.file.attribute.BasicFileAttributeView view =
        Files.getFileAttributeView(p, java.nio.file.attribute.BasicFileAttributeView.class, opts);
    java.nio.file.attribute.FileTime atime =
        atimeNs == -1L
            ? null
            : java.nio.file.attribute.FileTime.from(
                atimeNs, java.util.concurrent.TimeUnit.NANOSECONDS);
    java.nio.file.attribute.FileTime mtime =
        mtimeNs == -1L
            ? null
            : java.nio.file.attribute.FileTime.from(
                mtimeNs, java.util.concurrent.TimeUnit.NANOSECONDS);
    view.setTimes(mtime, atime, null);
  }

  private Path resolveUnderPreopen(int dir, byte[] pathBytes) {
    if (dir < 0 || dir >= preopens.size()) {
      return null;
    }
    Path base = preopens.get(dir);
    Path candidate = base.resolve(new String(pathBytes, StandardCharsets.UTF_8)).normalize();
    if (!candidate.startsWith(base.normalize())) {
      return null;
    }
    return candidate;
  }

  /** Small holder for an open descriptor and its path. */
  private static final class OpenFd {
    final Path path;
    final java.nio.channels.SeekableByteChannel channel;

    OpenFd(Path path, java.nio.channels.SeekableByteChannel channel) {
      this.path = path;
      this.channel = channel;
    }
  }

  /** Convenience factory: JVM env / stdio / no preopens, no argv. */
  public static JvmHostPrimitives defaults() {
    return new JvmHostPrimitives();
  }

  /**
   * Convenience factory: string-list preopens. Useful for tests that want to expose a specific
   * directory under a stable id.
   */
  public static JvmHostPrimitives withPreopens(String... paths) {
    List<Path> resolved = new ArrayList<>();
    for (String p : paths) {
      resolved.add(Paths.get(p).toAbsolutePath());
    }
    return new JvmHostPrimitives(
        Collections.singletonList("wasi-p2-guest"),
        new LinkedHashMap<>(System.getenv()),
        System.in,
        System.out,
        System.err,
        resolved);
  }
}
