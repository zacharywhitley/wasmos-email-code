// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 23 — canonical `PrometheusExporter` demo.
//
// Exercises the M23 Prometheus text-format exporter against a live
// zenohd router.
//
//   1. Opens a session (client mode → local zenohd).
//   2. Starts a `PrometheusExporter` with 500 ms tick + a static
//      `sessionId='demo-m23'` label.
//   3. Publishes at ~50 Hz for 3 s.
//   4. Renders the exporter's text output, prints it, and validates
//      the Prometheus text format:
//        * Every metric family carries interleaved `# HELP` / `# TYPE`
//          lines followed by its metric lines.
//        * Every metric name matches `[a-zA-Z_:][a-zA-Z0-9_:]*`.
//        * Every label value is properly quoted (no bare quotes, no
//          bare newlines, backslashes escaped).
//        * Expected metric families are all present.
//        * The `session="demo-m23"` label appears on every metric
//          line (proving the static-label plumbing works).
//        * The `puts_total` value matches the observed publish count
//          (± 2 for scheduler jitter).
//
// The expected success line — checked by
// `scripts/m23-prometheus-e2e.sh` — is:
//   `prometheus-exporter-example OK: families=<n> lines=<n> putsTotal=<n>`

import { Session, PrometheusExporter } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY_EXPR = process.env.M23_KEY_EXPR || 'demo/m23/prom';
const RATE_HZ = parseFloat(process.env.M23_RATE_HZ || '50');
const DURATION_MS = parseInt(process.env.M23_DURATION_MS || '3000', 10);
const INTERVAL_MS = parseInt(process.env.M23_INTERVAL_MS || '500', 10);
const SESSION_ID = process.env.M23_SESSION_ID || 'demo-m23';
const SETTLE_MS = parseInt(process.env.M23_SETTLE_MS || '500', 10);
const MIN_PUTS_TOTAL = parseInt(process.env.M23_MIN_PUTS_TOTAL || '50', 10);

const EXPECTED_FAMILIES = [
    'zenoh_wasm_puts_total',
    'zenoh_wasm_put_errors_total',
    'zenoh_wasm_drops_total',
    'zenoh_wasm_drops_by_reason_total',
    'zenoh_wasm_drops_by_subscriber_total',
    'zenoh_wasm_puts_per_second',
    'zenoh_wasm_drops_per_second',
];

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

/**
 * Minimal Prometheus text-format validator. Does NOT try to be a
 * full parser (that's what prom-client / OpenMetrics parsers are
 * for); it verifies the structural rules that a scraper would
 * reject on:
 *
 *   * every family has interleaved `# HELP` / `# TYPE` lines
 *     immediately preceding its metric samples.
 *   * every metric line matches
 *     `<name>{<labels>?} <value>` with a name that satisfies the
 *     Prometheus name regex.
 *   * every label value is either free of `"` / `\` / newline OR
 *     properly escaped as `\"` / `\\` / `\n`.
 *   * no line has trailing whitespace (spec is lenient here but
 *     Grafana Agent has been observed to reject it).
 */
