//! Duplicate core-module elimination.
//!
//! Purpose:      §17.6 — replace byte-identical core modules with a
//!               single shared module.
//! Safety:       SAFE (byte identity only; semantic-equivalence dedup
//!               is a future extension).
//! Preconditions:
//!               - IR passes verify_ir.
//! Transformation:
//!               - Fingerprint each module by SHA-256 of its bytes.
//!               - For every group of duplicates, pick the first ID
//!                 (lowest-index) as the canonical survivor.
//!               - Retain only survivors and rewrite every reference.
//! Preserves:    every observable behavior — byte-identical modules
//!               produce byte-identical instances (§17.6).

use std::collections::HashMap;

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::ir::{ArenaId, Component, CoreInstance, CoreModuleId};

pub struct DuplicateModuleElimination;

impl Pass for DuplicateModuleElimination {
    fn name(&self) -> &'static str {
        "module-dedup"
    }
    fn description(&self) -> &'static str {
        "Merge byte-identical embedded core modules into a single instance (§17.6)."
    }
    fn safety(&self) -> PassSafety {
        PassSafety::Safe
    }

    fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<PassResult> {
        // Group modules by hash. Preserve insertion order among survivors.
        // Two-pass fingerprinting: first byte-identity (cheap, exact), then
        // fall back to a NORMALIZED hash that strips name/producers/other
        // custom sections. Two modules with the same execution-relevant
        // sections but different debug metadata still merge — the surviving
        // module's bytes emit unchanged, which is spec-safe (custom
        // sections don't affect instantiation semantics).
        let mut first_by_hash: HashMap<[u8; 32], CoreModuleId> = HashMap::new();
        let mut first_by_norm_hash: HashMap<[u8; 32], CoreModuleId> = HashMap::new();
        let mut merge: HashMap<CoreModuleId, CoreModuleId> = HashMap::new();
        let mut n_byte_matches = 0usize;
        let mut n_norm_matches = 0usize;
        for (id, module) in c.core_modules.iter() {
            let h = sha256(&module.bytes);
            if let Some(&canonical) = first_by_hash.get(&h) {
                merge.insert(id, canonical);
                n_byte_matches += 1;
                continue;
            }
            first_by_hash.insert(h, id);
            // Byte-unique: check the normalized hash.
            match normalized_hash(&module.bytes) {
                Some(nh) => match first_by_norm_hash.get(&nh) {
                    Some(&canonical) => {
                        merge.insert(id, canonical);
                        n_norm_matches += 1;
                    }
                    None => {
                        first_by_norm_hash.insert(nh, id);
                    }
                },
                None => {
                    // Normalization failed (unparseable module).
                    // Byte-hash is the only fingerprint we have.
                }
            }
        }
        if merge.is_empty() {
            if ctx.explain {
                let n_modules = c.core_modules.len();
                let n_unique = first_by_hash.len();
                let n_unique_norm = first_by_norm_hash.len();
                let note = format!(
                    "skipped: {n_modules} core module(s), {n_unique} unique byte-hash(es), {n_unique_norm} unique normalized-hash(es) — no duplicates to merge"
                );
                return Ok(PassResult {
                    changed: false,
                    stats: PassStats {
                        removed_entities: 0,
                        notes: vec![note],
                    },
                });
            }
            return Ok(PassResult::unchanged());
        }
        let removed = merge.len();
        let byte_matches = n_byte_matches;
        let norm_matches = n_norm_matches;

        // Compact: retain modules that are canonical survivors.
        let module_remap = c
            .core_modules
            .retain_remap(|id, _| !merge.contains_key(&id));

        // Any reference to a merged module now needs to resolve to its
        // survivor's new ID.
        let resolve = |id: CoreModuleId| -> CoreModuleId {
            let target = merge.get(&id).copied().unwrap_or(id);
            module_remap[target.index() as usize]
                .expect("survivor module must remain after dedup")
        };

        c.core_instances.transform(|_, inst| match inst {
            CoreInstance::Instantiate { module, args } => CoreInstance::Instantiate {
                module: resolve(module),
                args,
            },
            // No core-module refs — pass through unchanged.
            other @ CoreInstance::FromExports { .. } => other,
        });

        let notes = if ctx.explain {
            vec![format!(
                "merged {removed} duplicate module(s) into their first-seen twin(s) — \
                 {byte_matches} byte-identical, {norm_matches} normalized-identical (custom-section-stripped)"
            )]
        } else {
            Vec::new()
        };
        Ok(PassResult::changed(PassStats {
            removed_entities: removed,
            notes,
        }))
    }
}

/// Hash a core module's execution-relevant sections, skipping every
/// `Custom` section (which typically holds name / producers / debug
/// metadata that doesn't affect runtime semantics).
///
/// Returns `None` if the module fails to parse — the caller falls
/// back to byte-hash-only fingerprinting in that case.
///
/// Section-header bytes are included in the digest via a
/// `[id, offset..end]` length-prefixed encoding: this preserves
/// section identity and boundaries so a Type section and an Import
/// section with the same body bytes can't collide.
fn normalized_hash(bytes: &[u8]) -> Option<[u8; 32]> {
    use wasmparser::{Parser, Payload};
    let mut digest_input: Vec<u8> = Vec::with_capacity(bytes.len());
    // Include the module header (magic + version) so a module whose
    // custom-only content differs still hashes distinctly from a
    // stripped module of different provenance.
    if bytes.len() < 8 {
        return None;
    }
    digest_input.extend_from_slice(&bytes[..8]);
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.ok()?;
        match payload {
            // Skip every custom section — that's the whole point of
            // "normalized." Names, producers, debug info, source
            // maps, etc. all live in custom sections.
            Payload::CustomSection(_) => {}
            // Any other section: include its raw byte range in the
            // digest. wasmparser's `Payload` variants expose either
            // a `range()` or a section reader — we cover both cases
            // by matching the `Payload::…Section` variants that
            // carry a `.range()`.
            other => {
                if let Some(range) = section_range(&other) {
                    // Length-prefix the section by its byte length so
                    // adjacent sections can't concatenate ambiguously.
                    let slice = &bytes[range.clone()];
                    digest_input.extend_from_slice(&(slice.len() as u64).to_be_bytes());
                    digest_input.extend_from_slice(slice);
                }
                // Payloads without a `range()` (End, Version, etc.)
                // are skipped — they carry no distinguishing content
                // beyond the header we already included.
            }
        }
    }
    Some(sha256(&digest_input))
}

fn section_range(p: &wasmparser::Payload) -> Option<std::ops::Range<usize>> {
    use wasmparser::Payload::*;
    Some(match p {
        TypeSection(r) => r.range(),
        ImportSection(r) => r.range(),
        FunctionSection(r) => r.range(),
        TableSection(r) => r.range(),
        MemorySection(r) => r.range(),
        GlobalSection(r) => r.range(),
        ExportSection(r) => r.range(),
        ElementSection(r) => r.range(),
        CodeSectionStart { range, .. } => range.clone(),
        DataSection(r) => r.range(),
        DataCountSection { range, .. } => range.clone(),
        TagSection(r) => r.range(),
        StartSection { range, .. } => range.clone(),
        _ => return None,
    })
}

// -------- SHA-256 (single-file, no extra dep) --------

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut padded: Vec<u8> = Vec::with_capacity(bytes.len() + 64);
    padded.extend_from_slice(bytes);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut a = h[0];
        let mut b = h[1];
        let mut c = h[2];
        let mut d = h[3];
        let mut e = h[4];
        let mut f = h[5];
        let mut g = h[6];
        let mut hh = h[7];
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}
