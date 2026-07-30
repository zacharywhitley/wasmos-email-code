package run.tegmentum.wasip2.endive;

import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.HashMap;
import java.util.Map;
import java.util.function.Function;
import run.endive.runtime.ExportFunction;
import run.endive.runtime.ImportFunction;
import run.endive.runtime.ImportValues;
import run.endive.runtime.Instance;
import run.endive.runtime.Memory;
import run.endive.runtime.WasmFunctionHandle;
import run.endive.wasm.Parser;
import run.endive.wasm.WasmEngineException;
import run.endive.wasm.WasmModule;
import run.endive.wasm.types.FunctionImport;
import run.endive.wasm.types.FunctionType;
import run.endive.wasm.types.Import;
import run.endive.wasm.types.ImportSection;
import run.endive.wasm.types.TypeSection;

/**
 * Wires a wasi-p2-*.wasm module's {@code wasip2_host.*} imports to a {@link HostPrimitives}
 * implementation, then instantiates it on Endive.
 *
 * <p>The shim knows the ~30 leaf primitives in {@code wit/host-primitives.wit} by name: for each
 * name in the loaded module's import section under {@code wasip2_host}, it looks up a matching Java
 * lambda and registers it as an Endive {@link ImportFunction}. Any {@code wasip2_host.*} import the
 * module asks for that this shim does not implement causes construction to fail loudly — better
 * than trapping at first call.
 *
 * <h2>Byte transport</h2>
 *
 * <p>Every primitive that would return a string or byte-list on the WIT side is decomposed into a
 * {@code *_len} query followed by a {@code *_read(index, out_ptr, out_cap)} write. The shim borrows
 * the guest's exported {@code memory} to copy the bytes into. This keeps the sandwich free of any
 * wit-bindgen / cabi_realloc runtime requirement.
 *
 * <h2>Exit</h2>
 *
 * <p>{@link HostPrimitives#procExit(int)} throws {@link ExitTrap}. The import lambda for {@code
 * proc_exit} rethrows it as a {@link WasmEngineException} so Endive unwinds the instance cleanly.
 * Callers can check for it after invoking {@link #run(String, long...)}.
 */
public final class WasiP2EndiveShim {

  /** Wasm import module name every wasi-p2-* crate targets. */
  public static final String HOST_MODULE = "wasip2_host";

  /**
   * Trap-shaped exception thrown out of {@code proc_exit}. Captured here to signal "clean exit"
   * rather than "unlinked call".
   */
  public static final class ExitTrap extends RuntimeException {
    private static final long serialVersionUID = 1L;
    private final int status;

    public ExitTrap(int status) {
      super("wasi:cli/exit.exit(" + status + ")");
      this.status = status;
    }

    public int status() {
      return status;
    }
  }

  private final HostPrimitives host;
  private final Instance instance;
  private final Memory memory;

  private WasiP2EndiveShim(HostPrimitives host, Instance instance, Memory memory) {
    this.host = host;
    this.instance = instance;
    this.memory = memory;
  }

  // ------------------------------------------------------------------
  // Construction / loading.
  // ------------------------------------------------------------------

  /** Load a wasi-p2-*.wasm blob from bytes and instantiate it. */
  public static WasiP2EndiveShim load(byte[] wasmBytes, HostPrimitives host) {
    WasmModule module = Parser.parse(wasmBytes);
    // Two-phase instantiation because import lambdas need the memory,
    // but the memory only exists after Instance is built. We create a
    // placeholder MemoryBox that every import closes over, then fill
    // it in once the instance exists.
    MemoryBox mbox = new MemoryBox();
    ImportValues.Builder ivb = ImportValues.builder();
    Map<String, ImportBinder> binders = binders();

    ImportSection imports = module.importSection();
    TypeSection types = module.typeSection();
    for (int i = 0; i < imports.importCount(); i++) {
      Import imp = imports.getImport(i);
      if (!HOST_MODULE.equals(imp.module())) {
        // Not our concern — other WIT interfaces (or shared linking
        // wiring) would be resolved by a different shim.
        continue;
      }
      if (!(imp instanceof FunctionImport)) {
        continue;
      }
      FunctionImport fi = (FunctionImport) imp;
      FunctionType ft = types.getType(fi.typeIndex());
      ImportBinder binder = binders.get(fi.name());
      if (binder == null) {
        throw new IllegalStateException(
            "wasi-p2 module imports "
                + HOST_MODULE
                + "."
                + fi.name()
                + " but the Endive shim has no binding for it");
      }
      WasmFunctionHandle handle = binder.bind(host, mbox);
      ivb.addFunction(new ImportFunction(HOST_MODULE, fi.name(), ft, handle));
    }

    Instance inst = Instance.builder(module).withImportValues(ivb.build()).build();
    Memory mem = inst.exports().memory("memory");
    mbox.set(mem);
    return new WasiP2EndiveShim(host, inst, mem);
  }

