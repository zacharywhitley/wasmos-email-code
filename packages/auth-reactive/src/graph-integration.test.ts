import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { Principal } from "@wasmos/auth";
import { derive, flushSync } from "@vela/reactive";
import { principalCell } from "./principal-cell.js";
import { claimCell } from "./claim-cell.js";
import type { AuthRuntime } from "./principal-cell.js";

/**
 * Small deterministic-tick shim mirroring the pattern @vela/reactive's
 * own suite uses (see packages/reactive/src/derive.test.ts). We flush
 * synchronously between mutations so a `set()` → assertion pair does
 * not have to `await` a paint frame.
 *
 * We do NOT reach into @vela/reactive's `__installTickForTests`
 * — the constraint is "zero coupling to internals." `flushSync()`
 * is a public API and is enough to drive the graph forward.
 */

class FakeRuntime implements AuthRuntime {
  private principal: Principal | undefined;
  private listeners = new Set<() => void>();
  constructor(initial: Principal | undefined = undefined) {
    this.principal = initial;
  }
  getPrincipal(): Principal | undefined {
    return this.principal;
  }
  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }
  set(next: Principal | undefined): void {
    this.principal = next;
    for (const l of this.listeners) l();
  }
}

function makePrincipal(
  id: string,
  claims?: Array<{ uri: string; value: string }>,
): Principal {
  return {
    id,
    kind: { tag: "human-user" },
    issuer: "vela:test",
    claims,
  };
}

beforeEach(() => {
  document.body.innerHTML = `<span id="badge">…</span>`;
});
afterEach(() => {
  document.body.innerHTML = "";
});

describe("bridge cells participate in the reactive graph", () => {
  it("a derive over principalCell writes the current principal id into the DOM", () => {
    const runtime = new FakeRuntime(makePrincipal("alice"));
    const cell = principalCell(runtime);

    derive("#badge", [cell], (values) => {
      const p = Object.values(values)[0] as Principal | null;
      return p?.id ?? "(anonymous)";
    });
    // Kick the initial hydration pass so #badge shows "alice"
    // without waiting on a paint frame.
    flushSync();
    expect(document.getElementById("badge")?.textContent).toBe("alice");

    runtime.set(makePrincipal("bob"));
    flushSync();
    expect(document.getElementById("badge")?.textContent).toBe("bob");

    runtime.set(undefined);
    flushSync();
    expect(document.getElementById("badge")?.textContent).toBe("(anonymous)");

    cell.dispose();
  });

  it("a derive over claimCell reads the tracked claim value and updates on principal change", () => {
    const runtime = new FakeRuntime(
      makePrincipal("alice", [
        { uri: "https://schemas.vela.dev/email", value: "alice@example.com" },
      ]),
    );
    const email = claimCell(runtime, "https://schemas.vela.dev/email");

    derive("#badge", [email], (values) => {
      return String(Object.values(values)[0] ?? "");
    });
    flushSync();
    expect(document.getElementById("badge")?.textContent).toBe(
      "alice@example.com",
    );

    // Value-level memoization on the compute cell inside claim-cell
    // means the compute cell's own `.subscribe(...)` listeners do
    // NOT re-fire when the derived value is Object.is-equal — but
    // the graph still propagates dirty bits to dependent nodes, so
    // downstream derives re-run and pull the current value. That
    // is by design in @vela/reactive (memoization is at the
    // listener boundary, not the graph-cutoff boundary). What
    // matters here is that the derive's OUTPUT reflects the new
    // claim value after a runtime change.
    runtime.set(
      makePrincipal("alice", [
        { uri: "https://schemas.vela.dev/email", value: "alice@newdomain.com" },
      ]),
    );
    flushSync();
    expect(document.getElementById("badge")?.textContent).toBe(
      "alice@newdomain.com",
    );

    email.dispose();
  });

  it("compute-cell listeners on claimCell fire only when the tracked value flips", () => {
    // Memoization proof at the LISTENER boundary. The .subscribe
    // callback is what a framework adapter binds to (React
    // useSyncExternalStore's snapshot getter, Vue ref, Svelte
    // writable's set), so this is the observable-to-the-caller
    // guarantee that matters.
    const runtime = new FakeRuntime(
      makePrincipal("alice", [
        { uri: "https://schemas.vela.dev/email", value: "alice@example.com" },
        { uri: "https://schemas.vela.dev/display-name", value: "Alice" },
      ]),
    );
    const email = claimCell(runtime, "https://schemas.vela.dev/email");

    // Prime the compute-cell cache before subscribing — the first
    // flush after creation always fires listeners because the
    // memoized `hasValue` bit is false until the first successful
    // compute. Reading via `.get()` sets that bit synchronously so
    // subsequent flushes can short-circuit on Object.is equality.
    expect(email.get()).toBe("alice@example.com");

    const seen: Array<string | null> = [];
    email.subscribe((v) => seen.push(v));

    // Change only display-name — email value unchanged, memoized
    // compute cell suppresses the listener notification.
    runtime.set(
      makePrincipal("alice", [
        { uri: "https://schemas.vela.dev/email", value: "alice@example.com" },
        { uri: "https://schemas.vela.dev/display-name", value: "Alice Cool" },
      ]),
    );
    // The compute cell's .subscribe fires from inside its `flush`;
    // we need to touch .get() (which lazily recomputes) OR wait
    // for a scheduler tick. flushSync drives the graph forward.
    flushSync();
    expect(seen).toEqual([]);

    // Flip the email — listener fires exactly once with the new value.
    runtime.set(
      makePrincipal("alice", [
        { uri: "https://schemas.vela.dev/email", value: "alice@newdomain.com" },
      ]),
    );
    flushSync();
    expect(seen).toEqual(["alice@newdomain.com"]);

    email.dispose();
  });
});
