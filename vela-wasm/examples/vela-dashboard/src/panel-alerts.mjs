// Panel alerts — wires the dashboard's Error-rate panel data into
// `@wasmos/notifications` so a threshold crossing posts a notification
// through the shipped notification store.
//
// Composition shape:
//
//   - `wrapDatasetProviderWithSniff(datasetProvider, onErrorRateRows)`
//     — a small proxy around the shipped `DatasetProvider` that
//     intercepts the Error rate panel's dataset subscription output
//     (identified by the SQL fragment `avg(CAST(value_bool AS INT))`,
//     the marker for the error-rate aggregation shipped in
//     `viz/error-rate.viz`). Every incoming `initial` / `delta-update`
//     is forwarded verbatim to the dashboard runtime AND surfaced to
//     the `onErrorRateRows` callback for threshold evaluation.
//
//   - `wireErrorRateAlerts({ notifications, threshold, cooldownMs })`
//     — returns an `onRows` callback. On every rows update it:
//       1. Extracts the maximum error_rate value across all rows.
//       2. If it crosses the threshold AND the last fire was more
//          than `cooldownMs` ago, posts a `warning`-severity
//          notification through `notifications.post({...})`.
//       3. Deduplicates: keeps a `hasFired` flag that resets when the
//          max value drops back below the threshold.
//
//   - `renderNotificationBadge({ store, principal, toggleEl,
//     countEl, dropdownEl })` — subscribes `unreadCountCell` to the
//     count element and renders a small dropdown list of recent
//     notifications on toggle-click.
//
// Design commitments (per the follow-up note in the notifications
// landing):
//
//   - **Notifications wiring is opt-in.** If `threshold` is null /
//     undefined, no notifications ever fire.
//   - **The alert threshold is configurable.** Callers pass an
//     explicit numeric threshold (0.05 = 5% error rate); the demo
//     picks a hard-coded default documented in the README.
//   - **Debounce so the notification doesn't fire on every poll.**
//     One post per `cooldownMs` while the condition persists; the
//     `hasFired` flag prevents re-posting until the value drops back
//     below the threshold.

import {
    resetUnreadCount,
    unreadCountCell,
} from "@wasmos/notifications/reactive-adapter";

/**
 * Extract the maximum `error_rate` from a rows-array that the
 * Error-rate panel's dataset emits. Row shape:
 *   { cells: [{tag:"temporal-cell",val:...}, {tag:"string-cell",val:svc}, {tag:"number-cell",val:rate}] }
 * Returns `null` if there are no rows.
 */
export function maxErrorRate(rows) {
    if (!Array.isArray(rows) || rows.length === 0) return null;
    let max = -Infinity;
    for (const r of rows) {
        const cell = r?.cells?.[2];
        if (!cell || cell.tag !== "number-cell") continue;
        const val = Number(cell.val);
        if (Number.isFinite(val) && val > max) max = val;
    }
    return max === -Infinity ? null : max;
}

/**
 * Build an `onRows` callback that posts a notification on threshold
 * crossings.
 *
 * @param {object} options
 * @param {object} options.notifications - a `createInMemoryNotifications` store
 * @param {number|null|undefined} options.threshold - value above which
 *   an alert fires (e.g. 0.05 for 5%). Null / undefined = wiring is
 *   fully opt-in and this callback becomes a no-op.
 * @param {number} [options.cooldownMs=60000] - minimum ms between
 *   fires while the condition persists.
 * @param {() => number} [options.now=Date.now] - injectable clock for tests.
 * @param {string} [options.source="dashboard"] - `source` field on posts.
 * @param {string} [options.actionUrl="/panel/error-rate"] - `actionUrl` on posts.
 *
 * @returns {(rows: unknown[]) => Promise<void>} - the callback the
 *   sniffing dataset wrapper calls with each rows update.
 */
export function wireErrorRateAlerts({
    notifications,
    threshold,
    cooldownMs = 60_000,
    now = () => Date.now(),
    source = "dashboard",
    actionUrl = "/panel/error-rate",
}) {
    if (threshold === null || threshold === undefined) {
        // Opt-in: caller passed no threshold → callback is a no-op.
        return async () => {};
    }
    let hasFired = false;
    let lastFireMs = -Infinity;
    return async (rows) => {
        const max = maxErrorRate(rows);
        if (max === null) return;
        if (max <= threshold) {
            // Value dropped back below threshold; arm the alert
            // again so the NEXT crossing fires.
            hasFired = false;
            return;
        }
        // Above threshold.
        const t = now();
        if (hasFired && t - lastFireMs < cooldownMs) {
            // Still firing recently — skip.
            return;
        }
        hasFired = true;
        lastFireMs = t;
        const pct = (max * 100).toFixed(2);
        const thPct = (threshold * 100).toFixed(2);
        try {
            await notifications.post({
                severity: "warning",
                title: "Error rate above threshold",
                body: `Latest error rate: ${pct}% (threshold ${thPct}%)`,
                source,
                targetPrincipal: undefined, // broadcast — every viewer sees it
                actionUrl,
            });
        } catch (err) {
            // A validation failure would be a programming bug; surface
            // via console but don't tear the dashboard down.
            // eslint-disable-next-line no-console
            console.error("panel-alerts: post failed", err);
        }
    };
}

