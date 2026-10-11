// Shared webcam-loop helper for Detect / Segment / Depth live modes.
//
//   const session = startWebcamLoop({
//       video,                 // <video> element (hidden ok)
//       onFrame: async (bytes, fmt) => { ... },
//       intervalMs: 200,       // ~5 fps on CPU-EP conv models
//       format: 'jpeg',        // 'jpeg' | 'png'; jpeg is smaller
//       quality: 0.85,         // for jpeg
//       constraints: { width: 640, height: 480 },
//   });
//   // ...
//   session.stop();  // releases tracks, exits the loop
//
// The loop awaits the previous frame's onFrame before capturing the
// next — adaptive rate-limiting to model latency.  If onFrame takes
// longer than intervalMs the capture rate drops; faster models get
// closer to intervalMs.

export function startWebcamLoop({
    video,
    onFrame,
    intervalMs = 200,
    format = 'jpeg',
    quality = 0.85,
    constraints = { width: { ideal: 640 }, height: { ideal: 480 } },
}) {
    let stopped = false;
    let stream = null;
    const mime = format === 'png' ? 'image/png' : 'image/jpeg';

    const sessionPromise = (async () => {
        try {
            stream = await navigator.mediaDevices.getUserMedia({ video: constraints });
            if (stopped) {
                stream.getTracks().forEach((t) => t.stop());
                return;
            }
            video.srcObject = stream;
            await video.play();
            while (!stopped) {
                const w = video.videoWidth || 0;
                const h = video.videoHeight || 0;
                if (!w || !h) {
                    await new Promise((r) => setTimeout(r, 50));
                    continue;
                }
                try {
                    const canvas = new OffscreenCanvas(w, h);
                    canvas.getContext('2d').drawImage(video, 0, 0);
                    const blob = await canvas.convertToBlob(
                        format === 'jpeg' ? { type: mime, quality } : { type: mime },
                    );
                    const bytes = new Uint8Array(await blob.arrayBuffer());
                    await onFrame(bytes, format);
                } catch (err) {
                    // eslint-disable-next-line no-console
                    console.warn('[webcam] frame error', err);
                }
                if (!stopped) {
                    await new Promise((r) => setTimeout(r, intervalMs));
                }
            }
        } finally {
            try { stream?.getTracks().forEach((t) => t.stop()); } catch { /* no-op */ }
            if (video) video.srcObject = null;
        }
    })();

    return {
        stop() {
            stopped = true;
        },
        waitUntilEnded() {
            return sessionPromise;
        },
    };
}