  /** Load a wasi-p2-*.wasm blob from a filesystem path. Convenience. */
  public static WasiP2EndiveShim load(Path wasm, HostPrimitives host) throws IOException {
    return load(Files.readAllBytes(wasm), host);
  }

  /**
   * Locate a wasi-p2-*.wasm blob by module basename (e.g. {@code "wasi_p2_clocks"}). Search order:
   *
   * <ol>
   *   <li>{@code -Dwasi.p2.rs.wasm.<name>=/absolute/path}
   *   <li>{@code -Dwasi.p2.rs.wasm.dir=/absolute/path}, joined with the filename {@code
   *       <name>.wasm}
   *   <li>classpath resource {@code /<name>.wasm}
   *   <li>fallback filesystem paths relative to {@code adapters/endive/}
   * </ol>
   *
   * Returns {@code null} when nothing matches — callers use this to skip a test cleanly on a fresh
   * checkout.
   */
  public static byte[] locateWasmOrNull(String basename) {
    String override = System.getProperty("wasi.p2.rs.wasm." + basename);
    if (override != null && !override.isEmpty()) {
      return readOrNull(Paths.get(override));
    }
    String dir = System.getProperty("wasi.p2.rs.wasm.dir");
    if (dir != null && !dir.isEmpty()) {
      byte[] b = readOrNull(Paths.get(dir, basename + ".wasm"));
      if (b != null) {
        return b;
      }
    }
    try (InputStream is = WasiP2EndiveShim.class.getResourceAsStream("/" + basename + ".wasm")) {
      if (is != null) {
        return is.readAllBytes();
      }
    } catch (IOException e) {
      // fall through
    }
    String[] fallbacks = {
      "../../target/wasm32-unknown-unknown/release/" + basename + ".wasm",
      "target/wasm32-unknown-unknown/release/" + basename + ".wasm",
    };
    for (String rel : fallbacks) {
      byte[] b = readOrNull(Paths.get(rel));
      if (b != null) {
        return b;
      }
    }
    return null;
  }

  private static byte[] readOrNull(Path p) {
    try {
      return Files.isRegularFile(p) ? Files.readAllBytes(p) : null;
    } catch (IOException e) {
      return null;
    }
  }

  // ------------------------------------------------------------------
  // Guest export access.
  // ------------------------------------------------------------------

  public Instance instance() {
    return instance;
  }

  public Memory memory() {
    return memory;
  }

  /** Call an exported function by name with {@code long[]} args. */
  public long[] run(String exportName, long... args) {
    ExportFunction f = instance.exports().function(exportName);
    return f.apply(args);
  }

  // ------------------------------------------------------------------
  // Import binders.
  //
  // One entry per primitive in wit/host-primitives.wit. Each entry
  // builds a WasmFunctionHandle that reads the guest args, calls the
  // matching HostPrimitives method, and writes any bytes back into
  // guest memory. Byte transports use the (len, read) pair
  // established by the Rust side in wasi-p2-common::host_primitives.
  // ------------------------------------------------------------------

  @FunctionalInterface
  private interface ImportBinder {
    WasmFunctionHandle bind(HostPrimitives host, MemoryBox mbox);
  }

