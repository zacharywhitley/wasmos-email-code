// Terminal demo — xterm.js in the browser wired to a wasm-cm component
// that owns the shell state. See docs/vela-strategy.md's "Terminal"
// section for why this exists: it's the clearest single-page demo of
// the WasmOS execution model, because the whole "operating system"
// visible to the terminal (its filesystem, its working directory,
// its command dispatch) lives inside one Wasm component instance and
// nowhere else.
//
// The component's WIT surface is `wasmos:terminal/terminal` — an
// `open` free function returning a `session` resource; each session
// has `cwd`, `prompt`, and an async `execute(line) -> stream<chunk>`.
// This example uses the low-level @wasmos/sdk primitives
// (bootAndLoad + LiveInstance's callTopLevel/callMethod +
// streamRead/streamIsClosed) rather than the reactive-view surface,
// since the terminal has no PatchSets to apply.

import {
    bootAndLoad,
    decodeFrame,
    encodeFrame,
} from "@wasmos/sdk";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";

const RUNTIME_GUEST_URL = "/runtime-guest.wasm";
const COMPONENT_URL = "/components/terminal.component.wasm";
const INTERFACE = "wasmos:terminal/terminal@0.1.0";
const RESOURCE = "session";

const statusEl = document.getElementById("status");
const setStatus = (t) => {
    statusEl.textContent = t;
};