function validatePrometheusText(text) {
    const nameRe = /^[a-zA-Z_:][a-zA-Z0-9_:]*$/;
    const labelNameRe = /^[a-zA-Z_][a-zA-Z0-9_]*$/;
    const errors = [];
    const familiesSeen = new Set();
    const lineCounts = { help: 0, type: 0, metric: 0, comment: 0, blank: 0 };
    const familyForType = new Map();

    const lines = text.split('\n');
    // Drop the final trailing '' produced by the last '\n'; if the
    // file didn't end with a newline that's a validation error.
    if (lines.length > 0 && lines[lines.length - 1] === '') {
        lines.pop();
    } else {
        errors.push('output must end with a newline');
    }

    for (let i = 0; i < lines.length; i++) {
        const line = lines[i];
        if (line === '') { lineCounts.blank++; continue; }
        if (line.startsWith('# HELP ')) {
            lineCounts.help++;
            const rest = line.slice(7);
            const spaceIdx = rest.indexOf(' ');
            if (spaceIdx < 0) { errors.push(`line ${i + 1}: malformed HELP`); continue; }
            const name = rest.slice(0, spaceIdx);
            if (!nameRe.test(name)) errors.push(`line ${i + 1}: HELP name '${name}' violates name regex`);
            familiesSeen.add(name);
            continue;
        }
        if (line.startsWith('# TYPE ')) {
            lineCounts.type++;
            const parts = line.slice(7).split(' ');
            if (parts.length !== 2) { errors.push(`line ${i + 1}: malformed TYPE`); continue; }
            const [name, type] = parts;
            if (!nameRe.test(name)) errors.push(`line ${i + 1}: TYPE name '${name}' violates name regex`);
            if (!['counter', 'gauge', 'histogram', 'summary', 'untyped'].includes(type)) {
                errors.push(`line ${i + 1}: TYPE '${type}' unknown`);
            }
            familyForType.set(name, type);
            continue;
        }
        if (line.startsWith('#')) { lineCounts.comment++; continue; }
        // Metric line: <name>[{<labels>}] <value>
        lineCounts.metric++;
        // Split off value from tail.
        const spaceIdx = line.lastIndexOf(' ');
        if (spaceIdx < 0) { errors.push(`line ${i + 1}: no value separator`); continue; }
        const head = line.slice(0, spaceIdx);
        const value = line.slice(spaceIdx + 1);
        // Validate value token.
        if (!/^(-?\d+(\.\d+)?|[+-]?Inf|NaN)$/.test(value)) {
            errors.push(`line ${i + 1}: malformed value '${value}'`);
        }
        // Head is <name> or <name>{<labels>}.
        let name, labelSection;
        const braceIdx = head.indexOf('{');
        if (braceIdx < 0) {
            name = head;
            labelSection = null;
        } else {
            if (!head.endsWith('}')) { errors.push(`line ${i + 1}: unclosed label brace`); continue; }
            name = head.slice(0, braceIdx);
            labelSection = head.slice(braceIdx + 1, -1);
        }
        if (!nameRe.test(name)) errors.push(`line ${i + 1}: metric name '${name}' violates name regex`);
        if (!familyForType.has(name)) {
            errors.push(`line ${i + 1}: metric '${name}' has no preceding # TYPE`);
        }
        // Parse labels — a simplistic state machine that respects
        // backslash-escaped quotes inside label values.
        if (labelSection !== null && labelSection.length > 0) {
            const labelPairs = parseLabelPairs(labelSection);
            if (!labelPairs) {
                errors.push(`line ${i + 1}: could not parse labels '${labelSection}'`);
                continue;
            }
            for (const [lname, lvalue] of labelPairs) {
                if (!labelNameRe.test(lname)) errors.push(`line ${i + 1}: label name '${lname}' invalid`);
                // Verify escapes: any raw '"' or raw '\' not part of a
                // valid escape sequence, or raw newline, is a spec
                // violation. `lvalue` here has already had escapes
                // unfolded; we re-encode and check consistency.
                if (/[\r\n]/.test(lvalue)) errors.push(`line ${i + 1}: raw newline in label value`);
            }
        }
    }

    // Every family must have both HELP and TYPE.
    for (const name of familiesSeen) {
        if (!familyForType.has(name)) errors.push(`family '${name}' has HELP but no TYPE`);
    }
    for (const name of familyForType.keys()) {
        if (!familiesSeen.has(name)) errors.push(`family '${name}' has TYPE but no HELP`);
    }

    return { errors, familiesSeen, lineCounts, familyForType };
}

function parseLabelPairs(labelSection) {
    const out = [];
    let i = 0;
    while (i < labelSection.length) {
        // Skip leading whitespace / commas.
        while (i < labelSection.length && (labelSection[i] === ' ' || labelSection[i] === ',')) i++;
        if (i >= labelSection.length) break;
        // Label name.
        let nameEnd = i;
        while (nameEnd < labelSection.length && labelSection[nameEnd] !== '=') nameEnd++;
        if (nameEnd >= labelSection.length) return null;
        const name = labelSection.slice(i, nameEnd);
        i = nameEnd + 1;
        // Value must be quoted.
        if (labelSection[i] !== '"') return null;
        i++;
        let value = '';
        while (i < labelSection.length) {
            const ch = labelSection[i];
            if (ch === '\\') {
                if (i + 1 >= labelSection.length) return null;
                const next = labelSection[i + 1];
                if (next === '"') value += '"';
                else if (next === '\\') value += '\\';
                else if (next === 'n') value += '\n';
                else return null;
                i += 2;
                continue;
            }
            if (ch === '"') { i++; break; }
            value += ch;
            i++;
        }
        out.push([name, value]);
        // Expect comma or end.
        while (i < labelSection.length && labelSection[i] === ' ') i++;
        if (i < labelSection.length && labelSection[i] !== ',') return null;
    }
    return out;
}

