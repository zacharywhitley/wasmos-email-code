// Seeded RNG for the noise the model needs between the encoder and decoder
// graphs (see docs/milestone-2-decomposition.md §1). mulberry32 + Box-Muller,
// bit-for-bit identical to the JS `randnFloat32Array` in
// inference-nodejs/run.js:31-54 and frontend/src/inflect.utils.js:9-32.
//
// The exact algorithm is load-bearing: the seed control on the semantic API
// (wit/speech.wit synthesis-options.seed) is only reproducible if the RNG
// on both sides of a port produces the same numeric sequence.

/// mulberry32 state. Iterates by mutating `a` in place; each `next()` call
/// yields a f64 uniform on [0, 1).
struct Mulberry32 {
    a: u32,
}

impl Mulberry32 {
    fn new(seed: u32) -> Self {
        Self { a: seed }
    }

    fn next(&mut self) -> f64 {
        // JavaScript's `| 0` and `+ 0x6d2b79f5 | 0` semantics are all
        // 32-bit wrapping integer arithmetic. Rust's u32 wrapping ops do
        // exactly that.
        self.a = self.a.wrapping_add(0x6d2b79f5);
        let mut t = (self.a ^ (self.a >> 15)).wrapping_mul(1 | self.a);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        ((t ^ (t >> 14)) as f64) / 4294967296.0
    }
}

/// Draws `len` samples from N(0, 1) using Box-Muller on top of mulberry32.
/// Odd `len` drops the extra sin() sample; that matches the JS.
pub fn randn_f32_array(seed: u32, len: usize) -> Vec<f32> {
    let mut rng = Mulberry32::new(seed);
    let mut out = vec![0.0f32; len];
    let mut i = 0;
    while i < len {
        let mut u1 = rng.next();
        if u1 < 1e-12 {
            u1 = 1e-12;
        }
        let u2 = rng.next();
        let radius = (-2.0 * u1.ln()).sqrt();
        out[i] = (radius * (2.0 * core::f64::consts::PI * u2).cos()) as f32;
        if i + 1 < len {
            out[i + 1] = (radius * (2.0 * core::f64::consts::PI * u2).sin()) as f32;
        }
        i += 2;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // Golden vectors captured from the Node CLI's identical mulberry32 +
    // Box-Muller. See scratchpad/dump-golden.js. Bit-exact match is the
    // guarantee here — any drift breaks reproducibility across ports.
    const GOLDEN: &[(u32, [u32; 8])] = &[
        (0, [0x3fd02eef, 0x3b5cd6c1, 0x3f868708, 0x3fb029d3,
             0xbf979a02, 0xbeb06151, 0xbf159b91, 0xbf4b2e43]),
        (1, [0x3f774a13, 0x3c8808e6, 0x3f8fc1e1, 0xbe0993b6,
             0xbd49a328, 0x3e7ea64d, 0xbe393b9f, 0xbf7911ac]),
        (7, [0x40309991, 0x3f90e4c2, 0xbd8b5e82, 0xbe52187d,
             0xbf7229b6, 0x3f236a7c, 0x3da00ca7, 0x3f9dcf8e]),
        (42, [0xbf74c70c, 0x3ea4e664, 0xbe8bca14, 0xbefd45bf,
              0xbfebba71, 0xbe9f07b7, 0xbf92086c, 0xbf9190a8]),
        (0xdeadbeef, [0xbd198a01, 0x3eb0f16a, 0xbee7787c, 0x3f0f3d0f,
                       0x3f244f37, 0xbf84b112, 0xbf5b3317, 0x3ff3ed00]),
    ];

    #[test]
    fn bit_exact_against_node_reference() {
        for (seed, expected) in GOLDEN {
            let out = randn_f32_array(*seed, 8);
            for (i, sample) in out.iter().enumerate() {
                assert_eq!(
                    sample.to_bits(),
                    expected[i],
                    "seed={} idx={} got={:#010x} want={:#010x}",
                    seed, i, sample.to_bits(), expected[i],
                );
            }
        }
    }

    #[test]
    fn odd_length_drops_the_paired_sin_sample() {
        // 7 samples → last iteration only writes the cos slot.
        let out = randn_f32_array(42, 7);
        let paired = randn_f32_array(42, 8);
        assert_eq!(out.len(), 7);
        // The first 7 samples must match the first 7 of the paired call
        // exactly — dropping the trailing sin doesn't perturb earlier draws.
        for i in 0..7 {
            assert_eq!(out[i].to_bits(), paired[i].to_bits());
        }
    }
}