async function boot() {
    setStatus("fetching runtime-guest…");
    const runtimeGuestBytes = new Uint8Array(
        await (await fetch(RUNTIME_GUEST_URL)).arrayBuffer(),
    );
    setStatus("fetching terminal component…");
    const componentBytes = new Uint8Array(
        await (await fetch(COMPONENT_URL)).arrayBuffer(),
    );

    setStatus("booting runtime…");
    const { live } = await bootAndLoad({
        runtimeGuestBytes,
        componentBytes,
        interfaceName: INTERFACE,
    });

    setStatus("opening session…");
    const openFrame = encodeFrame([{ tag: "string", val: "/" }]);
    const openOut = await live.callTopLevel("open", openFrame);
    const openVals = decodeFrame(openOut);
    if (openVals.length !== 1 || openVals[0].tag !== "own") {
        throw new Error(
            `terminal.open: expected [own], got ${JSON.stringify(openVals)}`,
        );
    }
    const sessionHandle = openVals[0].handle;

    // Fetch the session-scoped output stream. WIT method returns
    // the stream reader handle; we hold it for the terminal's
    // lifetime and poll for chunks each command produces.
    const outputOut = await live.callMethod(
        RESOURCE,
        "output",
        encodeFrame([{ tag: "borrow", handle: sessionHandle }]),
    );
    const outputVals = decodeFrame(outputOut);
    if (outputVals.length !== 1 || outputVals[0].tag !== "stream") {
        throw new Error(
            `terminal.output: expected [stream], got ${JSON.stringify(outputVals)}`,
        );
    }
    const outputStreamHandle = outputVals[0].handle;

    // Fetch the initial prompt so the terminal starts at cwd.
    const promptFrame = encodeFrame([
        { tag: "borrow", handle: sessionHandle },
    ]);
    const promptOut = await live.callMethod(RESOURCE, "prompt", promptFrame);
    const promptVals = decodeFrame(promptOut);
    let prompt = promptVals[0]?.val ?? "$ ";

    const term = new Terminal({
        cursorBlink: true,
        fontFamily:
            'ui-monospace, SFMono-Regular, "SF Mono", Menlo, Monaco, "Cascadia Mono", monospace',
        fontSize: 13,
        theme: {
            background: "#0e1116",
            foreground: "#e6e6e6",
            cursor: "#58a6ff",
            selectionBackground: "#264f78",
        },
        convertEol: true,
    });
    term.open(document.getElementById("term"));
    term.focus();

    // Session boot banner + first prompt.
    term.writeln("\x1b[36mwasmos-terminal\x1b[0m — type `help` for commands");
    term.write(prompt);

    let buffer = "";
    let running = false;

    async function runLine(line) {
        running = true;
        try {
            // Fire the command; the guest writes its output into the
            // session-scoped output stream (opened at boot). Await
            // the execute call so it completes before we start
            // polling — the guest's async execute .awaits its
            // stream.write, so by the time this resolves, chunks
            // are in the buffer.
            const args = encodeFrame([
                { tag: "borrow", handle: sessionHandle },
                { tag: "string", val: line },
            ]);
            await live.callMethod(RESOURCE, "execute", args);
            // Drain the output stream until we see an end-of-command
            // marker (or the stream closes on session teardown).
            let done = false;
            let delay = 4;
            const MAX_DELAY = 64;
            while (!done) {
                const frame = live.streamRead(outputStreamHandle, 32);
                if (frame.length > 0) {
                    for (const chunk of decodeFrame(frame)) {
                        const streamField = chunk.fields.find(
                            (f) => f.name === "stream",
                        )?.value;
                        const dataField = chunk.fields.find(
                            (f) => f.name === "data",
                        )?.value;
                        const caseName = streamField?.caseName;
                        if (caseName === "end-of-command") {
                            done = true;
                            break;
                        }
                        if (!dataField) continue;
                        const data = dataField.val;
                        const isErr = caseName === "stderr";
                        term.write(isErr ? `\x1b[31m${data}\x1b[0m` : data);
                    }
                    if (done) break;
                    delay = 4;
                    continue;
                }
                if (live.streamIsClosed(outputStreamHandle)) break;
                await new Promise((r) => setTimeout(r, delay));
                delay = Math.min(delay * 2, MAX_DELAY);
            }
            // Refresh prompt — cd may have changed cwd.
            const p = await live.callMethod(
                RESOURCE,
                "prompt",
                encodeFrame([{ tag: "borrow", handle: sessionHandle }]),
            );
            const pv = decodeFrame(p);
            prompt = pv[0]?.val ?? "$ ";
        } finally {
            running = false;
            term.write(prompt);
        }
    }

    term.onData((data) => {
        if (running) return; // ignore keystrokes mid-command
        for (const ch of data) {
            const code = ch.charCodeAt(0);
            if (ch === "\r") {
                // Enter
                term.write("\r\n");
                const line = buffer;
                buffer = "";
                if (line.trim() === "") {
                    term.write(prompt);
                    return;
                }
                if (line.trim() === "clear") {
                    buffer = "";
                    term.write("\x1b[2J\x1b[H");
                    term.write(prompt);
                    return;
                }
                void runLine(line);
                return;
            }
            if (code === 127) {
                // Backspace
                if (buffer.length > 0) {
                    buffer = buffer.slice(0, -1);
                    term.write("\b \b");
                }
                continue;
            }
            if (code >= 0x20 && code !== 0x7f) {
                buffer += ch;
                term.write(ch);
            }
        }
    });

    setStatus("ready");
    // Test hook — Playwright reads from window.__terminal to drive the
    // demo deterministically. Not part of the shipped API.
    window.__terminal = Object.freeze({
        ready: true,
        run: async (line) => {
            const oldBuffer = buffer;
            buffer = "";
            term.write("\r\n");
            await runLine(line);
            buffer = oldBuffer;
        },
        readScreen: () => {
            const lines = [];
            for (let i = 0; i < term.buffer.active.length; i++) {
                const line = term.buffer.active.getLine(i);
                if (line) lines.push(line.translateToString(true));
            }
            return lines.join("\n");
        },
    });
    document.documentElement.setAttribute("data-wasmos-ready", "");
}

boot().catch((err) => {
    console.error("[terminal example] boot failed:", err);
    setStatus(`boot failed: ${err && err.message ? err.message : String(err)}`);
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
});
