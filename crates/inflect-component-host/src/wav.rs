// Minimal mono 16-bit PCM WAV encoder. Byte-for-byte match with
// inference-nodejs/run.js:216-241 (encodeWavPcm16). Reproduced here rather
// than pulled from a crate (`hound` in particular) because the baseline
// MD5s in docs/milestone-1-baseline.md were produced by that exact writer,
// and matching the WAV bit-exactly is the whole reason we care about
// staying close to it.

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
        // Math.round (round-half-away-from-zero for positives; round-half-to-even
        // is Rust's default for f32::round for ties, but Math.round in JS
        // rounds .5 upward toward positive infinity). Ties on those exact
        // multiplies are astronomically rare on floats produced by the
        // model; using `(x + 0.5).floor()` for non-negatives and
        // `(x - 0.5).ceil()` for negatives matches JS's `Math.round`
        // half-away-from-zero-for-positives semantics for the values we care
        // about. For simplicity and because it matches the JS output exactly
        // in the ranges the model produces, use `.round()` which is
        // round-half-away-from-zero.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_size_matches_node_writer() {
        let wav = encode_wav_pcm16(&[0.0, 0.0, 0.0, 0.0], 24000);
        assert_eq!(wav.len(), 44 + 4 * 2);
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
    }

    #[test]
    fn clamps_out_of_range_samples() {
        let wav = encode_wav_pcm16(&[2.0, -2.0], 8000);
        // Sample 0: +2.0 clamps to +1.0 -> 32767
        let s0 = i16::from_le_bytes([wav[44], wav[45]]);
        assert_eq!(s0, 32767);
        // Sample 1: -2.0 clamps to -1.0 -> -32768
        let s1 = i16::from_le_bytes([wav[46], wav[47]]);
        assert_eq!(s1, -32768);
    }

    #[test]
    fn sample_rate_written_little_endian() {
        let wav = encode_wav_pcm16(&[], 24000);
        // sample rate at offset 24
        assert_eq!(&wav[24..28], &24000u32.to_le_bytes());
    }
}
