// Fixed circular layout (spec §4.1, §15).
//
// For N visible vertices the position on the ring is
//
//     angle(i) = 2πi / N - π/2   (start at top, clockwise)
//
// Positions are stable for the lifetime of the visualization. Only
// pixel scale changes on resize; angular slot is derived from
// vertex-declaration order.

export function computeCircularLayout(vertexIds) {
    const n = vertexIds.length;
    if (n === 0) return { byId: new Map(), n: 0 };
    const byId = new Map();
    for (let i = 0; i < n; i++) {
        const theta = (2 * Math.PI * i) / n - Math.PI / 2;
        byId.set(vertexIds[i], { angleIndex: i, theta });
    }
    return { byId, n };
}

/**
 * Convert a vertex's angular slot to canvas pixel coordinates
 * given the stage's dimensions and desired radius fraction.
 */
export function pixelPosition(theta, cx, cy, radius) {
    return {
        x: cx + Math.cos(theta) * radius,
        y: cy + Math.sin(theta) * radius,
    };
}

/**
 * Compute a quadratic-Bézier control point for a signal chord
 * from source to destination. Curving slightly away from the
 * centre keeps reciprocal traffic (u→v and v→u) visually
 * distinguishable — see spec §17.
 *
 * The control point is placed on the perpendicular to the
 * midpoint, offset by a fraction of the chord length toward the
 * circle centre. Sign of offset alternates per direction so
 * opposite-direction chords bow apart.
 */
export function chordControlPoint(src, dst, cx, cy, sign = 1) {
    const mx = (src.x + dst.x) / 2;
    const my = (src.y + dst.y) / 2;
    const dx = dst.x - src.x;
    const dy = dst.y - src.y;
    const len = Math.hypot(dx, dy) || 1;
    // Perpendicular unit vector
    const px = -dy / len;
    const py = dx / len;
    // Curve amount grows with chord length so long chords bow
    // more (visual distinguishability without cluttering short
    // adjacent-neighbor chords).
    const bow = Math.min(len * 0.25, 90);
    return {
        x: mx + px * bow * sign,
        y: my + py * bow * sign,
    };
}

/**
 * Interpolate a point along a quadratic Bézier from `src` through
 * `ctrl` to `dst` at parameter t in [0,1].
 */
export function bezierPoint(src, ctrl, dst, t) {
    const it = 1 - t;
    return {
        x: it * it * src.x + 2 * it * t * ctrl.x + t * t * dst.x,
        y: it * it * src.y + 2 * it * t * ctrl.y + t * t * dst.y,
    };
}
