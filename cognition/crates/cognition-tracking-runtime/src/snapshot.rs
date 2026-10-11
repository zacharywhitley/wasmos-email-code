//! Byte-format snapshot / restore for [`ByteTrack`] sessions.
//!
//! The wire format is intentionally simple + versioned so a
//! caller reading a stored blob can detect a mismatch cleanly
//! rather than silently mis-hydrating.  Format:
//!
//! ```text
//! offset  size  field
//!    0     4    magic          = b"CTRK"
//!    4     2    version u16 LE = 1
//!    6     2    variant u16 LE = 0 (ByteTrack)   |
//!                                  = 1 (SAM-2 memory bank; reserved)
//!    8     4    high_thresh    f32 LE
//!   12     4    low_thresh     f32 LE
//!   16     4    match_iou      f32 LE
//!   20     4    min_hits       u32 LE
//!   24     4    max_age        u32 LE
//!   28     8    next_id        u64 LE
//!   36     4    n_tracks       u32 LE
//!   40    ...   tracks: n_tracks × Track
//!
//! Track layout (variable length per track):
//!   offset  size  field
//!      0     8    id             u64 LE
//!      8     1    state          u8  (0=Tentative, 1=Confirmed,
//!                                     2=Lost, 3=Removed)
//!      9     4    hits           u32 LE
//!     13     4    misses         u32 LE
//!     17     4    age            u32 LE
//!     21     1    has_last_score u8  (0=None, 1=Some)
//!     22     4    last_score     f32 LE (0.0 when has=0)
//!     26   32     kalman mean    8 × f32 LE
//!     58  256     kalman cov     64 × f32 LE
//!    314    4     label_len      u32 LE
//!    318   ...    label          UTF-8 bytes (label_len)
//! ```
//!
//! Fixed per-track overhead: 318 bytes + label length.
//!
//! The `variant` slot leaves room for a SAM-2 memory-bank
//! carrier (variant = 1) that wraps a ByteTrack payload plus
//! per-track memory features.  Today only variant 0 is emitted;
//! restore accepts variant 0 and returns `Unsupported` for
//! other variants (matching the WIT contract).

use crate::{
    bytetrack::ByteTrack,
    kalman::KalmanFilter,
    track::{Track, TrackState},
};

/// Magic prefix — every CTRK snapshot starts with these bytes.
pub const MAGIC: &[u8; 4] = b"CTRK";
/// Wire-format version this crate emits.  Bumping VERSION is a
/// breaking change for consumers; a mismatched version at
/// restore time returns [`SnapshotError::UnsupportedVersion`].
pub const VERSION: u16 = 1;
/// Variant tag: the payload is a ByteTrack session (this crate's
/// canonical shape).
pub const VARIANT_BYTETRACK: u16 = 0;
/// Variant tag reserved for a SAM-2 memory-bank carrier that
/// wraps a ByteTrack payload plus per-track memory features.
/// Emitted only by a future SAM-2 memory-attention landing.
pub const VARIANT_SAM2_MEMORY: u16 = 1;

const HEADER_LEN: usize = 40;
const KALMAN_MEAN_LEN: usize = 32;
const KALMAN_COV_LEN: usize = 256;
const TRACK_FIXED_LEN: usize = 8 + 1 + 4 + 4 + 4 + 1 + 4 + KALMAN_MEAN_LEN + KALMAN_COV_LEN + 4;

/// Reasons snapshot restoration can fail.  Callers surface these
/// through the WIT `track-error` variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotError {
    /// Not a CTRK snapshot (wrong magic, or unrecognised bytes).
    BadMagic,
    /// Magic + framing look right but the version tag doesn't
    /// match what this reader understands.  The payload is the
    /// version encoded in the snapshot.
    UnsupportedVersion(u16),
    /// Variant belongs to a different tracker family — payload
    /// is the variant encoded in the snapshot.
    UnsupportedVariant(u16),
    /// Bytes ran out mid-record; the string names the field
    /// that couldn't be parsed.
    Truncated(&'static str),
    /// A field value is out of range (e.g. state enum > 3); the
    /// string names the offending field.
    InvalidField(&'static str),
    /// A label wasn't valid UTF-8.
    InvalidUtf8,
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadMagic => f.write_str("not a CTRK snapshot (magic bytes mismatch)"),
            Self::UnsupportedVersion(v) => {
                write!(f, "snapshot version {v} newer than reader supports")
            }
            Self::UnsupportedVariant(v) => {
                write!(f, "snapshot variant {v} belongs to a different tracker")
            }
            Self::Truncated(field) => write!(f, "snapshot truncated at {field}"),
            Self::InvalidField(field) => write!(f, "snapshot has invalid {field}"),
            Self::InvalidUtf8 => f.write_str("snapshot label bytes are not UTF-8"),
        }
    }
}

