// Minimal mono/multichannel WAV PCM16 encoder.
//
// This is the last piece of "AI glue" JavaScript in the browser app — the
// component returns raw f32 samples per tegmentum:ai/speech.audio, and the
// browser needs a WAV blob for <audio src>. Everything AI-shaped
// (tokenization, phonemization, model inference, sample generation) lives
// inside the Wasm component behind synthesize().
//
// Matches the Rust encoder at crates/inflect-component-host/src/wav.rs
// byte-for-byte, which in turn matches inference-nodejs/run.js's
// encodeWavPcm16. Not pulled from an npm package for the same reason the
// Rust version doesn't depend on `hound`: the Milestone 1 baseline MD5s
// were produced by that exact writer.

/**
 * Encode PCM samples as a 16-bit WAV file.
 *
 * @param {Float32Array} samples  Interleaved f32 samples in [-1, 1]. For
 *   multi-channel audio the layout is [ch0_f0, ch1_f0, ch0_f1, ...], the
 *   convention documented in wit/speech.wit's `audio` record.
 * @param {number} sampleRate  Output sample rate in Hz.
 * @param {number} [channels=1]  Channel count.
 * @returns {Uint8Array}  A complete WAV file.
 */
export function pcmToWav(samples, sampleRate, channels = 1) {
  const bytesPerSample = 2;
  const dataSize = samples.length * bytesPerSample;
  const buffer = new ArrayBuffer(44 + dataSize);
  const view = new DataView(buffer);

  const writeString = (offset, str) => {
    for (let i = 0; i < str.length; i++) view.setUint8(offset + i, str.charCodeAt(i));
  };

  const byteRate = sampleRate * channels * bytesPerSample;
  const blockAlign = channels * bytesPerSample;

  writeString(0, 'RIFF');
  view.setUint32(4, 36 + dataSize, true);
  writeString(8, 'WAVE');
  writeString(12, 'fmt ');
  view.setUint32(16, 16, true);            // PCM fmt chunk size
  view.setUint16(20, 1, true);             // PCM format
  view.setUint16(22, channels, true);
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, byteRate, true);
  view.setUint16(32, blockAlign, true);
  view.setUint16(34, 16, true);            // bits per sample
  writeString(36, 'data');
  view.setUint32(40, dataSize, true);

  // Node CLI's rounding: negative -> * 32768, non-negative -> * 32767, both
  // via Math.round (half-away-from-zero for positives). Match that exactly.
  for (let i = 0; i < samples.length; i++) {
    let s = samples[i];
    if (s > 1) s = 1;
    else if (s < -1) s = -1;
    const int16 = s < 0 ? Math.round(s * 32768) : Math.round(s * 32767);
    view.setInt16(44 + i * bytesPerSample, int16, true);
  }

  return new Uint8Array(buffer);
}
