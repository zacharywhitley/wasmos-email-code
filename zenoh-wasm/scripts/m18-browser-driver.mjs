// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Minimal webdriver client for m18-bundlers-e2e.sh. Opens a Firefox
// headless session against a running geckodriver, navigates to the
// given URL, and polls for a `#status` element with textContent
// "ok" or "fail". Prints the on-page <pre id="log"> contents at the
// end for diagnostics.
//
// Usage:
//   node m18-browser-driver.mjs --url <URL> --geckodriver <URL> --timeout <MS>

const args = new Map();
for (let i = 2; i < process.argv.length; i += 2) {
    const key = process.argv[i]?.replace(/^--/, '');
    const val = process.argv[i + 1];
    if (key) args.set(key, val);
}
const PAGE_URL = args.get('url');
const GECKODRIVER_URL = args.get('geckodriver');
const TIMEOUT_MS = parseInt(args.get('timeout') || '45000', 10);
if (!PAGE_URL || !GECKODRIVER_URL) {
    console.error('usage: m18-browser-driver.mjs --url <URL> --geckodriver <URL> [--timeout <MS>]');
    process.exit(2);
}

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

let sessionId = null;
try {
    const session = await wdPost('/session', {
        capabilities: {
            alwaysMatch: {
                'moz:firefoxOptions': {
                    args: ['-headless'],
                    prefs: {
                        'javascript.options.wasm_js_promise_integration': true,
                        'javascript.options.wasm_experimental_features': true,
                    },
                },
                acceptInsecureCerts: true,
            },
        },
    });
    sessionId = session.sessionId;
    console.log(`[m18-browser] session=${sessionId} url=${PAGE_URL}`);

    await wdPost(`/session/${sessionId}/url`, { url: PAGE_URL });

    const start = Date.now();
    let status = null;
    while (Date.now() - start < TIMEOUT_MS) {
        const val = await wdPost(`/session/${sessionId}/execute/sync`, {
            script: 'return document.getElementById("status")?.textContent || null',
            args: [],
        });
        if (val === 'ok' || val === 'fail') {
            status = val;
            break;
        }
        await new Promise((r) => setTimeout(r, 300));
    }

    const log = await wdPost(`/session/${sessionId}/execute/sync`, {
        script: 'return document.getElementById("log")?.textContent || "(no log)"',
        args: [],
    });
    console.log('--- browser log ---');
    console.log(log);
    console.log('--- end log ---');

    if (status === 'ok') {
        console.log('[m18-browser] OK');
        process.exitCode = 0;
    } else if (status === 'fail') {
        console.error('[m18-browser] FAIL — page reported #status=fail');
        process.exitCode = 1;
    } else {
        console.error(`[m18-browser] TIMEOUT after ${TIMEOUT_MS}ms — no #status element`);
        process.exitCode = 1;
    }
} catch (e) {
    console.error(`[m18-browser] fatal: ${e && e.stack ? e.stack : e}`);
    process.exitCode = 2;
} finally {
    if (sessionId) {
        try { await wdDelete(`/session/${sessionId}`); }
        catch (_) { /* ignore */ }
    }
}
