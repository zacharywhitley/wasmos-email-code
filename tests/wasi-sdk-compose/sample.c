// Canonical wasi-sdk WIT-shape fixture. Compiled with
// `--target=wasm32-wasip2` by whichever wasi-sdk CI is validating; the
// resulting component's imports enumerate every WASI 0.2 interface the
// -cm shim ecosystem is expected to satisfy.
//
// wasi-sdk statically tree-shakes emitted imports to what the resulting
// program actually references — so this file deliberately touches
// stdio, filesystem (read/write/readdir/stat/symlink/mkdir/rmdir/link/
// rename/unlink/sync/truncate), clocks (monotonic + wall), random, and
// env/args. That drives wasi-sdk to emit descriptor / streams / poll /
// error / etc. imports the -cm shims must be able to satisfy.
//
// See justfile recipe `ci-check-wasi-sdk-compose` for how this drives
// the compose-guard.

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <sys/stat.h>
#include <sys/random.h>
#include <dirent.h>
#include <fcntl.h>
#include <errno.h>

int main(int argc, char **argv) {
    fprintf(stdout, "wasi-sdk-compose sample\n");
    fprintf(stderr, "diag\n");

    char buf[128];
    if (fgets(buf, sizeof(buf), stdin) != NULL) {
        (void)buf;
    }

    FILE *f = fopen("/tmp/wsc.txt", "w+");
    if (f) {
        fprintf(f, "hello\n");
        fflush(f);
        fseek(f, 0, SEEK_SET);
        (void)!fread(buf, 1, 5, f);
        fseek(f, 0, SEEK_END);
        (void)ftell(f);
        fclose(f);
    }

    DIR *d = opendir("/tmp");
    if (d) {
        struct dirent *e;
        while ((e = readdir(d)) != NULL) { (void)e; }
        closedir(d);
    }

    struct stat st;
    stat("/tmp/wsc.txt", &st);
    fstat(0, &st);
    lstat("/tmp/wsc.txt", &st);
    mkdir("/tmp/wsc-dir", 0755);
    rmdir("/tmp/wsc-dir");
    link("/tmp/wsc.txt", "/tmp/wsc-link.txt");
    unlink("/tmp/wsc-link.txt");
    rename("/tmp/wsc.txt", "/tmp/wsc-renamed.txt");
    symlink("/tmp/wsc-renamed.txt", "/tmp/wsc-symlink.txt");
    char lbuf[64];
    (void)!readlink("/tmp/wsc-symlink.txt", lbuf, sizeof(lbuf));
    unlink("/tmp/wsc-symlink.txt");
    unlink("/tmp/wsc-renamed.txt");

    int fd = open("/tmp/wsc-sync.txt", O_CREAT | O_WRONLY, 0644);
    if (fd >= 0) {
        (void)!write(fd, "sync me\n", 8);
        fsync(fd);
        fdatasync(fd);
        (void)!ftruncate(fd, 4);
        close(fd);
        unlink("/tmp/wsc-sync.txt");
    }

    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    clock_gettime(CLOCK_REALTIME, &ts);
    struct timespec req = {0, 1000};
    nanosleep(&req, NULL);

    unsigned int r;
    (void)!getentropy(&r, sizeof(r));

    (void)getenv("HOME");
    (void)argc; (void)argv;
    return 0;
}