impl std::error::Error for SnapshotError {}

/// Serialise a [`ByteTrack`] session to opaque bytes.  Byte-
/// stable within a version; round-trippable through
/// [`restore_bytetrack`].
pub fn snapshot_bytetrack(tracker: &ByteTrack) -> Vec<u8> {
    let store = tracker.store();
    let tracks = store.tracks();
    let mut estimated = HEADER_LEN + tracks.iter().map(|t| TRACK_FIXED_LEN + t.label.len()).sum::<usize>();
    // A saturating fallback so an empty tracker still allocates a header-sized buffer.
    estimated = estimated.max(HEADER_LEN);
    let mut out = Vec::with_capacity(estimated);

    let cfg = tracker.config();

    // Header.
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&VARIANT_BYTETRACK.to_le_bytes());
    out.extend_from_slice(&cfg.high_thresh.to_le_bytes());
    out.extend_from_slice(&cfg.low_thresh.to_le_bytes());
    out.extend_from_slice(&cfg.match_iou_thresh.to_le_bytes());
    out.extend_from_slice(&cfg.min_hits.to_le_bytes());
    out.extend_from_slice(&cfg.max_age.to_le_bytes());
    out.extend_from_slice(&store.next_id().to_le_bytes());
    out.extend_from_slice(&(tracks.len() as u32).to_le_bytes());

    // Per-track records.
    for track in tracks {
        out.extend_from_slice(&track.id.to_le_bytes());
        out.push(state_to_u8(track.state));
        out.extend_from_slice(&track.hits.to_le_bytes());
        out.extend_from_slice(&track.misses.to_le_bytes());
        out.extend_from_slice(&track.age.to_le_bytes());
        match track.last_score {
            Some(s) => {
                out.push(1);
                out.extend_from_slice(&s.to_le_bytes());
            }
            None => {
                out.push(0);
                out.extend_from_slice(&0.0f32.to_le_bytes());
            }
        }
        // Kalman mean + cov.
        let mean = track.kalman.mean_ref();
        for v in mean {
            out.extend_from_slice(&v.to_le_bytes());
        }
        let cov = track.kalman.cov_ref();
        for row in cov {
            for v in row {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        out.extend_from_slice(&(track.label.len() as u32).to_le_bytes());
        out.extend_from_slice(track.label.as_bytes());
    }
    out
}

/// Hydrate a [`ByteTrack`] from bytes previously produced by
/// [`snapshot_bytetrack`].  On success, replaces the tracker's
/// current state (config, next_id, tracks) with the snapshot's;
/// on error, leaves the tracker untouched.
pub fn restore_bytetrack(
    tracker: &mut ByteTrack,
    bytes: &[u8],
) -> Result<(), SnapshotError> {
    let mut cur = Cursor::new(bytes);
    let magic = cur.take(4).ok_or(SnapshotError::Truncated("magic"))?;
    if magic != MAGIC {
        return Err(SnapshotError::BadMagic);
    }
    let version = cur.u16().ok_or(SnapshotError::Truncated("version"))?;
    if version != VERSION {
        return Err(SnapshotError::UnsupportedVersion(version));
    }
    let variant = cur.u16().ok_or(SnapshotError::Truncated("variant"))?;
    if variant != VARIANT_BYTETRACK {
        return Err(SnapshotError::UnsupportedVariant(variant));
    }
    let high_thresh = cur.f32().ok_or(SnapshotError::Truncated("high_thresh"))?;
    let low_thresh = cur.f32().ok_or(SnapshotError::Truncated("low_thresh"))?;
    let match_iou = cur.f32().ok_or(SnapshotError::Truncated("match_iou"))?;
    let min_hits = cur.u32().ok_or(SnapshotError::Truncated("min_hits"))?;
    let max_age = cur.u32().ok_or(SnapshotError::Truncated("max_age"))?;
    let next_id = cur.u64().ok_or(SnapshotError::Truncated("next_id"))?;
    let n_tracks = cur.u32().ok_or(SnapshotError::Truncated("n_tracks"))?;

    let mut restored_tracks = Vec::with_capacity(n_tracks as usize);
    for _ in 0..n_tracks {
        let id = cur.u64().ok_or(SnapshotError::Truncated("track.id"))?;
        let state_byte = cur
            .u8()
            .ok_or(SnapshotError::Truncated("track.state"))?;
        let state = u8_to_state(state_byte)
            .ok_or(SnapshotError::InvalidField("track.state"))?;
        let hits = cur.u32().ok_or(SnapshotError::Truncated("track.hits"))?;
        let misses = cur
            .u32()
            .ok_or(SnapshotError::Truncated("track.misses"))?;
        let age = cur.u32().ok_or(SnapshotError::Truncated("track.age"))?;
        let has_score = cur
            .u8()
            .ok_or(SnapshotError::Truncated("track.has_last_score"))?;
        let last_score_raw = cur
            .f32()
            .ok_or(SnapshotError::Truncated("track.last_score"))?;
        let last_score = match has_score {
            0 => None,
            1 => Some(last_score_raw),
            _ => return Err(SnapshotError::InvalidField("track.has_last_score")),
        };
        let mut mean = [0f32; 8];
        for m in mean.iter_mut() {
            *m = cur
                .f32()
                .ok_or(SnapshotError::Truncated("kalman.mean"))?;
        }
        let mut cov = [[0f32; 8]; 8];
        for row in cov.iter_mut() {
            for v in row.iter_mut() {
                *v = cur
                    .f32()
                    .ok_or(SnapshotError::Truncated("kalman.cov"))?;
            }
        }
        let label_len = cur
            .u32()
            .ok_or(SnapshotError::Truncated("track.label_len"))?
            as usize;
        let label_bytes = cur
            .take(label_len)
            .ok_or(SnapshotError::Truncated("track.label"))?;
        let label = std::str::from_utf8(label_bytes)
            .map_err(|_| SnapshotError::InvalidUtf8)?
            .to_string();
        let kalman = KalmanFilter::from_raw_state(mean, cov);
        restored_tracks.push(Track::from_raw(
            id,
            label,
            kalman,
            state,
            last_score,
            hits,
            misses,
            age,
        ));
    }

    // All parsing succeeded.  Now commit into the tracker.
    let cfg = tracker.config_mut();
    cfg.high_thresh = high_thresh;
    cfg.low_thresh = low_thresh;
    cfg.match_iou_thresh = match_iou;
    cfg.min_hits = min_hits;
    cfg.max_age = max_age;
    let store = tracker.store_mut();
    store.reset();
    for track in restored_tracks {
        store.push_track(track);
    }
    store.set_next_id(next_id);
    Ok(())
}

fn state_to_u8(state: TrackState) -> u8 {
    match state {
        TrackState::Tentative => 0,
        TrackState::Confirmed => 1,
        TrackState::Lost => 2,
        TrackState::Removed => 3,
    }
}

fn u8_to_state(byte: u8) -> Option<TrackState> {
    Some(match byte {
        0 => TrackState::Tentative,
        1 => TrackState::Confirmed,
        2 => TrackState::Lost,
        3 => TrackState::Removed,
        _ => return None,
    })
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.pos + n > self.bytes.len() {
            return None;
        }
        let out = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        Some(out)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Option<u64> {
        self.take(8).map(|b| {
            u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
        })
    }
    fn f32(&mut self) -> Option<f32> {
        self.take(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BBox, ByteTrackConfig, Observation};

    fn seeded_tracker() -> ByteTrack {
        let mut t = ByteTrack::new(ByteTrackConfig {
            high_thresh: 0.6,
            low_thresh: 0.15,
            match_iou_thresh: 0.4,
            min_hits: 2,
            max_age: 40,
        });
        // Two frames with two distinct objects → confirmed tracks.
        for frame in 0..2 {
            let obs = vec![
                Observation {
                    bbox: BBox::xywh(10.0 + frame as f32, 10.0, 20.0, 20.0),
                    score: 0.9,
                    label: "person".into(),
                },
                Observation {
                    bbox: BBox::xywh(50.0 + frame as f32, 60.0, 25.0, 30.0),
                    score: 0.8,
                    label: "car".into(),
                },
            ];
            t.step(&obs);
        }
        t
    }

    #[test]
    fn snapshot_starts_with_ctrk_magic_and_version_1() {
        let t = ByteTrack::new(ByteTrackConfig::default());
        let bytes = snapshot_bytetrack(&t);
        assert_eq!(&bytes[0..4], MAGIC);
        assert_eq!(u16::from_le_bytes([bytes[4], bytes[5]]), VERSION);
        assert_eq!(
            u16::from_le_bytes([bytes[6], bytes[7]]),
            VARIANT_BYTETRACK
        );
    }

    #[test]
    fn empty_tracker_snapshots_to_header_only() {
        let t = ByteTrack::new(ByteTrackConfig::default());
        let bytes = snapshot_bytetrack(&t);
        assert_eq!(bytes.len(), HEADER_LEN);
    }

    #[test]
    fn round_trip_preserves_config_and_tracks() {
        let src = seeded_tracker();
        let bytes = snapshot_bytetrack(&src);

        let mut restored = ByteTrack::new(ByteTrackConfig::default());
        restore_bytetrack(&mut restored, &bytes).expect("restore ok");

        // Config round-trips exactly.
        assert_eq!(restored.config().high_thresh, src.config().high_thresh);
        assert_eq!(restored.config().low_thresh, src.config().low_thresh);
        assert_eq!(
            restored.config().match_iou_thresh,
            src.config().match_iou_thresh
        );
        assert_eq!(restored.config().min_hits, src.config().min_hits);
        assert_eq!(restored.config().max_age, src.config().max_age);

        // Tracks + IDs round-trip.
        let src_tracks = src.store().tracks();
        let restored_tracks = restored.store().tracks();
        assert_eq!(src_tracks.len(), restored_tracks.len());
        assert!(!src_tracks.is_empty(), "seeded tracker should have tracks");
        for (a, b) in src_tracks.iter().zip(restored_tracks.iter()) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.label, b.label);
            assert_eq!(a.state, b.state);
            assert_eq!(a.hits, b.hits);
            assert_eq!(a.misses, b.misses);
            assert_eq!(a.age, b.age);
            assert_eq!(a.last_score, b.last_score);
            assert_eq!(a.kalman.mean_ref(), b.kalman.mean_ref());
            assert_eq!(a.kalman.cov_ref(), b.kalman.cov_ref());
        }
        assert_eq!(src.store().next_id(), restored.store().next_id());
    }

    #[test]
    fn restore_snapshot_produces_same_step_output() {
        let src = seeded_tracker();
        let bytes = snapshot_bytetrack(&src);
        let mut restored = ByteTrack::new(ByteTrackConfig::default());
        restore_bytetrack(&mut restored, &bytes).unwrap();

        // Feed the same new observation to both trackers and
        // verify identical step output.
        let obs = vec![Observation {
            bbox: BBox::xywh(12.0, 10.0, 20.0, 20.0),
            score: 0.95,
            label: "person".into(),
        }];
        let mut src_mut = src;
        let src_out = src_mut.step(&obs);
        let restored_out = restored.step(&obs);
        assert_eq!(src_out.len(), restored_out.len());
        for (a, b) in src_out.iter().zip(restored_out.iter()) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.label, b.label);
        }
    }

    #[test]
    fn bad_magic_returns_error_and_leaves_tracker_untouched() {
        let mut t = seeded_tracker();
        let baseline = t.store().tracks().len();
        let err = restore_bytetrack(&mut t, b"NOPE01234").unwrap_err();
        assert!(matches!(err, SnapshotError::BadMagic));
        assert_eq!(t.store().tracks().len(), baseline);
    }

    #[test]
    fn wrong_variant_returns_unsupported_variant() {
        let mut bytes = snapshot_bytetrack(&ByteTrack::new(ByteTrackConfig::default()));
        // Rewrite the variant slot to signal SAM-2 memory bank.
        bytes[6..8].copy_from_slice(&VARIANT_SAM2_MEMORY.to_le_bytes());
        let mut t = ByteTrack::new(ByteTrackConfig::default());
        let err = restore_bytetrack(&mut t, &bytes).unwrap_err();
        assert!(matches!(err, SnapshotError::UnsupportedVariant(v) if v == VARIANT_SAM2_MEMORY));
    }

    #[test]
    fn truncated_snapshot_returns_truncated_error() {
        let bytes = snapshot_bytetrack(&seeded_tracker());
        let mut t = ByteTrack::new(ByteTrackConfig::default());
        let err = restore_bytetrack(&mut t, &bytes[..bytes.len() - 4]).unwrap_err();
        assert!(matches!(err, SnapshotError::Truncated(_)));
    }
}
