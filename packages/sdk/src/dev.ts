// @wasmos/sdk/dev — diagnostic surface for tools like @vela/dev.
//
// Per D-006's "instance-registry inspection is a diagnostic-tool
// concern" — capsule internals shouldn't be first-class on
// WasmOSHandle. This module holds the diagnostic operations that
// need SDK primitives but don't belong on the primary surface.

import type { WasmOSHandle } from "./handle.js";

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
    // Reach through to the internal LiveInstance for this component.
    // Instead of adding a public accessor for that (which would
    // widen the surface), we lean on the same fact @wasmos/sdk uses
    // internally: WasmOSHandleImpl caches LiveInstances by
    // componentIdent. When the caller has never mounted, we return
    // [] — the "no capsule to query" case.
    //
    // The read goes through the same LiveInstance.callTopLevel that
    // mount uses. Every capsule that implements
    // wasmos:ui/reactive-view exposes `list-instances`; the SDK
    // just marshals the call.
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const impl = handle as any;
    // eslint-disable-next-line @typescript-eslint/no-unsafe-call
    const pending: Promise<unknown> | undefined = impl.instanceByComponent?.get?.(
        componentIdent,
    );
    if (!pending) return [];
    const live = await pending;
    const { encodeFrame, decodeFrame } = await import("@wasmos/codec");
    // eslint-disable-next-line @typescript-eslint/no-unsafe-member-access
    const raw = await (live as {
        callTopLevel: (name: string, args: Uint8Array) => Promise<Uint8Array>;
    }).callTopLevel("list-instances", encodeFrame([]));
    const values = decodeFrame(raw);
    if (values.length !== 1 || values[0]?.tag !== "list") {
        throw new Error(
            `@wasmos/sdk/dev.instances: expected [list], got ${JSON.stringify(values)}`,
        );
    }
    return values[0].items.map((v) => {
        if (v.tag !== "string") {
            throw new Error(
                `@wasmos/sdk/dev.instances: expected string items, got ${v.tag}`,
            );
        }
        return v.val;
    });
}
