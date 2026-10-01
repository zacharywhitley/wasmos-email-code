// Vela adapter for the neat-viz capsule.
//
// The component (wasmos-neat-viz-component) runs a real NEAT Snake
// population inside wasm. On every `tick` command it serializes a
// GenerationSnapshot into one `SetText` patch targeting a single
// hidden text node (`neat-viz:snapshot:text`). The DomPatcher
// applies that patch for us; this script intercepts the resulting
// text content, parses it as JSON, and renders the network SVG +
// Snake canvas + fitness chart using the same code the SSE-driven
// `~/git/neat/crates/neat-viz` has shipped since Phase 0.

import { init } from "@wasmos/sdk";
import { DomPatcher } from "@wasmos/dom-patcher";
import { startPump } from "@wasmos/elena";

const RUNTIME_GUEST_URL = "/runtime-guest.wasm";
const COMPONENT_IDENT = "neat-viz";

const NS = "http://www.w3.org/2000/svg";
const netSvg = document.getElementById("network-svg");
const chartSvg = document.getElementById("chart-svg");
const snakeCanvas = document.getElementById("snake-canvas");
const snakeOverlay = document.getElementById("snake-overlay");
const snakePanel = document.getElementById("snake-panel");
const genEl = document.getElementById("gen");
const bestEl = document.getElementById("best");
const meanEl = document.getElementById("mean");
const speciesEl = document.getElementById("species");
const stateEl = document.getElementById("state");

const history = [];
let maxSeenBest = -Infinity;
let bestScoreEver = 0;
let currentPlayback = null;
let playbackSpeed = 1.0;
let playbackPaused = false;

function svgEl(name, attrs) {
    const e = document.createElementNS(NS, name);
    for (const [k, v] of Object.entries(attrs || {})) e.setAttribute(k, v);
    return e;
}

function render(snapshot) {
    genEl.textContent = snapshot.generation;
    bestEl.textContent = snapshot.best_fitness.toFixed(4);
    meanEl.textContent = snapshot.mean_fitness.toFixed(4);
    speciesEl.textContent = snapshot.species_count;
    if (snapshot.solved) {
        stateEl.textContent = "solved";
        stateEl.classList.add("solved");
    } else {
        stateEl.textContent = "evolving…";
        stateEl.classList.remove("solved");
    }

    const g = snapshot.best;
    document.getElementById("net-badge").textContent =
        `${g.nodes.length} nodes · ${g.connections.filter((c) => c.enabled).length}/${g.connections.length} edges`;
    document.getElementById("s-nodes").textContent = g.nodes.length;
    document.getElementById("s-connections").textContent = g.connections.length;
    document.getElementById("s-enabled").textContent = g.connections.filter((c) => c.enabled).length;
    document.getElementById("s-disabled").textContent = g.connections.filter((c) => !c.enabled).length;
    document.getElementById("s-pop").textContent = snapshot.population_size;

    history.push({ gen: snapshot.generation, best: snapshot.best_fitness, mean: snapshot.mean_fitness });
    if (history.length > 512) history.shift();
    maxSeenBest = Math.max(maxSeenBest, snapshot.best_fitness);
    drawChart();
    drawNetwork(g);

    if (snapshot.snake) {
        snakePanel.style.display = "";
        startPlayback(snapshot.snake);
        bestScoreEver = Math.max(bestScoreEver, snapshot.snake.best_score);
        document.getElementById("s-best-score").textContent =
            `${snapshot.snake.best_score} (max seen ${bestScoreEver})`;
    } else {
        snakePanel.style.display = "none";
        document.getElementById("s-best-score").textContent = "n/a";
    }
}

