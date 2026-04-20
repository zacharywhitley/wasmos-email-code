/*
 * diskprobe — minimal raw block read/write utility for S1.3v.2.
 *
 * Usage:
 *   diskprobe write /dev/sda    Write deterministic pattern at offset 1 MiB
 *   diskprobe read  /dev/sda    Read back and verify the pattern
 *   diskprobe check /dev/sda    Silent verify — exit 0 if match, 1 if not
 *
 * The pattern is a 512-byte block:
 *   bytes  0-7:   magic "WMPROBE\0"
 *   bytes  8-11:  version (1)
 *   bytes 12-15:  sequence number (incremented each write)
 *   bytes 16-31:  zero padding
 *   bytes 32-511: deterministic fill (0xA5 repeating)
 *
 * Offset: 1 MiB (sector 2048) — safely past any MBR/partition table.
 *
 * Build: gcc -static -m32 -o diskprobe diskprobe.c
 */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <fcntl.h>
#include <unistd.h>
#include <stdint.h>

#define MAGIC "WMPROBE"
#define MAGIC_LEN 8
#define VERSION 1
#define BLOCK_SIZE 512
#define PROBE_OFFSET (1024 * 1024)  /* 1 MiB */

struct probe_header {
    char magic[MAGIC_LEN];
    uint32_t version;
    uint32_t sequence;
    char padding[16];
    /* bytes 32-511: fill pattern */
};

static int do_write(const char *dev) {
    int fd = open(dev, O_RDWR | O_SYNC);
    if (fd < 0) {
        perror("open");
        return 1;
    }

    /* Read existing header to get sequence number */
    uint32_t seq = 1;
    unsigned char existing[BLOCK_SIZE];
    if (lseek(fd, PROBE_OFFSET, SEEK_SET) == PROBE_OFFSET) {
        if (read(fd, existing, BLOCK_SIZE) == BLOCK_SIZE) {
            struct probe_header *h = (struct probe_header *)existing;
            if (memcmp(h->magic, MAGIC, MAGIC_LEN) == 0) {
                seq = h->sequence + 1;
            }
        }
    }

    /* Build the probe block */
    unsigned char block[BLOCK_SIZE];
    memset(block, 0xA5, BLOCK_SIZE);
    struct probe_header *hdr = (struct probe_header *)block;
    memcpy(hdr->magic, MAGIC, MAGIC_LEN);
    hdr->version = VERSION;
    hdr->sequence = seq;
    memset(hdr->padding, 0, sizeof(hdr->padding));

    /* Write at probe offset */
    if (lseek(fd, PROBE_OFFSET, SEEK_SET) != PROBE_OFFSET) {
        perror("lseek");
        close(fd);
        return 1;
    }
    if (write(fd, block, BLOCK_SIZE) != BLOCK_SIZE) {
        perror("write");
        close(fd);
        return 1;
    }
    if (fsync(fd) != 0) {
        perror("fsync");
        close(fd);
        return 1;
    }

    close(fd);
    printf("PROBE_WRITE_OK seq=%u offset=%d\n", seq, PROBE_OFFSET);
    return 0;
}

static int do_read(const char *dev, int silent) {
    int fd = open(dev, O_RDONLY);
    if (fd < 0) {
        perror("open");
        return 1;
    }

    unsigned char block[BLOCK_SIZE];
    if (lseek(fd, PROBE_OFFSET, SEEK_SET) != PROBE_OFFSET) {
        perror("lseek");
        close(fd);
        return 1;
    }
    if (read(fd, block, BLOCK_SIZE) != BLOCK_SIZE) {
        perror("read");
        close(fd);
        return 1;
    }
    close(fd);

    struct probe_header *hdr = (struct probe_header *)block;

    /* Verify magic */
    if (memcmp(hdr->magic, MAGIC, MAGIC_LEN) != 0) {
        if (!silent)
            printf("PROBE_READ_FAIL reason=bad_magic\n");
        return 1;
    }

    /* Verify version */
    if (hdr->version != VERSION) {
        if (!silent)
            printf("PROBE_READ_FAIL reason=bad_version got=%u\n", hdr->version);
        return 1;
    }

    /* Verify fill pattern */
    int fill_ok = 1;
    for (int i = 32; i < BLOCK_SIZE; i++) {
        if (block[i] != 0xA5) {
            fill_ok = 0;
            break;
        }
    }

    if (!fill_ok) {
        if (!silent)
            printf("PROBE_READ_FAIL reason=bad_fill\n");
        return 1;
    }

    if (!silent)
        printf("PROBE_READ_OK seq=%u version=%u offset=%d\n",
               hdr->sequence, hdr->version, PROBE_OFFSET);
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 3) {
        printf("Usage: diskprobe write|read|check <device>\n");
        return 1;
    }

    const char *cmd = argv[1];
    const char *dev = argv[2];

    if (strcmp(cmd, "write") == 0)
        return do_write(dev);
    else if (strcmp(cmd, "read") == 0)
        return do_read(dev, 0);
    else if (strcmp(cmd, "check") == 0)
        return do_read(dev, 1);
    else {
        printf("Unknown command: %s\n", cmd);
        return 1;
    }
}
