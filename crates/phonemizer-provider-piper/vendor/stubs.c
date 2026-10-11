/* Stubs for symbols wasi-libc doesn't provide but that espeak-ng's
 * archive references. `tmpnam` is used only from soundicon.c which we
 * never exercise (SetSoundIcon, LoadSoundFile2) — the phonemize path
 * doesn't hit it. Returning NULL is the documented "no available
 * temp name" contract; if soundicon code is ever reached at runtime
 * on the wasm side it will fail cleanly instead of link-erroring at
 * build time.
 *
 * `__wrap_stat` is paired with `-Wl,--wrap=stat` in build.rs. It
 * exists to serve espeak-ng's `common.c::GetFileLength`, which stats
 * every data file before fopen()-ing it. Under wasi-libc the direct
 * `stat()` call folds into `__wasi_path_filestat_get`, which the
 * adopt-mode pipeline's wasi-p2-filesystem-cm shim (used with the
 * wasm-cm runtime-guest lane) leaves as `unimplemented!()` — there
 * is no `fs-stat-at` primitive on the underlying host-primitives
 * interface. Rerouting through open+fstat+close hits `open-at` +
 * `descriptor.stat`, both of which the shim implements against the
 * existing `fs-open` + `fs-stat` leaves. Native wasmos-host (which
 * preopens a real writable directory via wasmtime-wasi) also handles
 * that pair, so both hosts converge.
 *
 * This file is compiled by build.rs via cc-rs at wasm32-wasip1.
 */

#include <stddef.h>
#include <sys/stat.h>
#include <fcntl.h>
#include <unistd.h>

char *tmpnam(char *s) {
    (void)s;
    return NULL;
}

int __wrap_stat(const char *pathname, struct stat *statbuf) {
    int fd = open(pathname, O_RDONLY);
    if (fd < 0) return -1;
    int result = fstat(fd, statbuf);
    close(fd);
    return result;
}