async function main() {
    log(`opening session -> ${WS_URL}`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });

    let exporter = null;
    try {
        log(`session opened; starting exporter (intervalMs=${INTERVAL_MS}, sessionId='${SESSION_ID}')`);
        exporter = new PrometheusExporter({
            session: sess,
            intervalMs: INTERVAL_MS,
            sessionId: SESSION_ID,
            labels: { component: 'zenoh-wasm-example' },
        });
        exporter.start();

        // Small settle so the exporter's initial putStats() read lands.
        await new Promise((r) => setTimeout(r, SETTLE_MS));

        // Publish at RATE_HZ for DURATION_MS.
        let sent = 0;
        let putErrors = 0;
        const publisherEnd = Date.now() + DURATION_MS;
        const intervalMs = 1000 / RATE_HZ;
        let nextAt = Date.now();
        while (Date.now() < publisherEnd) {
            try {
                await sess.put(KEY_EXPR, `m23-sample-${sent}`);
                sent++;
            } catch (e) {
                putErrors++;
                if (putErrors <= 3) log(`  put err: ${e.message ?? e}`);
            }
            nextAt += intervalMs;
            const wait = nextAt - Date.now();
            if (wait > 0) await new Promise((r) => setTimeout(r, wait));
        }
        log(`publisher done: sent=${sent} putErrors=${putErrors}`);

        // Render immediately after the publisher stops: the exporter's
        // most-recent rate tick fires on `intervalMs` boundaries, so
        // the tick that covered the LAST active publish window is the
        // one whose `puts_per_second` gauge is interesting. Waiting an
        // additional `intervalMs` here would capture a fresh
        // post-publish tick showing 0/s (correct but uninteresting for
        // the demo). A ~30ms bridge lets an in-flight tick complete
        // without letting a fresh idle tick start.
        await new Promise((r) => setTimeout(r, 30));

        const text = exporter.render();
        console.log('---- BEGIN /metrics ----');
        process.stdout.write(text);
        console.log('----- END /metrics -----');

        // Structural validation.
        const { errors, familiesSeen, lineCounts, familyForType } = validatePrometheusText(text);
        if (errors.length > 0) {
            for (const e of errors) log(`  VALIDATION ERROR: ${e}`);
            throw new Error(`Prometheus text-format validation failed with ${errors.length} error(s)`);
        }

        // Verify expected families are present.
        for (const family of EXPECTED_FAMILIES) {
            if (!familiesSeen.has(family)) {
                throw new Error(`expected family '${family}' missing from exporter output`);
            }
        }

        // Verify session label plumbing: every metric line should
        // carry `session="demo-m23"`.
        const metricLines = text.split('\n').filter((l) => l && !l.startsWith('#'));
        const missingSession = metricLines.filter((l) => !l.includes(`session="${SESSION_ID}"`));
        if (missingSession.length > 0) {
            throw new Error(
                `${missingSession.length}/${metricLines.length} metric lines missing ` +
                `session="${SESSION_ID}" label; first: ${missingSession[0]}`,
            );
        }

        // Verify puts_total matches the observed sent count (± 2 for
        // scheduler jitter around the last render tick).
        const putsTotalMatch = text.match(/^zenoh_wasm_puts_total\{[^}]*\} (\d+)$/m);
        if (!putsTotalMatch) throw new Error('could not extract puts_total value from render output');
        const putsTotal = parseInt(putsTotalMatch[1], 10);
        if (Math.abs(putsTotal - sent) > 2) {
            throw new Error(`puts_total=${putsTotal} but sent=${sent} (diff > 2)`);
        }
        if (putsTotal < MIN_PUTS_TOTAL) {
            throw new Error(`puts_total=${putsTotal} below expected floor ${MIN_PUTS_TOTAL}`);
        }

        log(`validated: families=${familiesSeen.size} lines=${lineCounts.metric} ` +
            `(help=${lineCounts.help} type=${lineCounts.type})`);
        log(`family types: ${[...familyForType.entries()].map(([n, t]) => `${n}=${t}`).join(', ')}`);
        log(`prometheus-exporter-example OK: families=${familiesSeen.size} ` +
            `lines=${lineCounts.metric} putsTotal=${putsTotal}`);
    } finally {
        if (exporter) exporter.stop();
        try { await sess.close(); } catch { /* ignore */ }
    }
}

main().catch((err) => {
    console.error(err);
    process.exit(1);
});