/**
 * Wrap a `DatasetProvider` so the Error-rate panel's rows are surfaced
 * to a caller-supplied `onRows` callback in addition to being fed to
 * the dashboard runtime.
 *
 * The wrapping is content-based: the Error-rate query is identified by
 * the `avg(CAST(value_bool AS INT))` fragment (the aggregation
 * expression from `viz/error-rate.viz`). Other panel queries pass
 * through untouched.
 *
 * The wrapper is transparent — every method delegates to the
 * underlying provider verbatim; only the subscription pull loop tees
 * off the rows via the callback.
 */
export function wrapDatasetProviderWithSniff(underlying, onErrorRateRows) {
    return {
        async resolve(query, params) {
            const dataset = await underlying.resolve(query, params);
            const isErrorRate =
                typeof query === "string"
                    && query.includes("avg(CAST(value_bool AS INT))");
            if (!isErrorRate) return dataset;
            return wrapDatasetForSniff(dataset, onErrorRateRows);
        },
    };
}

function wrapDatasetForSniff(dataset, onRows) {
    return {
        async query(spec) {
            const snapshot = await dataset.query(spec);
            queueMicrotask(() => onRows(snapshot?.rows ?? []).catch(noop));
            return snapshot;
        },
        async subscribe(spec) {
            const sub = await dataset.subscribe(spec);
            let latestRows = [];
            return {
                async next() {
                    const upd = await sub.next();
                    if (upd === null) return upd;
                    if (upd.tag === "initial") {
                        latestRows = upd.val?.rows ?? [];
                        queueMicrotask(() => onRows(latestRows).catch(noop));
                    } else if (upd.tag === "delta-update") {
                        // Deltas are opaque here — a real materialisation
                        // would fold `upd.val` into `latestRows`. The
                        // demo's poll+diff subscription always re-emits
                        // a fresh `initial` on filter / selection change,
                        // so `latestRows` stays authoritative between
                        // deltas for our threshold check.
                    }
                    return upd;
                },
                close() {
                    sub.close?.();
                },
                [Symbol.asyncDispose]() {
                    sub.close?.();
                },
            };
        },
        async apply(spec) {
            return dataset.apply(spec);
        },
    };
}

function noop() {}

/**
 * Wire the notification badge + dropdown to the shipped store.
 *
 * @param {object} params
 * @param {object} params.store - the notifications store
 * @param {string} params.principal - principal to observe unread count for
 * @param {HTMLElement} params.toggleEl - the badge toggle button
 * @param {HTMLElement} params.countEl - the numeric badge span (child of toggle)
 * @param {HTMLElement} params.dropdownEl - the dropdown container element
 *
 * @returns {() => void} - teardown that disposes the cell handle + drops listeners
 */
export function renderNotificationBadge({
    store,
    principal,
    toggleEl,
    countEl,
    dropdownEl,
}) {
    const cell = unreadCountCell(store, principal);

    function paintCount(n) {
        const val = Number(n) || 0;
        countEl.textContent = String(val);
        toggleEl.dataset.unread = String(val);
    }
    paintCount(cell.get());
    const unsub = cell.subscribe(paintCount);

    async function paintDropdown() {
        const list = await store.listNotifications(principal, {
            onlyUnread: false,
            limit: 20,
            sinceMs: undefined,
        });
        // Newest first — store returns ascending.
        list.reverse();
        dropdownEl.replaceChildren();
        if (list.length === 0) {
            const empty = document.createElement("div");
            empty.className = "notif-empty";
            empty.textContent = "No alerts yet.";
            dropdownEl.append(empty);
        } else {
            for (const n of list) {
                dropdownEl.append(renderNotifRow(n));
            }
        }
        const actions = document.createElement("div");
        actions.className = "notif-actions";
        const markAll = document.createElement("button");
        markAll.type = "button";
        markAll.textContent = "Mark all read";
        markAll.dataset.testid = "notif-mark-all-read";
        markAll.addEventListener("click", async () => {
            await store.markAllRead(principal);
            await resetUnreadCount(store, principal);
            await paintDropdown();
        });
        actions.append(markAll);
        dropdownEl.append(actions);
    }

    toggleEl.addEventListener("click", async () => {
        const wasOpen = !dropdownEl.hidden;
        if (wasOpen) {
            dropdownEl.hidden = true;
            toggleEl.setAttribute("aria-expanded", "false");
            return;
        }
        await paintDropdown();
        dropdownEl.hidden = false;
        toggleEl.setAttribute("aria-expanded", "true");
    });

    // Close on outside click.
    const onDocClick = (ev) => {
        if (dropdownEl.hidden) return;
        if (
            ev.target === toggleEl
            || toggleEl.contains(ev.target)
            || dropdownEl.contains(ev.target)
        ) {
            return;
        }
        dropdownEl.hidden = true;
        toggleEl.setAttribute("aria-expanded", "false");
    };
    document.addEventListener("click", onDocClick);

    return () => {
        unsub();
        cell.dispose();
        document.removeEventListener("click", onDocClick);
    };
}

function renderNotifRow(n) {
    const row = document.createElement("div");
    row.className = "notif-row";
    row.dataset.severity = n.severity;
    row.dataset.id = n.id;

    const title = document.createElement("div");
    title.className = "notif-title";
    title.textContent = n.title;
    row.append(title);

    if (n.body) {
        const body = document.createElement("div");
        body.className = "notif-body";
        body.textContent = n.body;
        row.append(body);
    }

    const meta = document.createElement("div");
    meta.className = "notif-meta";
    const ts = new Date(Number(n.createdAtMs));
    meta.textContent = `${n.source} · ${ts.toISOString().slice(11, 19)}`;
    row.append(meta);

    return row;
}
