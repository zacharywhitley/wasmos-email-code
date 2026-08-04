// Cross-tab command bridge for D-006 shared-instance semantics.
//
// Why this exists: D-006 says "two attaches on the same
// (instance-name, scope) share one capsule-side instance." In Phase
// 1 the "capsule" is the wasmos:ui component running inside the
// runtime-guest wasm module, which is instantiated PER BROWSER TAB.
// The counter guest's `REGISTRY` (see `wasmos-ui-test-components`)
// is a `thread_local!` HashMap — it deduplicates instance-names
// within a single tab (multi-VIEW), but two tabs each run their own
// runtime-guest, each with its own REGISTRY. So Phase 1's wire does
// not, on its own, satisfy D-006's cross-tab clause.
//
// The right long-term fix is capsule-side: the capsule lives outside
// the browser tab (a service, a shared-worker, or a Continuity
// backend), and both tabs talk to it. The bridge here is a Phase-1
// stand-in that keeps two tab-local capsules in lockstep by
// broadcasting every user command to peer tabs, which replay it on
// their local capsule. Determinism: the counter guest's reducer is
// pure over (current_value, command_payload), so replayed commands
// produce identical state transitions in each tab. The demo does
// not use `expectedVersion` (which would drift because tabs
// maintain independent version counters).
//
// Transport: an SSE relay served by the example's Vite dev server
// (see `examples/counter-multi-tab/vite.config.mjs`). SSE was picked
// because it works across `browser.newContext()` — BroadcastChannel
// and SharedWorker are scoped to the same browser profile, which
// Playwright contexts do not share. The relay is a demo-only piece;
// production capsules replace it with the actual out-of-tab capsule.

import type { CommandResult, UiCommand } from "@wasmos/protocol";

import type { ViewConnection } from "./connection.js";

/**
 * Options for `bridgeSessionAcrossTabs`.
 */
export interface CrossTabBridgeOptions {
  /**
   * The session whose commands should fan out. `dispatch(cmd)` runs
   * `session.command(cmd)` locally and posts the command to peers on
   * the same `key`; incoming peer commands are replayed against the
   * same session via `session.command`.
   */
  session: ViewConnection;
  /**
   * Bridge key — peers that pass the same key see each other's
   * commands. Convention: `${component}#${instanceName}` so two
   * pages mounting the same `(component, instanceName)` end up on
   * the same bridge automatically.
   */
  key: string;
  /**
   * SSE relay endpoint. The bridge issues:
   *   GET  {relayUrl}?key={k}&origin={id}   — SSE stream of peer commands
   *   POST {relayUrl}?key={k}&origin={id}   — JSON body `{cmd}`, fans out
   */
  relayUrl: string;
  /**
   * Optional: called after a peer command is replayed locally. The
   * result reflects the LOCAL capsule's response to the replay —
   * useful for surfacing rejections in the peer path.
   */
  onPeerCommand?: (result: CommandResult, cmd: UiCommand) => void;
  /**
   * Optional: called when the bridge cannot recover (SSE 5xx, JSON
   * parse fail, session.command threw during replay). The bridge
   * keeps trying to reconnect on transport errors — this fires for
   * classification, not lifecycle control.
   */
  onError?: (err: unknown) => void;
}

/**
 * A live cross-tab command bridge. Call `dispatch` in place of
 * `session.command` when you want the command to fan out.
 */
export interface CrossTabBridge {
  /**
   * Run `cmd` on the local session AND post it to peer tabs. Peers
   * replay the command against their own local session, keeping
   * their tab-local capsule in step. Returns the LOCAL command
   * result — peer results surface via `onPeerCommand`.
   */
  dispatch(cmd: UiCommand): Promise<CommandResult>;
  /**
   * Tear down the SSE stream and stop broadcasting. Idempotent.
   */
  close(): void;
  /**
   * Per-bridge origin id — random UUID assigned at construction. In
   * the SSE stream, messages from this origin are echoed back to the
   * sender by the relay, so the bridge filters them out client-side
   * (belt-and-braces: the relay is also expected to drop own-origin
   * fan-outs).
   */
  readonly origin: string;
}

