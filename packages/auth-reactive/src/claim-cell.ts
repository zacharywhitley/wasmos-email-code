// @vela/auth-reactive — per-claim cell.
//
// `claimCell(runtime, claimUri)` returns a `ReadonlyCell<string | null>`
// that tracks the value of a single named claim on the current
// principal. Convenience over the common:
//
//     const principal = principalCell(runtime).get();
//     const email = principal?.claims?.find(
//       (c) => c.uri === "https://schemas.vela.dev/email",
//     )?.value ?? null;
//
// pattern, expressed as a memoized `compute` cell so downstream
// derives only re-fire when the specific claim's value flips —
// changing an unrelated claim (or logging in as a different
// principal with the same claim value) does not spuriously
// invalidate a `derive` that only reads this claim.
//
// The cell tracks:
//   - `null` when no principal is authenticated.
//   - `null` when the principal has no `claims` list (identity
//     providers only populate it when the flow requested profile
//     attributes — see wasmos:auth/identity.wit `principal-claim`).
//   - `null` when the requested claim URI is absent from the list.
//   - Otherwise the string value the provider recorded.
//
// The returned handle owns a principal-cell claim (via the shared
// ref-count in ./principal-cell.ts); `dispose()` releases both the
// underlying compute cell's graph node and the principal-cell
// claim.

import { compute } from "@vela/reactive";
import type { ReadonlyCell } from "@vela/reactive/graph";
import type { AuthRuntime } from "./principal-cell.js";
import { principalCell } from "./principal-cell.js";

/**
 * A `claimCell` handle. Read-only + disposable — disposing releases
 * this handle's claim on the underlying `principalCell` shared
 * subscription (and, transitively, the auth runtime listener when
 * the last claim releases).
 */
export interface ClaimCellHandle extends ReadonlyCell<string | null> {
  dispose(): void;
}

/**
 * Return a memoized `ReadonlyCell<string | null>` that tracks the
 * value of the named claim on the current principal.
 *
 * @param runtime — the auth runtime whose principal is the source.
 * @param claimUri — the claim URI to look up (e.g.
 *   `"https://schemas.vela.dev/email"`). Convention per
 *   `wit/deps/wasmos-auth/identity.wit` — claim URIs are the wire
 *   identity; applications parse the string value into their own
 *   types.
 */
export function claimCell(
  runtime: AuthRuntime,
  claimUri: string,
): ClaimCellHandle {
  const principal = principalCell(runtime);
  const cell: ReadonlyCell<string | null> = compute([principal], () => {
    const p = principal.get();
    if (!p) return null;
    const claims = p.claims;
    if (!claims) return null;
    for (const c of claims) {
      if (c.uri === claimUri) return c.value;
    }
    return null;
  });

  let disposed = false;
  const handle: ClaimCellHandle = {
    get: () => cell.get(),
    subscribe: (listener) => cell.subscribe(listener),
    dispose: () => {
      if (disposed) return;
      disposed = true;
      principal.dispose();
    },
  };
  // Passthrough for the reactive graph's duck-typed dep resolver
  // (see @vela/reactive/deps::resolveOne). Kept non-enumerable so
  // the handle's public shape stays `ReadonlyCell + dispose`.
  Object.defineProperty(handle, "node", {
    value: (cell as unknown as { node: unknown }).node,
    enumerable: false,
    writable: false,
    configurable: false,
  });
  return handle;
}
