/*
 * RunCommand.c — WASM replacement for libtpms's RunCommand.c
 *
 * The upstream RunCommand.c uses setjmp/longjmp for error recovery.
 * WASM exception handling support varies by platform (x86_64 only
 * in cranelift). This replacement uses the NO_LONGJMP approach:
 * _plat__Fail() simply returns after setting the TPM into failure
 * mode, and the FAIL macros propagate errors through return values.
 */

#include "Platform.h"
#include "ExecCommand_fp.h"

LIB_EXPORT void
_plat__RunCommand(
    uint32_t         requestSize,
    unsigned char   *request,
    uint32_t        *responseSize,
    unsigned char   **response
)
{
    ExecuteCommand(requestSize, request, responseSize, response);
}

/*
 * _plat__Fail() — platform failure handler.
 *
 * With NO_LONGJMP, TpmFail() sets the TPM into failure mode and
 * returns. Subsequent calls to ExecuteCommand() will produce
 * TPM_RC_FAILURE responses. No longjmp needed.
 */
LIB_EXPORT NORETURN void
_plat__Fail(
    void
)
{
    /* In NO_LONGJMP mode, NORETURN is a hint but TpmFail() returns
     * after setting g_inFailureMode. We use abort() as a safety net
     * since NORETURN is declared but this path should not be reached
     * in normal NO_LONGJMP operation. */
    abort();
}
