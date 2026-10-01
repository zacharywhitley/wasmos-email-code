export function createXtermStdioBackend(term) {
    const stdinQueue = [];
    let queuedBytes = 0;
    const ENCODER = new TextEncoder();
    term.onData((data) => {
        const bytes = ENCODER.encode(data);
        stdinQueue.push(bytes);
        queuedBytes += bytes.length;
    });
    const dequeueUpTo = (max) => {
        if (max <= 0 || queuedBytes === 0)
            return new Uint8Array();
        const takeTotal = Math.min(max, queuedBytes);
        const out = new Uint8Array(takeTotal);
        let written = 0;
        while (written < takeTotal && stdinQueue.length > 0) {
            const head = stdinQueue[0];
            if (head === undefined)
                break;
            const remaining = takeTotal - written;
            if (head.length <= remaining) {
                out.set(head, written);
                written += head.length;
                stdinQueue.shift();
            }
            else {
                out.set(head.subarray(0, remaining), written);
                stdinQueue[0] = head.subarray(remaining);
                written = takeTotal;
            }
        }
        queuedBytes -= written;
        return out;
    };
    return {
        writeStdoutRaw: (bytes) => term.write(bytes),
        // xterm has no stderr convention; interleave into the same pane.
        writeStderrRaw: (bytes) => term.write(bytes),
        readStdin: dequeueUpTo,
    };
}
//# sourceMappingURL=xterm-stdio.js.map