function drawChart() {
    const w = 320, h = 220, pad = 18;
    chartSvg.innerHTML = "";
    if (history.length < 2) return;
    const minGen = history[0].gen;
    const maxGen = history[history.length - 1].gen;
    const maxFit = Math.max(1e-9, maxSeenBest);
    const xOf = (gen) => pad + ((gen - minGen) / Math.max(1, maxGen - minGen)) * (w - 2 * pad);
    const yOf = (fit) => h - pad - (fit / maxFit) * (h - 2 * pad);
    for (let i = 0; i <= 4; i++) {
        const y = pad + ((h - 2 * pad) * i) / 4;
        chartSvg.appendChild(svgEl("line", { x1: pad, x2: w - pad, y1: y, y2: y, stroke: "var(--grid)", "stroke-width": 1 }));
    }
    const meanPath = history
        .map((p, i) => `${i === 0 ? "M" : "L"}${xOf(p.gen).toFixed(2)},${yOf(p.mean).toFixed(2)}`)
        .join(" ");
    chartSvg.appendChild(svgEl("path", { d: meanPath, fill: "none", stroke: "var(--fg-dim)", "stroke-width": 1 }));
    const bestPath = history
        .map((p, i) => `${i === 0 ? "M" : "L"}${xOf(p.gen).toFixed(2)},${yOf(p.best).toFixed(2)}`)
        .join(" ");
    chartSvg.appendChild(svgEl("path", { d: bestPath, fill: "none", stroke: "var(--accent-strong)", "stroke-width": 2 }));
    const maxLabel = svgEl("text", { x: pad, y: pad - 4, fill: "var(--fg-dim)", "font-size": 10 });
    maxLabel.textContent = maxFit.toFixed(2);
    chartSvg.appendChild(maxLabel);
    const zeroLabel = svgEl("text", { x: pad, y: h - 4, fill: "var(--fg-dim)", "font-size": 10 });
    zeroLabel.textContent = "0";
    chartSvg.appendChild(zeroLabel);
    const genLabel = svgEl("text", { x: w - pad, y: h - 4, fill: "var(--fg-dim)", "font-size": 10, "text-anchor": "end" });
    genLabel.textContent = "gen " + maxGen;
    chartSvg.appendChild(genLabel);
}

function drawNetwork(g) {
    netSvg.innerHTML = "";
    const w = 800, h = 600, pad = 40;
    const enabled = g.connections.filter((c) => c.enabled);
    const preds = new Map(g.nodes.map((n) => [n.id, []]));
    for (const c of enabled) preds.get(c.target).push(c.source);
    const inputs = g.nodes.filter((n) => n.kind === "Input" || n.kind === "Bias").map((n) => n.id);
    const outputs = g.nodes.filter((n) => n.kind === "Output").map((n) => n.id);
    const layer = new Map();
    for (const id of inputs) layer.set(id, 0);
    let changed = true;
    while (changed) {
        changed = false;
        for (const n of g.nodes) {
            if (n.kind === "Input" || n.kind === "Bias") continue;
            const ps = preds.get(n.id);
            if (!ps.length) continue;
            if (!ps.every((p) => layer.has(p))) continue;
            const lv = 1 + Math.max(...ps.map((p) => layer.get(p)));
            if (layer.get(n.id) !== lv) {
                layer.set(n.id, lv);
                changed = true;
            }
        }
    }
    for (const n of g.nodes) if (!layer.has(n.id)) layer.set(n.id, 1);
    const maxL = Math.max(1, ...[...layer.values()]);
    for (const id of outputs) layer.set(id, maxL + 1);
    const finalMaxL = Math.max(...layer.values());
    const byLayer = new Map();
    for (const n of g.nodes) {
        const l = layer.get(n.id);
        if (!byLayer.has(l)) byLayer.set(l, []);
        byLayer.get(l).push(n);
    }
    for (const arr of byLayer.values()) arr.sort((a, b) => a.id - b.id);
    const pos = new Map();
    for (const [l, arr] of byLayer) {
        const x = pad + (l / Math.max(1, finalMaxL)) * (w - 2 * pad);
        const step = (h - 2 * pad) / Math.max(1, arr.length);
        for (let i = 0; i < arr.length; i++) {
            const y = pad + step * (i + 0.5);
            pos.set(arr[i].id, { x, y });
        }
    }
    const maxAbs = Math.max(1e-6, ...g.connections.map((c) => Math.abs(c.weight)));
    for (const c of g.connections) {
        if (!c.enabled) continue;
        const s = pos.get(c.source), t = pos.get(c.target);
        if (!s || !t) continue;
        const width = 0.5 + 2.5 * (Math.abs(c.weight) / maxAbs);
        const color = c.weight >= 0 ? "var(--pos)" : "var(--neg)";
        const sl = layer.get(c.source), tl = layer.get(c.target);
        if (tl <= sl) {
            const mx = (s.x + t.x) / 2;
            const dy = 40 * (tl === sl ? 1 : -1);
            const d = `M${s.x},${s.y} Q${mx},${(s.y + t.y) / 2 + dy} ${t.x},${t.y}`;
            netSvg.appendChild(
                svgEl("path", { d, fill: "none", stroke: color, "stroke-width": width, opacity: 0.7, "stroke-dasharray": "4 3" }),
            );
        } else {
            netSvg.appendChild(
                svgEl("line", { x1: s.x, y1: s.y, x2: t.x, y2: t.y, stroke: color, "stroke-width": width, opacity: 0.75 }),
            );
        }
    }
    for (const n of g.nodes) {
        const p = pos.get(n.id);
        const color =
            n.kind === "Input" ? "var(--input)"
                : n.kind === "Output" ? "var(--output)"
                : n.kind === "Bias" ? "var(--bias)"
                : "var(--hidden)";
        netSvg.appendChild(
            svgEl("circle", { cx: p.x, cy: p.y, r: 10, fill: color, stroke: "#00000055", "stroke-width": 1 }),
        );
        const t = svgEl("text", { x: p.x, y: p.y + 3, "text-anchor": "middle", "font-size": 10, fill: "#0e1116", "font-weight": 600 });
        t.textContent = n.id;
        netSvg.appendChild(t);
    }
}

