# @vela/auth-reactive

Framework-neutral bridge between [`@wasmos/auth`](../auth/README.md)'s
subscription surface and [`@vela/reactive`](../reactive/README.md)'s
cell primitive. Ships **`principalCell` / `claimCell` / `roleCell`**
— read-only `ReadonlyCell<T>` wrappers a `derive` / `effect` /
`compute` can bind against.

Fills the follow-up gap [D-014](../../docs/decisions.md#d-014)
§Consequences and [D-015](../../docs/decisions.md#d-015) flagged:
progressive reactivity is infrastructure the auth accessors can
consume — this package is the wrapper that lets a `derive` name
the current principal as an explicit dependency, so a page can
write "when the principal changes, update this element" as one
line without booting a framework.

## When to use each cell

### `principalCell(runtime) → ReadonlyCell<Principal | null>`

The full principal (id + kind + issuer + optional claims list), or
`null` when unauthenticated. Use when the deriving code needs more
than a single claim.

```js
import { installAuth, getPrincipal, subscribe } from "@wasmos/auth";
import { principalCell } from "@vela/auth-reactive";
import { derive } from "@vela/reactive";

// The auth runtime the process-global @wasmos/auth exports IS the
// AuthRuntime this bridge consumes — just pass a small facade.
const runtime = { getPrincipal, subscribe };
const p = principalCell(runtime);

derive("#greeting", [p], ({ ...v }) => {
  const principal = Object.values(v)[0];
  return principal ? `Hi, ${principal.id}` : "Sign in";
});
```

### `claimCell(runtime, claimUri) → ReadonlyCell<string | null>`

A single claim value from the current principal, or `null` when
unauthenticated / the claim is absent. Memoized: subscribers only
fire when the tracked claim's value actually flips.

```js
import { claimCell } from "@vela/auth-reactive";
const email = claimCell(runtime, "https://schemas.vela.dev/email");
```

### `roleCell(runtime) → ReadonlyCell<string | null>`

Convenience — `claimCell(runtime, VELA_ROLE_CLAIM_URI)` for the
canonical `https://schemas.vela.dev/role` claim URI. The "primary
role" is the first `role` claim entry when a principal carries more
than one (`principal.claims` is an ordered list — providers order
it to signal priority).

```js
import { roleCell } from "@vela/auth-reactive";
const role = roleCell(runtime);
```

## Shared, ref-counted subscription

Every call to `principalCell(runtime)` shares ONE underlying
`runtime.subscribe(...)` listener. A page with three components all
reading the principal pays for one auth subscription, not three.
Each returned handle carries a `.dispose()` method — the last
`dispose()` for a runtime releases the shared listener.

```js
const a = principalCell(runtime);
const b = principalCell(runtime);
// One runtime.subscribe call; both a and b read the same cell.

a.dispose();  // ref-count → 1; subscription still live
b.dispose();  // ref-count → 0; runtime unsubscribed
```

`claimCell` and `roleCell` inherit the sharing: two `claimCell`
handles on the same runtime share one principal-cell claim which
shares one runtime subscription.

## Read-only by design

The auth flow (login / logout / session refresh) is the source of
truth. This bridge exposes reads only; writes go through
`@wasmos/auth`'s normal API (`installAuth`, `updatePrincipal`,
`getProvider().identity?.authenticate(...)`, etc.). A cell you can
`.set()` would let a component silently forge a principal — the
opposite of what the auth surface guarantees.

## The `AuthRuntime` contract

```ts
interface AuthRuntime {
  getPrincipal(): Principal | undefined;
  subscribe(listener: () => void): () => void;
}
```

Matches what the process-global `@wasmos/auth` exports at the top
level. A framework wrapper that manufactures a per-instance auth
runtime for test isolation implements this shape directly.

The `subscribe` listener receives no argument — the notifier is a
"something changed, re-read via `getPrincipal()`" signal. The cell
does the re-read, so the runtime remains the single source of
truth for the current value.

## Framework-specific adapters — still opt-in

React `useSyncExternalStore`, Vue `ref`, Svelte `writable`, and
Angular `signal` wrappers all belong DOWNSTREAM from this package.
Each is a two-line adapter over `principalCell` / `claimCell` /
`roleCell`:

```js
// React example — NOT part of this package.
import { useSyncExternalStore } from "react";
import { principalCell } from "@vela/auth-reactive";

export function usePrincipal(runtime) {
  const cell = React.useMemo(() => principalCell(runtime), [runtime]);
  React.useEffect(() => cell.dispose, [cell]);
  return useSyncExternalStore(cell.subscribe, cell.get);
}
```

Keeping framework adapters downstream is the D-014 constraint:
progressive reactivity is infrastructure the auth accessors can
consume; framework-specific bindings compose on top rather than
inflate the primitive runtime.

## Verification

```sh
pnpm -F @vela/auth-reactive build
pnpm -F @vela/auth-reactive test
```

25 vitest cases across four files: principal-cell round-trip +
ref-counted disposal + `.node` graph handle; per-claim happy paths
+ absent claim + no-claims + multi-URI first-wins; role-cell
convenience layer + canonical URI; end-to-end graph propagation
(`derive` reading a bridge cell writes the current principal into
the DOM on every runtime change).
