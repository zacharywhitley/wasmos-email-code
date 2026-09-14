// @vela/router — in-memory history implementation.
//
// The SSR + test-side twin of `browser-history.ts`. Same shape as the
// browser binding (`push` / `replace` / `back` / `forward` / `listen`
// / `location`) but backed by a plain array rather than the browser
// History API.
//
// Why "same shape as an interface, not a base class": the Router
// depends on the `History` shape, not on either implementation.
// SSR loads memory-history + drives it from the incoming request
// URL; tests do the same to keep the suite hermetic; a browser page
// loads browser-history. Nothing else changes.

/**
 * The history-binding contract the Router depends on.
 *
 * Contract:
 *
 *   - `location()` returns the CURRENT URL — path + optional query.
 *     No hash / fragment (the router treats fragments as non-routing
 *     browser state).
 *   - `push(url)` appends `url` to the history stack and moves the
 *     cursor to it. Emits a `listen` notification with the new URL.
 *   - `replace(url)` swaps the top of the stack for `url`. Emits a
 *     `listen` notification.
 *   - `back()` / `forward()` step the cursor; a step past either end
 *     is a no-op (no notification). This matches the browser's
 *     `history.back()` behavior at the endpoints.
 *   - `listen(cb)` registers a URL-change listener. Returns an
 *     unsubscribe fn. Fired by push / replace / back / forward.
 *     NOT fired by the caller's OWN initial construction — the
 *     Router seeds itself from `location()` and only listens
 *     afterwards.
 */
export interface History {
  location(): string;
  push(url: string): void;
  replace(url: string): void;
  back(): void;
  forward(): void;
  listen(cb: (url: string) => void): () => void;
}

export interface MemoryHistoryOptions {
  /** The initial URL. Defaults to "/". */
  initial?: string;
}

/**
 * Create an in-memory history driver. The stack starts with `initial`
 * (or `/`) as its single entry.
 */
export function createMemoryHistory(
  options: MemoryHistoryOptions = {},
): History {
  const stack: string[] = [options.initial ?? "/"];
  let cursor = 0;
  const listeners = new Set<(url: string) => void>();

  const notify = (): void => {
    const cur = stack[cursor]!;
    // Snapshot listeners into an array before iterating — a listener
    // may call back() / forward() inside its callback, which mutates
    // the underlying set indirectly via push/replace. The Set-of-fns
    // itself is not mutated during that path, but keeping the
    // snapshot pattern parallel to browser-history is defensive.
    for (const cb of Array.from(listeners)) cb(cur);
  };

  return {
    location(): string {
      return stack[cursor]!;
    },
    push(url: string): void {
      // Truncate any forward history — the standard behavior for a
      // stack push after a back() — then append.
      stack.splice(cursor + 1);
      stack.push(url);
      cursor += 1;
      notify();
    },
    replace(url: string): void {
      stack[cursor] = url;
      notify();
    },
    back(): void {
      if (cursor === 0) return;
      cursor -= 1;
      notify();
    },
    forward(): void {
      if (cursor >= stack.length - 1) return;
      cursor += 1;
      notify();
    },
    listen(cb: (url: string) => void): () => void {
      listeners.add(cb);
      return () => {
        listeners.delete(cb);
      };
    },
  };
}
