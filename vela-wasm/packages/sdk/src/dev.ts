// @wasmos/sdk/dev — diagnostic surface for tools like @vela/dev.
//
// Per D-006's "instance-registry inspection is a diagnostic-tool
// concern" — capsule internals shouldn't be first-class on
// WasmOSHandle. This module holds the diagnostic operations that
// need SDK primitives but don't belong on the primary surface.

import type { WasmOSHandle } from "./handle.js";
import type { CapsuleTransport } from "./transport.js";

/**
 * D-006 diagnostic: list every logical instance-name the capsule
 * for `componentIdent` currently has registered under the caller's
 * security scope. Anonymous instances (mounted without an explicit
 * `instanceName`) appear with their auto-generated `anon-N` names
 * so operators can see the total live-instance count.
 *
 * Returns an empty array if the component has never been mounted
 * (no capsule instance to query).
 *
 * @param handle The WasmOSHandle that hosts the capsule.
 * @param componentIdent The component ident whose capsule to query
 *   (same string passed as `MountRequest.component`).
 */
export async function instances(
    handle: WasmOSHandle,
    componentIdent: string,
): Promise<string[]> {
    // Route through the handle's internal {@link CapsuleTransport}
    // accessor (`_transport()`). The InPageTransport calls the
    // guest's `list-instances` export directly against its live
    // LiveInstance; a SharedWorkerTransport (PLAN.md §14.1 follow-up)
    // would proxy the same request to its host over the port. Both
    // return the same shape.
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const impl = handle as { _transport?: () => CapsuleTransport };
    const transport = impl._transport?.();
    if (!transport) {
        throw new Error(
            "@wasmos/sdk/dev.instances: handle has no capsule transport — was it built by @wasmos/sdk's init()?",
        );
    }
    return await transport.listInstances(componentIdent);
}
