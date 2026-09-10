// Playback controller (spec §14.3).
//
// Owns the playback cursor and its interaction with wall-clock
// time. Emits nothing itself; the renderer polls the cursor every
// frame.
//
// Playback speed is a multiplier applied to trace-time ↔ wall-time.
// speed=1 means one wall-clock second advances one trace second.

export class PlaybackController {
    /**
     * @param {number} totalDurationNs
     */
    constructor(totalDurationNs) {
        this.totalDurationNs = totalDurationNs;
        this._cursorNs = 0;
        this._playing = false;
        this._speed = 1.0;
        this._wallClockAtLastTick = null;
    }

    get cursorNs() {
        return this._cursorNs;
    }
    get isPlaying() {
        return this._playing;
    }
    get speed() {
        return this._speed;
    }

    setSpeed(s) {
        this._speed = Math.max(0.001, Number(s) || 1);
    }

    play() {
        if (this._playing) return;
        this._playing = true;
        this._wallClockAtLastTick = performance.now();
    }

    pause() {
        this._playing = false;
        this._wallClockAtLastTick = null;
    }

    toggle() {
        if (this._playing) this.pause();
        else this.play();
    }

    restart() {
        this._cursorNs = 0;
        if (this._playing) this._wallClockAtLastTick = performance.now();
    }

    /**
     * Advance the cursor by one small step. Useful for keyboard
     * stepping (spec §14.3 "step"). One step = 40 ms of trace time
     * — chosen so an average node-pulse spans several steps.
     */
    step(direction = 1) {
        const dtNs = 40 * 1_000_000 * direction;
        this._cursorNs = Math.max(
            0,
            Math.min(this.totalDurationNs, this._cursorNs + dtNs),
        );
    }

    seekTo(ns) {
        this._cursorNs = Math.max(0, Math.min(this.totalDurationNs, ns));
    }

    /**
     * Called by the render loop. Advances the cursor by
     * `wallClockDeltaMs * 1e6 * speed`, clamped to
     * `[0, totalDurationNs]`. Auto-pauses when the end is
     * reached so the animation doesn't loop unintentionally.
     */
    tick(nowMs) {
        if (!this._playing) return;
        if (this._wallClockAtLastTick == null) {
            this._wallClockAtLastTick = nowMs;
            return;
        }
        const dtMs = Math.max(0, nowMs - this._wallClockAtLastTick);
        this._wallClockAtLastTick = nowMs;
        const dtNs = dtMs * 1_000_000 * this._speed;
        this._cursorNs = Math.min(this.totalDurationNs, this._cursorNs + dtNs);
        if (this._cursorNs >= this.totalDurationNs) {
            this.pause();
        }
    }
}