  private static Map<String, ImportBinder> binders() {
    Map<String, ImportBinder> m = new HashMap<>();

    // Args.
    m.put("args_count", (h, mb) -> (inst, args) -> new long[] {h.argsCount()});
    m.put("args_get_len", stringLen(HostPrimitives::argsGet));
    m.put("args_get_read", stringRead(HostPrimitives::argsGet));

    // Env.
    m.put("env_count", (h, mb) -> (inst, args) -> new long[] {h.envCount()});
    m.put("env_name_len", stringLen(HostPrimitives::envNameAt));
    m.put("env_name_read", stringRead(HostPrimitives::envNameAt));
    m.put("env_value_len", stringLen(HostPrimitives::envValueAt));
    m.put("env_value_read", stringRead(HostPrimitives::envValueAt));

    // Exit.
    m.put(
        "proc_exit",
        (h, mb) ->
            (inst, args) -> {
              int status = (int) args[0];
              try {
                h.procExit(status);
              } catch (ExitTrap et) {
                throw new WasmEngineException(et.getMessage());
              }
              throw new WasmEngineException("proc_exit returned"); // unreachable
            });

    // Clocks.
    m.put(
        "clock_monotonic_now_ns", (h, mb) -> (inst, args) -> new long[] {h.clockMonotonicNowNs()});
    m.put("clock_wall_now_ns", (h, mb) -> (inst, args) -> new long[] {h.clockWallNowNs()});
    m.put(
        "clock_monotonic_resolution_ns",
        (h, mb) -> (inst, args) -> new long[] {h.clockMonotonicResolutionNs()});

    // Random.
    m.put(
        "random_get_bytes",
        (h, mb) ->
            (inst, args) -> {
              int outPtr = (int) args[0];
              int outLen = (int) args[1];
              byte[] bytes = h.randomGetBytes(outLen);
              mb.get().write(outPtr, bytes);
              return new long[0];
            });

    // Stdio.
    m.put(
        "stream_stdin_read",
        (h, mb) ->
            (inst, args) -> {
              int outPtr = (int) args[0];
              int outCap = (int) args[1];
              byte[] bytes = h.streamStdinRead(outCap);
              if (bytes == null) {
                return new long[] {HostErrorCode.IO.code()};
              }
              mb.get().write(outPtr, bytes);
              return new long[] {bytes.length};
            });
    m.put("stream_stdout_write", bytesInWithResult(h -> h::streamStdoutWrite));
    m.put("stream_stderr_write", bytesInWithResult(h -> h::streamStderrWrite));

    // Filesystem.
    m.put("fs_preopen_count", (h, mb) -> (inst, args) -> new long[] {h.fsPreopenCount()});
    m.put("fs_preopen_name_len", stringLen(HostPrimitives::fsPreopenName));
    m.put("fs_preopen_name_read", stringRead(HostPrimitives::fsPreopenName));
    m.put(
        "fs_open",
        (h, mb) ->
            (inst, args) -> {
              int dir = (int) args[0];
              int pathPtr = (int) args[1];
              int pathLen = (int) args[2];
              int flags = (int) args[3];
              byte[] path = mb.get().readBytes(pathPtr, pathLen);
              return new long[] {h.fsOpen(dir, path, flags)};
            });
    m.put(
        "fs_read",
        (h, mb) ->
            (inst, args) -> {
              int fd = (int) args[0];
              int outPtr = (int) args[1];
              int outCap = (int) args[2];
              byte[] bytes = h.fsRead(fd, outCap);
              if (bytes == null) {
                return new long[] {HostErrorCode.IO.code()};
              }
              mb.get().write(outPtr, bytes);
              return new long[] {bytes.length};
            });
    m.put(
        "fs_write",
        (h, mb) ->
            (inst, args) -> {
              int fd = (int) args[0];
              int inPtr = (int) args[1];
              int inLen = (int) args[2];
              byte[] bytes = mb.get().readBytes(inPtr, inLen);
              return new long[] {h.fsWrite(fd, bytes)};
            });
    m.put("fs_close", (h, mb) -> (inst, args) -> new long[] {h.fsClose((int) args[0])});
    m.put(
        "fs_stat",
        (h, mb) ->
            (inst, args) -> {
              int fd = (int) args[0];
              int outPtr = (int) args[1];
              HostPrimitives.FsStat st = h.fsStat(fd);
              if (st == null) {
                return new long[] {HostErrorCode.IO.code()};
              }
              Memory mem = mb.get();
              mem.writeI32(outPtr, st.kind().ordinal());
              mem.writeI32(outPtr + 4, 0);
              mem.writeLong(outPtr + 8, st.sizeBytes());
              mem.writeLong(outPtr + 16, st.mtimeNs());
              return new long[] {0};
            });

    // Filesystem — step 1 of docs/host-primitives-fs-sockets.md.
    // Durability + path ops. Each returns an int status (0 == Ok,
    // negative == host-error code).
    m.put("fs_sync", (h, mb) -> (inst, args) -> new long[] {h.fsSync((int) args[0])});
    m.put("fs_sync_data", (h, mb) -> (inst, args) -> new long[] {h.fsSyncData((int) args[0])});
    m.put(
        "fs_truncate",
        (h, mb) -> (inst, args) -> new long[] {h.fsTruncate((int) args[0], args[1])});
    m.put(
        "fs_mkdir_at",
        (h, mb) ->
            (inst, args) -> {
              int dir = (int) args[0];
              int pathPtr = (int) args[1];
              int pathLen = (int) args[2];
              byte[] path = mb.get().readBytes(pathPtr, pathLen);
              return new long[] {h.fsMkdirAt(dir, path)};
            });
    m.put(
        "fs_unlink_at",
        (h, mb) ->
            (inst, args) -> {
              int dir = (int) args[0];
              int pathPtr = (int) args[1];
              int pathLen = (int) args[2];
              byte[] path = mb.get().readBytes(pathPtr, pathLen);
              return new long[] {h.fsUnlinkAt(dir, path)};
            });
    m.put(
        "fs_rmdir_at",
        (h, mb) ->
            (inst, args) -> {
              int dir = (int) args[0];
              int pathPtr = (int) args[1];
              int pathLen = (int) args[2];
              byte[] path = mb.get().readBytes(pathPtr, pathLen);
              return new long[] {h.fsRmdirAt(dir, path)};
            });
    m.put(
        "fs_rename_at",
        (h, mb) ->
            (inst, args) -> {
              int fromDir = (int) args[0];
              int fromPathPtr = (int) args[1];
              int fromPathLen = (int) args[2];
              int toDir = (int) args[3];
              int toPathPtr = (int) args[4];
              int toPathLen = (int) args[5];
              Memory mem = mb.get();
              byte[] fromPath = mem.readBytes(fromPathPtr, fromPathLen);
              byte[] toPath = mem.readBytes(toPathPtr, toPathLen);
              return new long[] {h.fsRenameAt(fromDir, fromPath, toDir, toPath)};
            });

    // Step 2-tail fs primitives — positional I/O + symlink/hardlink.
    // Same wire shape as their step-1 siblings; each returns
    // negative HostErrorCode on failure or a scalar / byte-array on
    // success.  See docs/host-primitives-fs-sockets.md §3.1.
    m.put(
        "fs_pread",
        (h, mb) ->
            (inst, args) -> {
              // Mirrors the `fs_read` shim above: args are (fd,
              // offset, out_ptr, out_cap).  Java impl allocates
              // ByteBuffer of size min(maxLen, ...) so the returned
              // byte[] length is bounded by out_cap.
              int fd = (int) args[0];
              long offset = args[1];
              int outPtr = (int) args[2];
              int outCap = (int) args[3];
              byte[] bytes = h.fsPread(fd, offset, outCap);
              if (bytes == null) {
                return new long[] {HostErrorCode.IO.code()};
              }
              mb.get().write(outPtr, bytes);
              return new long[] {bytes.length};
            });
    m.put(
        "fs_pwrite",
        (h, mb) ->
            (inst, args) -> {
              int fd = (int) args[0];
              long offset = args[1];
              int bytesPtr = (int) args[2];
              int bytesLen = (int) args[3];
              byte[] bytes = mb.get().readBytes(bytesPtr, bytesLen);
              return new long[] {h.fsPwrite(fd, offset, bytes)};
            });
    m.put(
        "fs_symlink_at",
        (h, mb) ->
            (inst, args) -> {
              int dir = (int) args[0];
              int targetPtr = (int) args[1];
              int targetLen = (int) args[2];
              int linkPtr = (int) args[3];
              int linkLen = (int) args[4];
              Memory mem = mb.get();
              byte[] target = mem.readBytes(targetPtr, targetLen);
              byte[] link = mem.readBytes(linkPtr, linkLen);
              return new long[] {h.fsSymlinkAt(dir, target, link)};
            });
    m.put(
        "fs_link_at",
        (h, mb) ->
            (inst, args) -> {
              int fromDir = (int) args[0];
              int fromPathPtr = (int) args[1];
              int fromPathLen = (int) args[2];
              boolean follow = args[3] != 0;
              int toDir = (int) args[4];
              int toPathPtr = (int) args[5];
              int toPathLen = (int) args[6];
              Memory mem = mb.get();
              byte[] fromPath = mem.readBytes(fromPathPtr, fromPathLen);
              byte[] toPath = mem.readBytes(toPathPtr, toPathLen);
              return new long[] {h.fsLinkAt(fromDir, fromPath, follow, toDir, toPath)};
            });

    // Step-3 fs primitives — readlink + set-times (bool + result<string>
    // shapes; see docs/host-primitives-fs-sockets.md §3.1).
    // `fs_readlink_at` splits into (_len, _read) at the wire.  Both call
    // the same host method; the length side returns negative
    // HostErrorCode on failure (`null` from Java → IO error), zero+ on
    // success.
    m.put(
        "fs_readlink_at_len",
        (h, mb) ->
            (inst, args) -> {
              int dir = (int) args[0];
              int pathPtr = (int) args[1];
              int pathLen = (int) args[2];
              byte[] path = mb.get().readBytes(pathPtr, pathLen);
              byte[] target = h.fsReadlinkAt(dir, path);
              if (target == null) {
                return new long[] {HostErrorCode.IO.code()};
              }
              return new long[] {target.length};
            });
    m.put(
        "fs_readlink_at_read",
        (h, mb) ->
            (inst, args) -> {
              int dir = (int) args[0];
              int pathPtr = (int) args[1];
              int pathLen = (int) args[2];
              int outPtr = (int) args[3];
              int outCap = (int) args[4];
              byte[] path = mb.get().readBytes(pathPtr, pathLen);
              byte[] target = h.fsReadlinkAt(dir, path);
              if (target == null) {
                return new long[] {0};
              }
              int n = Math.min(target.length, outCap);
              if (n > 0) {
                mb.get()
                    .write(
                        outPtr, n == target.length ? target : java.util.Arrays.copyOf(target, n));
              }
              return new long[] {n};
            });
    m.put(
        "fs_set_times",
        (h, mb) ->
            (inst, args) -> {
              int fd = (int) args[0];
              long atime = args[1];
              long mtime = args[2];
              return new long[] {h.fsSetTimes(fd, atime, mtime)};
            });
    m.put(
        "fs_set_times_at",
        (h, mb) ->
            (inst, args) -> {
              int dir = (int) args[0];
              int pathPtr = (int) args[1];
              int pathLen = (int) args[2];
              long atime = args[3];
              long mtime = args[4];
              boolean follow = args[5] != 0;
              byte[] path = mb.get().readBytes(pathPtr, pathLen);
              return new long[] {h.fsSetTimesAt(dir, path, atime, mtime, follow)};
            });
    m.put(
        "fs_stat_at",
        (h, mb) ->
            (inst, args) -> {
              int dir = (int) args[0];
              int pathPtr = (int) args[1];
              int pathLen = (int) args[2];
              boolean follow = args[3] != 0;
              int outPtr = (int) args[4];
              byte[] path = mb.get().readBytes(pathPtr, pathLen);
              HostPrimitives.FsStat st = h.fsStatAt(dir, path, follow);
              if (st == null) {
                return new long[] {HostErrorCode.IO.code()};
              }
              Memory mem = mb.get();
              mem.writeI32(outPtr, st.kind().ordinal());
              mem.writeI32(outPtr + 4, 0);
              mem.writeLong(outPtr + 8, st.sizeBytes());
              mem.writeLong(outPtr + 16, st.mtimeNs());
              return new long[] {0};
            });

    // ------------- Sockets — TCP -------------
    m.put("net_tcp_create", (h, mb) -> (inst, args) -> new long[] {h.netTcpCreate((int) args[0])});
    m.put(
        "net_tcp_bind",
        (h, mb) ->
            (inst, args) -> {
              int sock = (int) args[0];
              int family = (int) args[1];
              int port = (int) args[2];
              int addrPtr = (int) args[3];
              int addrLen = (int) args[4];
              byte[] addr = mb.get().readBytes(addrPtr, addrLen);
              return new long[] {h.netTcpBind(sock, family, port, addr)};
            });
    m.put(
        "net_tcp_listen",
        (h, mb) -> (inst, args) -> new long[] {h.netTcpListen((int) args[0], (int) args[1])});
    m.put(
        "net_tcp_connect",
        (h, mb) ->
            (inst, args) -> {
              int sock = (int) args[0];
              int family = (int) args[1];
              int port = (int) args[2];
              int addrPtr = (int) args[3];
              int addrLen = (int) args[4];
              byte[] addr = mb.get().readBytes(addrPtr, addrLen);
              return new long[] {h.netTcpConnect(sock, family, port, addr)};
            });
    m.put(
        "net_tcp_connect_finish",
        (h, mb) -> (inst, args) -> new long[] {h.netTcpConnectFinish((int) args[0])});
    m.put("net_tcp_accept", (h, mb) -> (inst, args) -> new long[] {h.netTcpAccept((int) args[0])});
    m.put(
        "net_tcp_send",
        (h, mb) ->
            (inst, args) -> {
              int sock = (int) args[0];
              int bytesPtr = (int) args[1];
              int bytesLen = (int) args[2];
              byte[] bytes = mb.get().readBytes(bytesPtr, bytesLen);
              return new long[] {h.netTcpSend(sock, bytes)};
            });
    m.put(
        "net_tcp_recv",
        (h, mb) ->
            (inst, args) -> {
              int sock = (int) args[0];
              int outPtr = (int) args[1];
              int outCap = (int) args[2];
              byte[] bytes = h.netTcpRecv(sock, outCap);
              if (bytes == null) {
                return new long[] {HostErrorCode.WOULD_BLOCK.code()};
              }
              mb.get().write(outPtr, bytes);
              return new long[] {bytes.length};
            });
    m.put(
        "net_tcp_shutdown",
        (h, mb) -> (inst, args) -> new long[] {h.netTcpShutdown((int) args[0], (int) args[1])});
    m.put("net_tcp_close", (h, mb) -> (inst, args) -> new long[] {h.netTcpClose((int) args[0])});
    m.put(
        "net_tcp_getsockopt",
        (h, mb) ->
            (inst, args) -> {
              int sock = (int) args[0];
              int opt = (int) args[1];
              int outPtr = (int) args[2];
              long v = h.netTcpGetsockopt(sock, opt);
              if (v < 0) {
                return new long[] {(int) v};
              }
              mb.get().writeLong(outPtr, v);
              return new long[] {0};
            });
    m.put(
        "net_tcp_setsockopt",
        (h, mb) ->
            (inst, args) -> new long[] {h.netTcpSetsockopt((int) args[0], (int) args[1], args[2])});

    // ------------- Sockets — UDP -------------
    m.put("net_udp_create", (h, mb) -> (inst, args) -> new long[] {h.netUdpCreate((int) args[0])});
    m.put(
        "net_udp_bind",
        (h, mb) ->
            (inst, args) -> {
              int sock = (int) args[0];
              int family = (int) args[1];
              int port = (int) args[2];
              int addrPtr = (int) args[3];
              int addrLen = (int) args[4];
              byte[] addr = mb.get().readBytes(addrPtr, addrLen);
              return new long[] {h.netUdpBind(sock, family, port, addr)};
            });
    m.put(
        "net_udp_connect",
        (h, mb) ->
            (inst, args) -> {
              int sock = (int) args[0];
              int family = (int) args[1];
              int port = (int) args[2];
              int addrPtr = (int) args[3];
              int addrLen = (int) args[4];
              byte[] addr = mb.get().readBytes(addrPtr, addrLen);
              return new long[] {h.netUdpConnect(sock, family, port, addr)};
            });
    m.put(
        "net_udp_disconnect",
        (h, mb) -> (inst, args) -> new long[] {h.netUdpDisconnect((int) args[0])});
    m.put("net_udp_close", (h, mb) -> (inst, args) -> new long[] {h.netUdpClose((int) args[0])});
    m.put(
        "net_udp_send_connected",
        (h, mb) ->
            (inst, args) -> {
              int sock = (int) args[0];
              int bytesPtr = (int) args[1];
              int bytesLen = (int) args[2];
              byte[] bytes = mb.get().readBytes(bytesPtr, bytesLen);
              return new long[] {h.netUdpSendConnected(sock, bytes)};
            });
    m.put(
        "net_udp_recv_connected",
        (h, mb) ->
            (inst, args) -> {
              int sock = (int) args[0];
              int outPtr = (int) args[1];
              int outCap = (int) args[2];
              byte[] bytes = h.netUdpRecvConnected(sock, outCap);
              if (bytes == null) {
                return new long[] {HostErrorCode.WOULD_BLOCK.code()};
              }
              mb.get().write(outPtr, bytes);
              return new long[] {bytes.length};
            });
    m.put(
        "net_udp_getsockopt",
        (h, mb) ->
            (inst, args) -> {
              int sock = (int) args[0];
              int opt = (int) args[1];
              int outPtr = (int) args[2];
              long v = h.netUdpGetsockopt(sock, opt);
              if (v < 0) {
                return new long[] {(int) v};
              }
              mb.get().writeLong(outPtr, v);
              return new long[] {0};
            });
    m.put(
        "net_udp_setsockopt",
        (h, mb) ->
            (inst, args) -> new long[] {h.netUdpSetsockopt((int) args[0], (int) args[1], args[2])});

    // ------------- Sockets — Poll -------------
    m.put("net_poll", (h, mb) -> (inst, args) -> new long[] {h.netPoll((int) args[0])});

    // ------------- Sockets — address introspection -------------
    m.put("net_tcp_local_addr", endpointBinder(HostPrimitives::netTcpLocalAddr));
    m.put("net_tcp_remote_addr", endpointBinder(HostPrimitives::netTcpRemoteAddr));
    m.put("net_udp_local_addr", endpointBinder(HostPrimitives::netUdpLocalAddr));
    m.put("net_udp_remote_addr", endpointBinder(HostPrimitives::netUdpRemoteAddr));

    // ------------- Sockets — unconnected UDP + DNS -------------
    m.put(
        "net_udp_send_to",
        (h, mb) ->
            (inst, args) -> {
              int sock = (int) args[0];
              int bytesPtr = (int) args[1];
              int bytesLen = (int) args[2];
              int remoteFamily = (int) args[3];
              int remotePort = (int) args[4];
              int remoteAddrPtr = (int) args[5];
              int remoteAddrLen = (int) args[6];
              int remoteScope = (int) args[7];
              int remoteFlow = (int) args[8];
              Memory mem = mb.get();
              byte[] bytes = mem.readBytes(bytesPtr, bytesLen);
              byte[] addr = mem.readBytes(remoteAddrPtr, remoteAddrLen);
              HostPrimitives.NetEndpoint remote =
                  new HostPrimitives.NetEndpoint(
                      remoteFamily, remotePort, addr, remoteScope, remoteFlow);
              return new long[] {h.netUdpSendTo(sock, bytes, remote)};
            });
    m.put(
        "net_udp_recv_from",
        (h, mb) ->
            (inst, args) -> {
              int sock = (int) args[0];
              int maxLen = (int) args[1];
              int outBufPtr = (int) args[2];
              int outBufCap = (int) args[3];
              int outEpPtr = (int) args[4];
              HostPrimitives.RecvFrom rf = h.netUdpRecvFrom(sock, maxLen);
              if (rf == null) {
                return new long[] {HostErrorCode.WOULD_BLOCK.code()};
              }
              Memory mem = mb.get();
              byte[] bytes = rf.bytes();
              int n = Math.min(bytes.length, outBufCap);
              if (n > 0) {
                mem.write(outBufPtr, n == bytes.length ? bytes : java.util.Arrays.copyOf(bytes, n));
              }
              writeEndpointPayload(mem, outEpPtr, rf.from());
              return new long[] {n};
            });
    m.put(
        "net_dns_resolve_len",
        (h, mb) ->
            (inst, args) -> {
              int namePtr = (int) args[0];
              int nameLen = (int) args[1];
              byte[] name = mb.get().readBytes(namePtr, nameLen);
              HostPrimitives.NetEndpoint[] list = h.netDnsResolve(name);
              if (list == null) {
                return new long[] {HostErrorCode.NOT_FOUND.code()};
              }
              return new long[] {list.length};
            });
    m.put(
        "net_dns_resolve_get",
        (h, mb) ->
            (inst, args) -> {
              int namePtr = (int) args[0];
              int nameLen = (int) args[1];
              int index = (int) args[2];
              int outPtr = (int) args[3];
              byte[] name = mb.get().readBytes(namePtr, nameLen);
              HostPrimitives.NetEndpoint[] list = h.netDnsResolve(name);
              if (list == null) {
                return new long[] {HostErrorCode.NOT_FOUND.code()};
              }
              if (index < 0 || index >= list.length) {
                return new long[] {HostErrorCode.INVALID_ARGUMENT.code()};
              }
              writeEndpointPayload(mb.get(), outPtr, list[index]);
              return new long[] {0};
            });

    return m;
  }

