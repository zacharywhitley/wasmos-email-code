// Minimal mono 16-bit PCM WAV encoder. Byte-for-byte match with
// inference-nodejs/run.js:216-241 (encodeWavPcm16). Originally
// copied verbatim from the retired `inflect-component-wasmos-host`
// so the wasmos-linked path emitted byte-identical WAV bytes and
// MD5s to the pre-wasmos regression control it stood beside; that
// pairing property was locked in before that sibling was retired
// in the Q3 dep-discipline revisit. The baseline MD5s in
// docs/milestone-1-baseline.md were produced by exactly this writer.

use std::io::Write;

/// Encodes `samples` (mono, `sample_rate` Hz, f32 in [-1, 1]) as a WAV
/// PCM16 file. Samples outside the range are clamped. Matches the Node
/// CLI's rounding: negative samples multiply by 32768, non-negative by
/// 32767.
pub fn encode_wav_pcm16(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let bytes_per_sample = 2u32;
    let data_size = samples.len() as u32 * bytes_per_sample;
    let mut buf = Vec::with_capacity(44 + data_size as usize);

    // RIFF header
    buf.write_all(b"RIFF").unwrap();
    buf.write_all(&(36 + data_size).to_le_bytes()).unwrap();
    buf.write_all(b"WAVE").unwrap();

    // fmt sub-chunk
    buf.write_all(b"fmt ").unwrap();
    buf.write_all(&16u32.to_le_bytes()).unwrap();      // fmt chunk size
    buf.write_all(&1u16.to_le_bytes()).unwrap();       // PCM format
    buf.write_all(&1u16.to_le_bytes()).unwrap();       // mono
    buf.write_all(&sample_rate.to_le_bytes()).unwrap();
    buf.write_all(&(sample_rate * bytes_per_sample).to_le_bytes()).unwrap();
    buf.write_all(&(bytes_per_sample as u16).to_le_bytes()).unwrap();
    buf.write_all(&16u16.to_le_bytes()).unwrap();      // bits per sample

    // data sub-chunk
    buf.write_all(b"data").unwrap();
    buf.write_all(&data_size.to_le_bytes()).unwrap();

    for &sample in samples {
        let clamped = sample.clamp(-1.0, 1.0);
        // JS behavior: negative -> * 32768, non-negative -> * 32767, then
        // Math.round. Ties on those exact multiplies are astronomically
        // rare on floats produced by the model; using `.round()` matches
        // Node's rounding for the values we care about.
        let s = if clamped < 0.0 {
            (clamped * 32768.0).round() as i32
        } else {
            (clamped * 32767.0).round() as i32
        };
        let s = s.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        buf.write_all(&s.to_le_bytes()).unwrap();
    }

    buf
}
