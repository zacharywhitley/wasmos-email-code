/*
 * ephemeral_storage.c — In-memory NVRAM storage for the ephemeral-tpm world.
 *
 * When building for the ephemeral-tpm world (no imported storage/io),
 * this file provides a self-contained in-memory implementation of the
 * libtpms NVRAM and IO callbacks. State is lost when the component
 * instance is destroyed.
 */

#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <libtpms/tpm_library.h>
#include <libtpms/tpm_error.h>
#include <libtpms/tpm_memory.h>
#include <libtpms/tpm_types.h>
#include <libtpms/tpm_nvfilename.h>

/* ── In-memory blob store ────────────────────────────────────────────── */

struct blob {
    char name[64];
    unsigned char *data;
    uint32_t len;
};

#define MAX_BLOBS 8
static struct blob blobs[MAX_BLOBS];
static int blob_count = 0;

static struct blob *find_blob(const char *name) {
    for (int i = 0; i < blob_count; i++) {
        if (strcmp(blobs[i].name, name) == 0)
            return &blobs[i];
    }
    return NULL;
}

/* ── NVRAM callbacks ─────────────────────────────────────────────────── */

static TPM_RESULT eph_nvram_init(void) {
    return TPM_SUCCESS;
}

static TPM_RESULT eph_nvram_loaddata(unsigned char **data, uint32_t *length,
                                      uint32_t tpm_number, const char *name) {
    (void)tpm_number;
    struct blob *b = find_blob(name);
    if (!b) {
        return TPM_RETRY;
    }

    TPM_RESULT rc = TPM_Malloc(data, b->len);
    if (rc != TPM_SUCCESS)
        return rc;
    memcpy(*data, b->data, b->len);
    *length = b->len;
    return TPM_SUCCESS;
}

static TPM_RESULT eph_nvram_storedata(const unsigned char *data, uint32_t length,
                                       uint32_t tpm_number, const char *name) {
    (void)tpm_number;
    struct blob *b = find_blob(name);
    if (!b) {
        if (blob_count >= MAX_BLOBS)
            return TPM_FAIL;
        b = &blobs[blob_count++];
        strncpy(b->name, name, sizeof(b->name) - 1);
        b->name[sizeof(b->name) - 1] = '\0';
        b->data = NULL;
        b->len = 0;
    }

    unsigned char *copy = realloc(b->data, length);
    if (!copy && length > 0)
        return TPM_FAIL;
    memcpy(copy, data, length);
    b->data = copy;
    b->len = length;
    return TPM_SUCCESS;
}

static TPM_RESULT eph_nvram_deletename(uint32_t tpm_number, const char *name,
                                        TPM_BOOL must_exist) {
    (void)tpm_number;
    for (int i = 0; i < blob_count; i++) {
        if (strcmp(blobs[i].name, name) == 0) {
            free(blobs[i].data);
            blobs[i] = blobs[--blob_count];
            return TPM_SUCCESS;
        }
    }
    return must_exist ? TPM_FAIL : TPM_SUCCESS;
}

/* ── IO callbacks ────────────────────────────────────────────────────── */

static TPM_RESULT eph_io_init(void) {
    return TPM_SUCCESS;
}

static TPM_RESULT eph_io_getlocality(TPM_MODIFIER_INDICATOR *locality,
                                      uint32_t tpm_number) {
    (void)tpm_number;
    *locality = 0;
    return TPM_SUCCESS;
}

static TPM_RESULT eph_io_getphysicalpresence(TPM_BOOL *presence,
                                              uint32_t tpm_number) {
    (void)tpm_number;
    *presence = TRUE;
    return TPM_SUCCESS;
}

/* ── Registration ────────────────────────────────────────────────────── */

void callbacks_register(void) {
    static int registered = 0;
    if (registered)
        return;
    registered = 1;

    struct libtpms_callbacks cbs = {
        .sizeOfStruct          = sizeof(struct libtpms_callbacks),
        .tpm_nvram_init        = eph_nvram_init,
        .tpm_nvram_loaddata    = eph_nvram_loaddata,
        .tpm_nvram_storedata   = eph_nvram_storedata,
        .tpm_nvram_deletename  = eph_nvram_deletename,
        .tpm_io_init           = eph_io_init,
        .tpm_io_getlocality    = eph_io_getlocality,
        .tpm_io_getphysicalpresence = eph_io_getphysicalpresence,
    };

    TPMLIB_RegisterCallbacks(&cbs);
}