function drawSnakeFrame(snake, frame) {
    const ctx = snakeCanvas.getContext("2d");
    const w = snakeCanvas.width, h = snakeCanvas.height;
    const cw = w / snake.width, ch = h / snake.height;
    ctx.fillStyle = getComputedStyle(document.documentElement).getPropertyValue("--grid-bg") || "#0b0e13";
    ctx.fillRect(0, 0, w, h);
    ctx.strokeStyle = "rgba(255,255,255,0.05)";
    ctx.lineWidth = 1;
    for (let i = 1; i < snake.width; i++) {
        ctx.beginPath(); ctx.moveTo(i * cw, 0); ctx.lineTo(i * cw, h); ctx.stroke();
    }
    for (let j = 1; j < snake.height; j++) {
        ctx.beginPath(); ctx.moveTo(0, j * ch); ctx.lineTo(w, j * ch); ctx.stroke();
    }
    const [fx, fy] = frame.food;
    ctx.fillStyle = getComputedStyle(document.documentElement).getPropertyValue("--snake-food") || "#f43f5e";
    ctx.beginPath();
    ctx.arc(fx * cw + cw / 2, fy * ch + ch / 2, Math.min(cw, ch) * 0.4, 0, Math.PI * 2);
    ctx.fill();
    const body = frame.body;
    for (let i = body.length - 1; i >= 0; i--) {
        const [x, y] = body[i];
        ctx.fillStyle =
            i === 0
                ? getComputedStyle(document.documentElement).getPropertyValue("--snake-head") || "#4ade80"
                : getComputedStyle(document.documentElement).getPropertyValue("--snake-body") || "#22c55e";
        const inset = 2;
        ctx.fillRect(x * cw + inset, y * ch + inset, cw - 2 * inset, ch - 2 * inset);
    }
    if (!frame.alive) {
        ctx.fillStyle = "#000000aa";
        ctx.fillRect(0, 0, w, h);
        ctx.fillStyle = "#f87171";
        ctx.font = "bold 28px system-ui, sans-serif";
        ctx.textAlign = "center";
        ctx.fillText("game over", w / 2, h / 2);
    }
}

function startPlayback(snake) {
    if (currentPlayback && currentPlayback.timer) clearInterval(currentPlayback.timer);
    snakeCanvas.width = snake.width * 40;
    snakeCanvas.height = snake.height * 40;
    document.getElementById("snake-badge").textContent =
        `${snake.width}×${snake.height} · score ${snake.best_score}`;
    currentPlayback = { snake, frames: snake.frames, i: 0, timer: null };
    drawSnakeFrame(snake, snake.frames[0] || { body: [], food: [0, 0], score: 0, alive: false });
    snakeOverlay.textContent =
        `frame 0 / ${snake.frames.length} · score ${snake.frames[0]?.score ?? 0}`;
    restartPlaybackTimer();
}

function restartPlaybackTimer() {
    if (!currentPlayback) return;
    if (currentPlayback.timer) {
        clearInterval(currentPlayback.timer);
        currentPlayback.timer = null;
    }
    const totalMs = 4500;
    const baseMs = Math.max(30, Math.min(120, Math.floor(totalMs / Math.max(1, currentPlayback.frames.length))));
    const stepMs = Math.max(15, Math.floor(baseMs / playbackSpeed));
    currentPlayback.timer = setInterval(() => {
        if (!currentPlayback || playbackPaused) return;
        currentPlayback.i += 1;
        if (currentPlayback.i >= currentPlayback.frames.length) {
            clearInterval(currentPlayback.timer);
            currentPlayback.timer = null;
            return;
        }
        const f = currentPlayback.frames[currentPlayback.i];
        drawSnakeFrame(currentPlayback.snake, f);
        snakeOverlay.textContent =
            `frame ${currentPlayback.i} / ${currentPlayback.frames.length} · score ${f.score}`;
    }, stepMs);
}

