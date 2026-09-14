import { useCallback, useEffect, useState } from "react";
import { useWasmOSSession, WasmOSView } from "@wasmos/react";
import type { CommandResult, PatchSet } from "@wasmos/protocol";

export function App() {
    const session = useWasmOSSession({
        component: "counter",
        projection: "counter",
        parameters: { initial: "0" },
    });
    const [version, setVersion] = useState<number>(0);
    const [lastLabel, setLastLabel] = useState<string | null>(null);
    const [status, setStatus] = useState<string>("booting…");

    // Flip the data-wasmos-ready attribute the moment the session
    // hook reports ready. WasmOSView's mount is async but completes
    // within milliseconds; the test's own locator timeouts absorb
    // the small remaining gap before the initial snapshot is in DOM.
    useEffect(() => {
        if (session.ready) {
            document.documentElement.setAttribute("data-wasmos-ready", "");
        }
    }, [session.ready]);

    const onPatch = useCallback((patch: PatchSet) => {
        setVersion(Number(patch.toVersion));
        setStatus("ready");
    }, []);

    const dispatch = useCallback(
        async (name: string, payload: { name: string; value: bigint }[] | null, label: string) => {
            if (!session.ready) return;
            const result: CommandResult = await session.session.command({
                view: session.session.viewId,
                name,
                target: undefined,
                payload: payload
                    ? payload.map((p) => ({
                          name: p.name,
                          value: { tag: "integer", val: p.value },
                      }))
                    : [],
                expectedVersion: undefined,
                idempotencyKey: crypto.randomUUID(),
            });
            if (result.tag === "accepted") {
                setLastLabel(`${label} (cmd=${result.val.commandId})`);
            } else {
                setStatus(`command ${name} ${result.tag}`);
            }
        },
        [session],
    );

    if (session.error) {
        return (
            <div>
                <h1>WasmOS counter (React)</h1>
                <p style={{ color: "red" }}>
                    boot failed:{" "}
                    {session.error instanceof Error
                        ? session.error.message
                        : String(session.error)}
                </p>
            </div>
        );
    }

    return (
        <div>
            <h1>WasmOS counter (React)</h1>
            <p>
                Same wasm component as{" "}
                <a href="http://127.0.0.1:5178/">examples/counter</a>. Only the
                framework skin differs.
            </p>

            {session.ready ? (
                <WasmOSView
                    session={session.session}
                    onPatch={onPatch}
                    data-testid="counter-root"
                />
            ) : (
                <div data-testid="counter-root">Mounting…</div>
            )}

            <div className="controls">
                <button
                    data-testid="btn-decrement"
                    onClick={() =>
                        void dispatch(
                            "decrement",
                            [{ name: "by", value: 1n }],
                            "-1",
                        )
                    }
                    disabled={!session.ready}
                >
                    Decrement
                </button>
                <button
                    data-testid="btn-increment"
                    onClick={() =>
                        void dispatch(
                            "increment",
                            [{ name: "by", value: 1n }],
                            "+1",
                        )
                    }
                    disabled={!session.ready}
                >
                    Increment
                </button>
                <button
                    data-testid="btn-reset"
                    onClick={() =>
                        void dispatch(
                            "reset",
                            [{ name: "to", value: 0n }],
                            "reset",
                        )
                    }
                    disabled={!session.ready}
                >
                    Reset
                </button>
            </div>

            <dl>
                <dt>view-id</dt>
                <dd data-testid="view-id">{session.ready ? session.session.viewId : "—"}</dd>
                <dt>version</dt>
                <dd data-testid="version">{version}</dd>
                <dt>last command</dt>
                <dd data-testid="last-command">{lastLabel ?? ""}</dd>
            </dl>

            <p data-testid="status">{status}</p>
        </div>
    );
}