  /** Writes the shared 36-byte net-endpoint payload at `outPtr`. */
  private static void writeEndpointPayload(Memory mem, int outPtr, HostPrimitives.NetEndpoint ep) {
    mem.writeI32(outPtr, ep.family());
    mem.writeI32(outPtr + 4, ep.port());
    byte[] addr = ep.addr();
    int addrLen = addr == null ? 0 : addr.length;
    mem.writeI32(outPtr + 8, addrLen);
    if (addrLen > 0) {
      int n = Math.min(addrLen, 16);
      mem.write(outPtr + 12, n == addr.length ? addr : java.util.Arrays.copyOf(addr, n));
    }
    mem.writeI32(outPtr + 28, ep.scopeId());
    mem.writeI32(outPtr + 32, ep.flowInfo());
  }

  /** Common binder for the four `net-*-addr` primitives: `(sock, out_ptr) -> i32`. */
  private static ImportBinder endpointBinder(EndpointFetcher fetcher) {
    return (h, mb) ->
        (inst, args) -> {
          int sock = (int) args[0];
          int outPtr = (int) args[1];
          HostPrimitives.NetEndpoint ep = fetcher.apply(h, sock);
          if (ep == null) {
            return new long[] {HostErrorCode.INVALID_ARGUMENT.code()};
          }
          writeEndpointPayload(mb.get(), outPtr, ep);
          return new long[] {0};
        };
  }