// UiCommand's payload carries `LeafValue` with an Integer(bigint)
// arm. Structured clones handle BigInt fine, but `JSON.stringify`
// throws on it — the SSE payload is JSON over the wire, so encode
// bigints as { $bigint: "<decimal>" } placeholders.
function bigintReplacer(_key: string, value: unknown): unknown {
  return typeof value === "bigint" ? { $bigint: value.toString() } : value;
}

function bigintReviver(_key: string, value: unknown): unknown {
  if (
    value !== null &&
    typeof value === "object" &&
    "$bigint" in (value as Record<string, unknown>) &&
    typeof (value as Record<string, unknown>)["$bigint"] === "string"
  ) {
    return BigInt((value as Record<string, string>)["$bigint"]!);
  }
  return value;
}

/**
 * Bridge a ViewConnection to peer tabs via an SSE relay.
 *
 * D-006's cross-tab clause; Phase-1 stand-in — see the file header.
 * When the capsule moves out-of-tab this helper goes away.
 */
export function bridgeSessionAcrossTabs(
  opts: CrossTabBridgeOptions,
): CrossTabBridge {
  const origin =
    typeof crypto !== "undefined" && "randomUUID" in crypto
      ? crypto.randomUUID()
      : `origin-${Math.random().toString(36).slice(2)}-${Date.now()}`;

  const streamUrl = `${opts.relayUrl}?key=${encodeURIComponent(opts.key)}&origin=${encodeURIComponent(origin)}`;

  let closed = false;
  let source: EventSource | null = null;

  const handleFatal = (err: unknown): void => {
    if (opts.onError) {
      try {
        opts.onError(err);
      } catch {
        // don't propagate onError faults — best-effort observer.
      }
    }
  };

  const openStream = (): void => {
    if (closed) return;
    try {
      source = new EventSource(streamUrl);
    } catch (err) {
      handleFatal(err);
      return;
    }
    source.onmessage = (evt) => {
      let parsed: { origin?: string; cmd?: UiCommand } | null = null;
      try {
        parsed = JSON.parse(evt.data, bigintReviver) as {
          origin?: string;
          cmd?: UiCommand;
        };
      } catch (err) {
        handleFatal(err);
        return;
      }
      // Belt-and-braces: relay already filters own-origin, but drop
      // any that slip through (e.g. a proxy that fans back).
      if (!parsed || parsed.origin === origin || !parsed.cmd) return;
      // Replay on the local session. This runs the peer's command
      // against THIS tab's capsule, keeping the tab-local state in
      // step. We deliberately do NOT re-broadcast — the receiver
      // path is one-way from the relay.
      void (async () => {
        try {
          const result = await opts.session.command(parsed!.cmd!);
          if (opts.onPeerCommand) {
            try {
              opts.onPeerCommand(result, parsed!.cmd!);
            } catch {
              // observer errors don't escape.
            }
          }
        } catch (err) {
          handleFatal(err);
        }
      })();
    };
    source.onerror = () => {
      // EventSource retries automatically; the error handler fires
      // on transient network blips too. We only escalate if the
      // stream closed after we asked it to stay open — which
      // EventSource surfaces via readyState === CLOSED.
      if (source && source.readyState === EventSource.CLOSED && !closed) {
        handleFatal(new Error("cross-tab SSE stream closed unexpectedly"));
      }
    };
  };

  openStream();

  return {
    origin,
    async dispatch(cmd: UiCommand): Promise<CommandResult> {
      // Local first — the caller sees the local result and can
      // react synchronously; peers see the fan-out best-effort.
      const localResult = await opts.session.command(cmd);
      if (closed) return localResult;
      // Fire-and-forget: peer delivery must not block the local
      // command path. Errors surface via onError.
      const body = JSON.stringify({ origin, cmd }, bigintReplacer);
      void fetch(
        `${opts.relayUrl}?key=${encodeURIComponent(opts.key)}&origin=${encodeURIComponent(origin)}`,
        {
          method: "POST",
          headers: { "content-type": "application/json" },
          body,
          // keepalive lets short-lived pages (e.g. beforeunload)
          // still hand the fetch off to the browser's queue.
          keepalive: true,
        },
      ).catch(handleFatal);
      return localResult;
    },
    close(): void {
      if (closed) return;
      closed = true;
      if (source) {
        source.close();
        source = null;
      }
    },
  };
}
