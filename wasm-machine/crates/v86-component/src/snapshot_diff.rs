//! Snapshot diff — chunk-level comparison between two snapshots.
//!
//! R5.2c: Given two snapshot manifests, report which segments
//! are identical, which differ, and the total delta size.

use crate::trust::snapshot_format::SnapshotManifest;
use std::collections::BTreeMap;

/// Result of comparing two snapshots.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SnapshotDiff {
    /// Identity digests of the two snapshots.
    pub a_identity: String,
    pub b_identity: String,
    /// Whether machine shapes are identical.
    pub shape_match: bool,
    /// Whether the snapshots are strictly equivalent.
    pub strict_equivalent: bool,
    /// CPU segment comparison.
    pub cpu: SegmentComparison,
    /// Memory chunk comparison.
    pub memory: MemoryComparison,
    /// Device segment comparison.
    pub devices: SegmentComparison,
    /// Storage segment comparison.
    pub storage: SegmentComparison,
}

/// Comparison result for a category of segments.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SegmentComparison {
    pub total_a: u32,
    pub total_b: u32,
    pub identical: u32,
    pub changed: u32,
    pub only_in_a: u32,
    pub only_in_b: u32,
    /// Total bytes of changed segments.
    pub changed_bytes: u64,
}

/// Memory-specific comparison with chunk-level detail.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MemoryComparison {
    pub total_chunks: u32,
    pub identical: u32,
    pub changed: u32,
    pub both_zero: u32,
    pub changed_bytes: u64,
    /// Indices of chunks that differ.
    pub changed_indices: Vec<u64>,
}

impl SnapshotDiff {
    /// Compare two snapshot manifests.
    pub fn compare(a: &SnapshotManifest, b: &SnapshotManifest) -> Self {
        let a_id = a.identity_digest();
        let b_id = b.identity_digest();
        let shape_match = a.machine_shape == b.machine_shape;

        // CPU segments — keyed by (vcpu_id, path suffix)
        let cpu = compare_segments(
            &a.segments.cpu.iter()
                .map(|s| (format!("vcpu{}", s.vcpu_id), s.sha256.clone(), s.size))
                .collect::<Vec<_>>(),
            &b.segments.cpu.iter()
                .map(|s| (format!("vcpu{}", s.vcpu_id), s.sha256.clone(), s.size))
                .collect::<Vec<_>>(),
        );

        // Memory chunks — keyed by index
        let memory = compare_memory(
            &a.segments.memory,
            &b.segments.memory,
        );

        // Device segments — keyed by device_id
        let devices = compare_segments(
            &a.segments.devices.iter()
                .map(|s| (s.device_id.clone(), s.sha256.clone(), s.size))
                .collect::<Vec<_>>(),
            &b.segments.devices.iter()
                .map(|s| (s.device_id.clone(), s.sha256.clone(), s.size))
                .collect::<Vec<_>>(),
        );

        // Storage segments — keyed by attachment_id
        let storage = compare_segments(
            &a.segments.storage.iter()
                .map(|s| (s.attachment_id.clone(), s.sha256.clone(), s.size))
                .collect::<Vec<_>>(),
            &b.segments.storage.iter()
                .map(|s| (s.attachment_id.clone(), s.sha256.clone(), s.size))
                .collect::<Vec<_>>(),
        );

        SnapshotDiff {
            strict_equivalent: a_id == b_id,
            a_identity: a_id,
            b_identity: b_id,
            shape_match,
            cpu,
            memory,
            devices,
            storage,
        }
    }