  @FunctionalInterface
  private interface EndpointFetcher {
    HostPrimitives.NetEndpoint apply(HostPrimitives host, int sock);
  }

  // ------------------------------------------------------------------
  // Byte-transport helpers.
  // ------------------------------------------------------------------

  /**
   * Length-side of a {@code (name_at, len, read)} triple: takes a {@code (u32 index) -> u32 len}
   * shape.
   */
  private static ImportBinder stringLen(BiFunctionIntBytes bytesOf) {
    return (h, mb) ->
        (inst, args) -> {
          int index = (int) args[0];
          byte[] b = bytesOf.apply(h, index);
          return new long[] {b == null ? 0 : b.length};
        };
  }

  /**
   * Read-side of a {@code (name_at, len, read)} triple: takes a {@code (u32 index, u32 ptr, u32
   * cap) -> u32 written} shape.
   */
  private static ImportBinder stringRead(BiFunctionIntBytes bytesOf) {
    return (h, mb) ->
        (inst, args) -> {
          int index = (int) args[0];
          int outPtr = (int) args[1];
          int outCap = (int) args[2];
          byte[] b = bytesOf.apply(h, index);
          if (b == null) {
            return new long[] {0};
          }
          int n = Math.min(b.length, outCap);
          if (n > 0) {
            mb.get().write(outPtr, n == b.length ? b : java.util.Arrays.copyOf(b, n));
          }
          return new long[] {n};
        };
  }

