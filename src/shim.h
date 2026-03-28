#ifndef LIBTPMS_WASM_SHIM_H
#define LIBTPMS_WASM_SHIM_H

#include <libtpms/tpm_library.h>
#include <libtpms/tpm_error.h>
#include <libtpms/tpm_memory.h>
#include <libtpms/tpm_tis.h>

/* Register the callback bridge that forwards libtpms callbacks
   to WIT-imported storage and io interfaces. */
void callbacks_register(void);

#endif /* LIBTPMS_WASM_SHIM_H */