    /// Print a human-readable diff report to stderr.
    pub fn report(&self) {
        eprintln!("=== Snapshot Diff ===");
        eprintln!("  A: {}", &self.a_identity[..40.min(self.a_identity.len())]);
        eprintln!("  B: {}", &self.b_identity[..40.min(self.b_identity.len())]);
        eprintln!("  shape match:       {}", self.shape_match);
        eprintln!("  strict equivalent: {}", self.strict_equivalent);
        eprintln!();
        eprintln!("  CPU:     {} identical, {} changed",
            self.cpu.identical, self.cpu.changed);
        eprintln!("  Memory:  {} identical, {} changed, {} both-zero ({} bytes delta)",
            self.memory.identical, self.memory.changed,
            self.memory.both_zero, self.memory.changed_bytes);
        if !self.memory.changed_indices.is_empty() {
            let indices: Vec<String> = self.memory.changed_indices.iter()
                .map(|i| format!("{}", i))
                .collect();
            eprintln!("           changed chunks: [{}]", indices.join(", "));
        }
        eprintln!("  Devices: {} identical, {} changed",
            self.devices.identical, self.devices.changed);
        eprintln!("  Storage: {} identical, {} changed",
            self.storage.identical, self.storage.changed);
        eprintln!("=== end ===");
    }

