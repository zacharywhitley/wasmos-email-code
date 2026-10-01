/**
 * Phase 4.1 — xterm.js stdio backend.
 *
 * Returns `ConsoleOptions` suitable for `createConsoleRegistration`
 * (or `createBrowserPrimitivesRegistrations`), wiring stdout +
 * stderr straight to an xterm.js terminal and reading stdin from
 * the terminal's input queue.
 *
 * The xterm.js dependency is a peer — consumers pass a configured
 * `Terminal` instance so this package doesn't bundle it.  Compatible
 * with xterm.js 5.x; a `Terminal`-shaped duck type is accepted so
 * forks (xterm-headless, @xterm/xterm) all work.
 *
 * Usage:
 *   import { Terminal } from '@xterm/xterm'
 *   const term = new Terminal(); term.open(hostDiv)
 *   const stdio = createXtermStdioBackend(term)
 *   const regs = createBrowserPrimitivesRegistrations({ console: stdio })
 */
import type { ConsoleOptions } from './console.js';
interface XtermLike {
    write(data: string | Uint8Array): void;
    onData(cb: (data: string) => void): {
        dispose(): void;
    };
}
export declare function createXtermStdioBackend(term: XtermLike): ConsoleOptions;
export {};
//# sourceMappingURL=xterm-stdio.d.ts.map