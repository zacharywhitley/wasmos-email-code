# @wasmos/angular

Angular adapter for WasmOS. Peer to `@wasmos/react`, `@wasmos/vue`, `@wasmos/svelte`, `@wasmos/elena`. Same substrate (`@wasmos/sdk` primitives, `@wasmos/dom-patcher` patch pump, `subscribePatches` stream); Angular's `signal()` primitive is the framework idiom.

## Fit tier

**Tier 1 — Clean fit** (per [D-007](../../docs/decisions.md#d-007--framework-adapter-fit-tiers-clean--contested--shim)).

Angular Signals map 1:1 onto `Projection<T>`; the adapter is thin. `DomPatcher` owns the mount subtree without contention from Angular's template compiler — templates elsewhere in the component tree are unaffected.

## Public surface

- `WasmosSessionService` — root-provided `@Injectable`. `mount(config)` returns a `WasmosSessionRef` with signals for `session` / `ready` / `error`. `inject(DestroyRef)` drives auto-cleanup.
- `projectionSignal(projection)` — bridge `Projection<T>` into an Angular `Signal<T>`.
- `projectionSignalWithCleanup(projection)` — same, but returns `{ signal, unsubscribe }` for use outside an injection context.

Peer dep: `@angular/core` `^17 || ^18 || ^19 || ^20`.

## Wart: `import "@angular/compiler";` in consumer `main.ts`

`@wasmos/angular` ships plain `tsc`-compiled decorator metadata — no `ng-packagr` AOT pass. Angular needs the JIT compiler at runtime to instantiate any `@Injectable` from these bytes, so consumers must add:

```ts
import "@angular/compiler";
```

to their application's `main.ts` **before** `bootstrapApplication(...)`. See [examples/counter-angular/src/main.ts](../../examples/counter-angular/src/main.ts) for the canonical shape.

This is a build-pipeline shortcut, not a design choice. The adapter's *fit* is Tier 1; the *packaging* still owes an AOT step. Tracked as a future package-build concern; not a decision-level issue.
