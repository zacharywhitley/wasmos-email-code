// Per-chunk audio touch-ups from inference-nodejs/run.js:89-106 and
// frontend/src/inflect.utils.js:57-74. `edge_fade` hides the click at
// chunk splices, `boundary_pause_seconds` picks the silence between
// adjacent chunks based on how the previous one ended.

/// Applies a linear fade-in and fade-out of `milliseconds` at each edge.
/// Mutates in place; matches the JS impl exactly (same frame count, same
/// ramp values).
///
/// When the ramp would be exactly one frame (`frames == 1`), no fade is
/// applied — the single frame is scaled by 1.0. This matches the JS
/// `frames === 1 ? 1.0 : i / (frames - 1)` guard.
pub fn edge_fade(waveform: &mut [f32], sample_rate: u32, milliseconds: f32) {
    let ideal = ((sample_rate as f32 * milliseconds) / 1000.0).round() as usize;
    let max_from_len = waveform.len() / 2;
    let frames = ideal.min(max_from_len);
    if frames == 0 {
        return;
    }
    let last = waveform.len() - 1;
    for i in 0..frames {
        let ramp = if frames == 1 { 1.0 } else { i as f32 / (frames - 1) as f32 };
        waveform[i] *= ramp;
        waveform[last - i] *= ramp;
    }
}

/// Silence to insert after a chunk that ended with `last_char`. Values
/// pulled verbatim from the JS table so the same input produces the same
/// pacing.
pub fn boundary_pause_seconds(last_char: char) -> f32 {
    match last_char {
        '?' => 0.28,
        '!' => 0.24,
        '.' => 0.22,
        ';' => 0.16,
        ':' => 0.13,
        ',' => 0.09,
        _ => 0.08,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_fade_no_frames_when_ramp_rounds_to_one() {
        // sr=200, ms=5 → ideal = round(1.0) = 1 frame. Single-frame path
        // uses ramp=1.0, so the waveform is unchanged.
        let mut wave = [1.0f32; 10];
        edge_fade(&mut wave, 200, 5.0);
        assert_eq!(wave, [1.0f32; 10]);
    }

    #[test]
    fn edge_fade_five_frame_ramp_matches_node_reference() {
        // sr=1000, ms=5 → 5 frames. Golden from scratchpad/dump-golden.js.
        let mut wave = [1.0f32; 10];
        edge_fade(&mut wave, 1000, 5.0);
        assert_eq!(
            wave,
            [0.0, 0.25, 0.5, 0.75, 1.0, 1.0, 0.75, 0.5, 0.25, 0.0]
        );
    }

    #[test]
    fn edge_fade_caps_frames_at_half_length() {
        // sr=10000, ms=5 → ideal=50 frames but waveform is only 10 long,
        // so frames = min(50, 5) = 5.
        let mut wave = [1.0f32; 10];
        edge_fade(&mut wave, 10000, 5.0);
        assert_eq!(
            wave,
            [0.0, 0.25, 0.5, 0.75, 1.0, 1.0, 0.75, 0.5, 0.25, 0.0]
        );
    }

    #[test]
    fn boundary_pause_matches_node_table() {
        assert_eq!(boundary_pause_seconds('?'), 0.28);
        assert_eq!(boundary_pause_seconds('!'), 0.24);
        assert_eq!(boundary_pause_seconds('.'), 0.22);
        assert_eq!(boundary_pause_seconds(';'), 0.16);
        assert_eq!(boundary_pause_seconds(':'), 0.13);
        assert_eq!(boundary_pause_seconds(','), 0.09);
        assert_eq!(boundary_pause_seconds('x'), 0.08);
        assert_eq!(boundary_pause_seconds(' '), 0.08);
    }
}