// Playback controls (purely client-side; they do not touch the
// evolution loop).
document.getElementById("btn-pause")?.addEventListener("click", () => {
    playbackPaused = !playbackPaused;
    document.getElementById("btn-pause").textContent = playbackPaused ? "▶ resume" : "⏸ pause";
});
document.getElementById("btn-step")?.addEventListener("click", () => {
    if (!currentPlayback) return;
    if (currentPlayback.i + 1 < currentPlayback.frames.length) {
        currentPlayback.i += 1;
        const f = currentPlayback.frames[currentPlayback.i];
        drawSnakeFrame(currentPlayback.snake, f);
        snakeOverlay.textContent =
            `frame ${currentPlayback.i} / ${currentPlayback.frames.length} · score ${f.score}`;
    }
});
document.getElementById("btn-slower")?.addEventListener("click", () => {
    playbackSpeed = Math.max(0.25, playbackSpeed * 0.5);
    restartPlaybackTimer();
});
document.getElementById("btn-faster")?.addEventListener("click", () => {
    playbackSpeed = Math.min(8.0, playbackSpeed * 2.0);
    restartPlaybackTimer();
});

// ---- Vela boot + patch bridge ----

async function boot() {
    stateEl.textContent = "fetching runtime-guest…";
    const runtimeGuestBytes = new Uint8Array(
        await (await fetch(RUNTIME_GUEST_URL)).arrayBuffer(),
    );
    stateEl.textContent = "booting runtime…";
    const handle = await init({
        runtimeGuestBytes,
        componentFetcher: async () => {
            const res = await fetch("/components/neat-viz.component.wasm");
            if (!res.ok) {
                throw new Error(`neat-viz fetch failed: ${res.status} ${res.statusText}`);
            }
            return new Uint8Array(await res.arrayBuffer());
        },
    });

    stateEl.textContent = "mounting view…";
    const session = await handle.mountView({
        component: COMPONENT_IDENT,
        projection: "neat-viz",
        parameters: [],
        continuation: undefined,
    });

    const velaRoot = document.getElementById("vela-root");
    const snapshot0 = await session.snapshot();
    const patcher = DomPatcher.mount(velaRoot, snapshot0);

    // Render the initial snapshot (from the hidden snapshot:text
    // node the component mounted into vela-root).
    tryRenderFromDom();

    stateEl.textContent = "evolving…";

    // Patch pump — on each applyPatch, pull the current snapshot
    // JSON out of the DOM, parse, and re-render.
    const pumpAbort = new AbortController();
    const originalApply = patcher.applyPatch.bind(patcher);
    patcher.applyPatch = (patch) => {
        const result = originalApply(patch);
        patcher.flush();
        if (result.ok) tryRenderFromDom();
        return result;
    };
    void startPump(
        session,
        patcher,
        pumpAbort.signal,
        (result) => (stateEl.textContent = `patch rejected: ${result.kind}`),
        (err) => (stateEl.textContent = `patch pump error: ${err?.message ?? String(err)}`),
    );

    // ---- Evolution controls (dispatch 'tick' commands at the
    // component).
    async function dispatchTick() {
        try {
            const result = await session.command({
                view: session.viewId,
                name: "tick",
                target: undefined,
                payload: [],
                expectedVersion: undefined,
                idempotencyKey: crypto.randomUUID(),
            });
            if (result.tag !== "accepted") {
                stateEl.textContent = `tick ${result.tag}`;
            }
        } catch (err) {
            stateEl.textContent = `dispatch error: ${err?.message ?? String(err)}`;
        }
    }
    document.getElementById("btn-evo-tick")?.addEventListener("click", () => {
        void dispatchTick();
    });
    let autotickTimer = null;
    document.getElementById("btn-evo-autotick")?.addEventListener("click", () => {
        const btn = document.getElementById("btn-evo-autotick");
        if (autotickTimer === null) {
            autotickTimer = setInterval(() => void dispatchTick(), 500);
            btn.textContent = "⏸ auto";
        } else {
            clearInterval(autotickTimer);
            autotickTimer = null;
            btn.textContent = "▶▶ auto";
        }
    });

    window.__wasmos = Object.freeze({
        viewId: session.viewId,
        tick: dispatchTick,
        ready: true,
        handle,
    });
    document.documentElement.setAttribute("data-wasmos-ready", "");
}

function tryRenderFromDom() {
    const slot = document.querySelector('[data-wasmos-node="neat-viz:snapshot"]');
    const raw = slot?.textContent ?? "";
    if (!raw) return;
    try {
        const snap = JSON.parse(raw);
        render(snap);
    } catch (err) {
        console.error("[neat-viz] bad snapshot JSON:", err);
    }
}

boot().catch((err) => {
    console.error("[neat-viz] boot failed:", err);
    stateEl.textContent = `boot failed: ${err?.message ?? String(err)}`;
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err?.message ?? String(err),
    );
});