    /// Structured JSON output.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

/// Compare generic segments keyed by ID.
fn compare_segments(
    a: &[(String, String, u64)],  // (key, hash, size)
    b: &[(String, String, u64)],
) -> SegmentComparison {
    let a_map: BTreeMap<&str, (&str, u64)> = a.iter()
        .map(|(k, h, s)| (k.as_str(), (h.as_str(), *s)))
        .collect();
    let b_map: BTreeMap<&str, (&str, u64)> = b.iter()
        .map(|(k, h, s)| (k.as_str(), (h.as_str(), *s)))
        .collect();

    let mut identical = 0u32;
    let mut changed = 0u32;
    let mut changed_bytes = 0u64;
    let mut only_in_a = 0u32;
    let mut only_in_b = 0u32;

    for (key, (hash_a, size_a)) in &a_map {
        if let Some((hash_b, _size_b)) = b_map.get(key) {
            if hash_a == hash_b {
                identical += 1;
            } else {
                changed += 1;
                changed_bytes += size_a;
            }
        } else {
            only_in_a += 1;
        }
    }
    for key in b_map.keys() {
        if !a_map.contains_key(key) {
            only_in_b += 1;
        }
    }

    SegmentComparison {
        total_a: a.len() as u32,
        total_b: b.len() as u32,
        identical,
        changed,
        only_in_a,
        only_in_b,
        changed_bytes,
    }
}

/// Compare memory chunks by index.
fn compare_memory(
    a: &[crate::trust::snapshot_format::MemorySegmentRef],
    b: &[crate::trust::snapshot_format::MemorySegmentRef],
) -> MemoryComparison {
    let a_map: BTreeMap<u64, &crate::trust::snapshot_format::MemorySegmentRef> =
        a.iter().map(|s| (s.index, s)).collect();
    let b_map: BTreeMap<u64, &crate::trust::snapshot_format::MemorySegmentRef> =
        b.iter().map(|s| (s.index, s)).collect();

    let mut identical = 0u32;
    let mut changed = 0u32;
    let mut both_zero = 0u32;
    let mut changed_bytes = 0u64;
    let mut changed_indices = Vec::new();

    let max_index = a_map.keys().chain(b_map.keys()).copied().max().unwrap_or(0);
    for idx in 0..=max_index {
        let sa = a_map.get(&idx);
        let sb = b_map.get(&idx);
        match (sa, sb) {
            (Some(a_seg), Some(b_seg)) => {
                let a_zero = a_seg.path.is_empty() && a_seg.sha256.is_empty();
                let b_zero = b_seg.path.is_empty() && b_seg.sha256.is_empty();
                if a_zero && b_zero {
                    both_zero += 1;
                } else if a_seg.sha256 == b_seg.sha256 {
                    identical += 1;
                } else {
                    changed += 1;
                    changed_bytes += a_seg.size;
                    changed_indices.push(idx);
                }
            }
            _ => {
                changed += 1;
                changed_indices.push(idx);
            }
        }
    }

    MemoryComparison {
        total_chunks: (max_index + 1) as u32,
        identical,
        changed,
        both_zero,
        changed_bytes,
        changed_indices,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::snapshot_format::*;
    use crate::trust::types::*;

    fn make_manifest(mem_hashes: &[&str], dev_hashes: &[(&str, &str)]) -> SnapshotManifest {
        let memory: Vec<MemorySegmentRef> = mem_hashes.iter().enumerate()
            .map(|(i, h)| {
                let is_zero = h.is_empty();
                MemorySegmentRef {
                    index: i as u64,
                    guest_phys_start: i as u64 * 1048576,
                    size: 1048576,
                    path: if is_zero { String::new() } else { format!("memory/chunk-{:06}.bin", i) },
                    sha256: h.to_string(),
                }
            })
            .collect();
        let devices: Vec<DeviceSegmentRef> = dev_hashes.iter()
            .map(|(id, h)| DeviceSegmentRef {
                device_id: id.to_string(),
                path: format!("devices/{}.bin", id),
                size: 128,
                sha256: h.to_string(),
            })
            .collect();
        SnapshotManifest {
            schema_version: 1,
            snapshot_id: "test".into(),
            machine_id: "m0".into(),
            parent_snapshot_id: None,
            created_at: "seq-1".into(),
            snapshot_kind: SnapshotKind::Quiesced,
            runtime: RuntimeInfo::default(),
            machine_shape: MachineShapeDescriptor {
                guest_arch: "x86_32".into(),
                cpu_model: "v86-compatible-v1".into(),
                vcpu_count: 1,
                memory_bytes: mem_hashes.len() as u64 * 1048576,
                firmware: FirmwareRef { kind: "test".into(), sha256: "sha256:fw".into() },
                devices: vec![],
            },
            segments: SegmentIndex {
                cpu: vec![CpuSegmentRef {
                    vcpu_id: 0,
                    path: "cpu/vcpu0.bin".into(),
                    size: 544,
                    sha256: "blake3:cpu0".into(),
                }],
                memory,
                devices,
                storage: vec![],
            },
            integrity: IntegrityRecord {
                hash_algorithm: DigestAlgorithm::Sha256,
                root_algorithm: "sha256-linear-v1".into(),
                root: "sha256:root".into(),
            },
            measurement: MeasurementRefs::default(),
            flags: SnapshotFlags::default(),
            disk_attachments: None,
        }
    }

    #[test]
    fn identical_snapshots_are_strict_equivalent() {
        let a = make_manifest(
            &["blake3:aaa", "blake3:bbb", "", "blake3:ddd"],
            &[("pit", "blake3:pit1"), ("rtc", "blake3:rtc1")],
        );
        let b = a.clone();
        let diff = SnapshotDiff::compare(&a, &b);
        assert!(diff.strict_equivalent);
        assert!(diff.shape_match);
        assert_eq!(diff.memory.identical, 3);
        assert_eq!(diff.memory.both_zero, 1);
        assert_eq!(diff.memory.changed, 0);
        assert_eq!(diff.devices.identical, 2);
        assert_eq!(diff.devices.changed, 0);
    }

    #[test]
    fn different_memory_chunks_detected() {
        let a = make_manifest(
            &["blake3:aaa", "blake3:bbb", "", "blake3:ddd"],
            &[("pit", "blake3:pit1")],
        );
        let mut b = a.clone();
        b.segments.memory[1].sha256 = "blake3:xxx".into();
        b.integrity.root = "sha256:different".into();
        let diff = SnapshotDiff::compare(&a, &b);
        assert!(!diff.strict_equivalent);
        assert_eq!(diff.memory.identical, 2);
        assert_eq!(diff.memory.changed, 1);
        assert_eq!(diff.memory.changed_indices, vec![1]);
    }

    #[test]
    fn different_device_state_detected() {
        let a = make_manifest(
            &["blake3:aaa"],
            &[("pit", "blake3:pit1"), ("rtc", "blake3:rtc1")],
        );
        let mut b = a.clone();
        b.segments.devices[1].sha256 = "blake3:rtc-new".into();
        let diff = SnapshotDiff::compare(&a, &b);
        assert_eq!(diff.devices.identical, 1);
        assert_eq!(diff.devices.changed, 1);
    }
}
