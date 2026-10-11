// Shared helpers for the new-capability panels (docs/new-capabilities-
// plan-2026-10-04.md).  Each dedicated panel (Matte / Upscale / Clip /
// FaceDetect / FaceMesh / Pose / Caption / Rerank / Translate /
// Summarize) imports the small handful it needs rather than
// re-rolling file-input + canvas-render helpers.

export function inferImageFormat(file) {
    const n = (file.name || '').toLowerCase();
    if (n.endsWith('.png')) return 'png';
    if (n.endsWith('.webp')) return 'webp';
    const t = (file.type || '').toLowerCase();
    if (t.includes('png')) return 'png';
    if (t.includes('webp')) return 'webp';
    return 'jpeg';
}

/// Decode an encoded-image byte buffer and draw it on the given
/// canvas, resizing the canvas to match natural image dims.
export async function drawEncoded(canvas, bytes) {
    const url = URL.createObjectURL(new Blob([bytes]));
    try {
        const img = await new Promise((res, rej) => {
            const el = new Image();
            el.onload = () => res(el);
            el.onerror = rej;
            el.src = url;
        });
        canvas.width = img.naturalWidth;
        canvas.height = img.naturalHeight;
        canvas.getContext('2d').drawImage(img, 0, 0);
    } finally {
        URL.revokeObjectURL(url);
    }
}

/// Draw an RGBA buffer onto a canvas at the given dims.
export function drawRgba(canvas, width, height, rgba) {
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext('2d');
    const img = ctx.createImageData(width, height);
    img.data.set(rgba);
    ctx.putImageData(img, 0, 0);
}

/// Draw an RGB-packed buffer onto a canvas, synthesising alpha=255.
export function drawRgb(canvas, width, height, rgb) {
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext('2d');
    const img = ctx.createImageData(width, height);
    for (let i = 0; i < width * height; i++) {
        img.data[i * 4] = rgb[i * 3];
        img.data[i * 4 + 1] = rgb[i * 3 + 1];
        img.data[i * 4 + 2] = rgb[i * 3 + 2];
        img.data[i * 4 + 3] = 255;
    }
    ctx.putImageData(img, 0, 0);
}

/// Compose a checkerboard pattern behind an RGBA buffer and render.
export function drawRgbaOnCheckerboard(canvas, width, height, rgba, square = 16) {
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext('2d');
    for (let y = 0; y < height; y += square) {
        for (let x = 0; x < width; x += square) {
            const dark = ((x / square | 0) + (y / square | 0)) % 2 === 0;
            ctx.fillStyle = dark ? '#cccccc' : '#f4f4f4';
            ctx.fillRect(x, y, square, square);
        }
    }
    const img = ctx.createImageData(width, height);
    img.data.set(rgba);
    // Blend the RGBA over the checkerboard respecting alpha.
    const scratch = document.createElement('canvas');
    scratch.width = width;
    scratch.height = height;
    scratch.getContext('2d').putImageData(img, 0, 0);
    ctx.drawImage(scratch, 0, 0);
}

/// Draw boxes with optional labels on top of a canvas.  Each box is
/// `{ bbox: [x0, y0, x1, y1], label, score, color }`.
export function drawBoxes(canvas, boxes, { strokeColor = '#2962ff', fontSize = 12 } = {}) {
    const ctx = canvas.getContext('2d');
    ctx.lineWidth = Math.max(2, Math.round(canvas.width / 320));
    ctx.font = `${fontSize}px system-ui, sans-serif`;
    for (const b of boxes) {
        const [x0, y0, x1, y1] = b.bbox;
        ctx.strokeStyle = b.color ?? strokeColor;
        ctx.strokeRect(x0, y0, x1 - x0, y1 - y0);
        if (b.label || b.score != null) {
            const text = `${b.label ?? ''}${b.score != null ? ` ${(b.score * 100).toFixed(1)}%` : ''}`;
            const padding = 2;
            const metrics = ctx.measureText(text);
            ctx.fillStyle = b.color ?? strokeColor;
            ctx.fillRect(x0, Math.max(0, y0 - fontSize - 2), metrics.width + padding * 2, fontSize + 2);
            ctx.fillStyle = '#fff';
            ctx.fillText(text, x0 + padding, Math.max(fontSize, y0 - 2));
        }
    }
}

/// Draw per-landmark dots.
export function drawLandmarks(canvas, points, { radius = 2, color = '#ff5722' } = {}) {
    const ctx = canvas.getContext('2d');
    ctx.fillStyle = color;
    for (const p of points) {
        ctx.beginPath();
        ctx.arc(p.x, p.y, radius, 0, Math.PI * 2);
        ctx.fill();
    }
}

/// Draw bone connections between landmark pairs (COCO 17-point skeleton).
export const COCO_SKELETON = [
    [0, 1], [0, 2], [1, 3], [2, 4],
    [5, 7], [7, 9], [6, 8], [8, 10],
    [5, 6], [5, 11], [6, 12], [11, 12],
    [11, 13], [13, 15], [12, 14], [14, 16],
];
export function drawSkeleton(canvas, points, pairs, { strokeStyle = '#2962ff', lineWidth = 3 } = {}) {
    const ctx = canvas.getContext('2d');
    ctx.strokeStyle = strokeStyle;
    ctx.lineWidth = lineWidth;
    for (const [a, b] of pairs) {
        if (!points[a] || !points[b]) continue;
        ctx.beginPath();
        ctx.moveTo(points[a].x, points[a].y);
        ctx.lineTo(points[b].x, points[b].y);
        ctx.stroke();
    }
}