  /**
   * Binder for a {@code (u32 in_ptr, u32 in_len) -> i32 result} import where {@code result} is a
   * HostErrorCode-encoded return code.
   */
  private static ImportBinder bytesInWithResult(Function<HostPrimitives, ByteWriter> extractor) {
    return (h, mb) -> {
      ByteWriter w = extractor.apply(h);
      return (inst, args) -> {
        int inPtr = (int) args[0];
        int inLen = (int) args[1];
        byte[] bytes = mb.get().readBytes(inPtr, inLen);
        return new long[] {w.write(bytes)};
      };
    };
  }

  /** Extracts a method reference {@code HostPrimitives::foo(int, byte[])}. */
  @FunctionalInterface
  private interface BiFunctionIntBytes {
    byte[] apply(HostPrimitives host, int index);
  }

  /** Adapter for {@code streamStdoutWrite}-shaped methods. */
  @FunctionalInterface
  private interface ByteWriter {
    int write(byte[] bytes);
  }

  /**
   * Late-binding holder for the guest's exported linear memory: the import lambdas capture a
   * reference to this at build time, and the shim fills it in once {@code Instance} exists (which
   * is strictly after the imports are built).
   */
  private static final class MemoryBox {
    private Memory memory;

    void set(Memory memory) {
      this.memory = memory;
    }

    Memory get() {
      if (memory == null) {
        throw new IllegalStateException("wasip2_host import invoked before memory was resolved");
      }
      return memory;
    }
  }

  /** Handy for tests / demos. */
  public static String utf8(byte[] bytes) {
    return new String(bytes, StandardCharsets.UTF_8);
  }
}
