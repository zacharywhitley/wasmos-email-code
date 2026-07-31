// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Bisection reproducer, Chromium/Chrome side. Launches a headless
// Chrome via a spawn call, connects via CDP, navigates to the
// bisect repro page, and polls for the outcome title.

import { spawn } from 'node:child_process';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { CdpClient, getBrowserWsUrl } from './cdp-client.mjs';

const BISECT_HTTP_PORT = parseInt(process.env.BISECT_HTTP_PORT || '9987', 10);
const PAGE = process.env.BISECT_PAGE || '/repro.html';
const CDP_PORT = parseInt(process.env.CHROME_CDP_PORT || '9331', 10);
const CHROME =
    process.env.CHROME_BINARY ||
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';

async function waitForCdp(port, timeoutMs = 8000) {
    const start = Date.now();
    while (Date.now() - start < timeoutMs) {
        try {
            const r = await fetch(`http://127.0.0.1:${port}/json/version`);
            if (r.ok) return;
        } catch (_) {}
        await new Promise((r) => setTimeout(r, 100));
    }
    throw new Error(`Chrome CDP did not come up on port ${port} in ${timeoutMs}ms`);
}

const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'm8-chrome-'));
console.log(`[chrome] user-data-dir=${userDataDir}`);

const chromeArgs = [
    '--headless=new',
    '--disable-gpu',
    '--disable-dev-shm-usage',
    '--no-sandbox',
    `--user-data-dir=${userDataDir}`,
    `--remote-debugging-port=${CDP_PORT}`,
    // WebRTC bits — force loopback candidates so no STUN is needed.
    '--force-webrtc-ip-handling-policy=default_public_interface_only',
    'about:blank',
];

console.log(`[chrome] spawn: ${CHROME} ${chromeArgs.join(' ')}`);
const child = spawn(CHROME, chromeArgs, {
    stdio: ['ignore', 'pipe', 'pipe'],
});
child.stdout.on('data', (d) => process.stdout.write(`[chrome/out] ${d}`));
child.stderr.on('data', (d) => process.stderr.write(`[chrome/err] ${d}`));

let cleanupCalled = false;
function cleanup() {
    if (cleanupCalled) return;
    cleanupCalled = true;
    try { child.kill('SIGTERM'); } catch (_) {}
    setTimeout(() => {
        try { child.kill('SIGKILL'); } catch (_) {}
    }, 2000);
    try { fs.rmSync(userDataDir, { recursive: true, force: true }); } catch (_) {}
}
process.on('exit', cleanup);
process.on('SIGINT', () => { cleanup(); process.exit(130); });
process.on('SIGTERM', () => { cleanup(); process.exit(143); });

try {
    await waitForCdp(CDP_PORT);
    console.log(`[chrome] CDP up on ${CDP_PORT}`);
    const browserWsUrl = await getBrowserWsUrl('127.0.0.1', CDP_PORT);
    const cdp = new CdpClient(browserWsUrl, { debug: false });
    await cdp.connect();
    console.log('[chrome] browser WS attached');

    const url = `http://127.0.0.1:${BISECT_HTTP_PORT}${PAGE}`;
    await cdp.attachNewPage('about:blank');
    await cdp.navigate(url);
    console.log(`[chrome] navigated to ${url}`);

    const start = Date.now();
    const OVERALL = 25000;
    let title = '';
    while (Date.now() - start < OVERALL) {
        await new Promise((r) => setTimeout(r, 2000));
        try {
            const lastLine = await cdp.evaluate(
                '(document.getElementById("log")?.textContent || "").split("\\n").filter(Boolean).slice(-1)[0] || "(empty)"'
            );
            console.log(`[chrome/poll] ${lastLine}`);
            title = await cdp.evaluate('document.title');
            if (title === 'RECV-OK' || title === 'RECV-SUPPRESSED') {
                console.log(`[chrome] title=${title} — outcome captured`);
                break;
            }
        } catch (e) {
            console.log(`[chrome/poll] err: ${e.message}`);
        }
    }
    await cdp.closeTarget();
    cdp.close();
} catch (e) {
    console.error(`[chrome] fatal: ${e && e.stack ? e.stack : e}`);
    process.exitCode = 2;
} finally {
    cleanup();
}
