// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Bisection reproducer, Firefox side. Assumes geckodriver is
// listening on GECKODRIVER_URL (default http://127.0.0.1:4444).
// The bisect server (ws-echo-server.mjs) should already be running
// on BISECT_HTTP_PORT (default 9987).

const GECKODRIVER_URL = process.env.GECKODRIVER_URL || 'http://127.0.0.1:4444';
const BISECT_HTTP_PORT = parseInt(process.env.BISECT_HTTP_PORT || '9987', 10);
const PAGE = process.env.BISECT_PAGE || '/repro.html';

async function wdPost(p, body) {
    const r = await fetch(`${GECKODRIVER_URL}${p}`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(body),
    });
    const j = await r.json();
    if (j.value && j.value.error) {
        throw new Error(`webdriver POST ${p} failed: ${JSON.stringify(j.value)}`);
    }
    return j.value;
}
async function wdDelete(p) {
    const r = await fetch(`${GECKODRIVER_URL}${p}`, { method: 'DELETE' });
    return (await r.json()).value;
}

const CAPS = {
    capabilities: {
        alwaysMatch: {
            'moz:firefoxOptions': {
                args: ['-headless'],
                prefs: {
                    'media.peerconnection.enabled': true,
                    'media.peerconnection.ice.no_host': false,
                    'network.proxy.type': 0,
                },
            },
            acceptInsecureCerts: true,
        },
    },
};

let sessionId = null;
try {
    const session = await wdPost('/session', CAPS);
    sessionId = session.sessionId;
    console.log(`[firefox] session=${sessionId}`);
    const url = `http://127.0.0.1:${BISECT_HTTP_PORT}${PAGE}`;
    console.log(`[firefox] navigate ${url}`);
    await wdPost(`/session/${sessionId}/url`, { url });

    // Poll driver log every 2s in case we time out.
    const start = Date.now();
    const OVERALL = 20000;
    while (Date.now() - start < OVERALL) {
        await new Promise((r) => setTimeout(r, 2000));
        try {
            const txt = await wdPost(`/session/${sessionId}/execute/sync`, {
                script: 'return document.getElementById("log")?.textContent || ""',
                args: [],
            });
            const lastLine = (txt || '').split('\n').filter(Boolean).slice(-1)[0] || '(empty)';
            console.log(`[firefox/poll] ${lastLine}`);
            const title = await wdPost(`/session/${sessionId}/execute/sync`, {
                script: 'return document.title',
                args: [],
            });
            if (title === 'RECV-OK' || title === 'RECV-SUPPRESSED') {
                console.log(`[firefox] title=${title} — outcome captured`);
                break;
            }
        } catch (e) {
            console.log(`[firefox/poll] err: ${e.message}`);
        }
    }
} catch (e) {
    console.error(`[firefox] fatal: ${e && e.stack ? e.stack : e}`);
    process.exitCode = 2;
} finally {
    if (sessionId) {
        try { await wdDelete(`/session/${sessionId}`); } catch (_) {}
    }
}
