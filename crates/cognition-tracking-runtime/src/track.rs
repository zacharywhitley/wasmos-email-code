//! Active-track book-keeping — the store of alive `Track`s
//! consumed by [`crate::ByteTrack`].

use crate::{bbox::BBox, kalman::KalmanFilter};

/// One active track's lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackState {
    /// Newly created; waiting for a second detection to confirm.
    Tentative,
    /// Confirmed — has produced at least `min_hits` hits since
    /// birth, or hasn't missed too many frames.
    Confirmed,
    /// Recently unmatched — Kalman-predicted, waiting to see
    /// if the object reappears.
    Lost,
    /// Killed — exceeded the max-age threshold; the caller
    /// removes it from the store.
    Removed,
}

/// One tracked instance across frames.
#[derive(Debug, Clone)]
pub struct Track {
    /// Stable monotonic ID.
    pub id: u64,
    /// Class label at the initial detection.  Trackers that
    /// switch class per-frame overwrite this on update — the
    /// convention is: the label at the most recent hit.
    pub label: String,
    /// Kalman filter driving the state prediction.
    pub kalman: KalmanFilter,
    /// Lifecycle state.
    pub state: TrackState,
    /// Score of the most recent detection that hit this track.
    /// `None` when the last frame was a miss.
    pub last_score: Option<f32>,
    /// Number of frames the track has been matched.
    pub hits: u32,
    /// Number of consecutive frames the track has been unmatched.
    pub misses: u32,
    /// Total frames since birth (hit or miss).
    pub age: u32,
}

impl Track {
    /// Build a new track from a first observation.  Starts in
    /// [`TrackState::Tentative`]; graduates to
    /// [`TrackState::Confirmed`] after `min_hits` hits.
    pub fn new(id: u64, label: String, bbox: &BBox, score: f32) -> Self {
        Self {
            id,
            label,
            kalman: KalmanFilter::new(bbox),
            state: TrackState::Tentative,
            last_score: Some(score),
            hits: 1,
            misses: 0,
            age: 1,
        }
    }

    /// Advance the Kalman prediction by one frame.  Called at
    /// the start of every tracker step.
    pub fn predict(&mut self) {
        self.kalman.predict();
        self.age += 1;
    }

    /// Fold in a matched detection.
    pub fn update_with_hit(&mut self, bbox: &BBox, label: &str, score: f32, min_hits: u32) {
        self.kalman.update(bbox);
        self.label = label.to_string();
        self.last_score = Some(score);
        self.hits += 1;
        self.misses = 0;
        // Promote Tentative → Confirmed on meeting the hit
        // threshold; a Lost track that gets a hit is confirmed
        // again immediately.
        if self.hits >= min_hits {
            self.state = TrackState::Confirmed;
        } else if matches!(self.state, TrackState::Lost) {
            self.state = TrackState::Confirmed;
        }
    }

    /// Register a missed frame.  Sets state to `Lost` after
    /// the first miss.
    pub fn update_with_miss(&mut self) {
        self.last_score = None;
        self.misses += 1;
        // Confirmed tracks that miss go Lost; Tentative tracks
        // that miss stay Tentative (their birth chance dies with
        // the max-age purge).
        if matches!(self.state, TrackState::Confirmed) {
            self.state = TrackState::Lost;
        }
    }

    /// The track's current predicted bounding box.
    pub fn bbox(&self) -> BBox {
        self.kalman.bbox()
    }

    /// Reconstruct from raw fields.  Used by state-restore to
    /// hydrate a track without going through the initial-hit
    /// constructor.
    pub fn from_raw(
        id: u64,
        label: String,
        kalman: KalmanFilter,
        state: TrackState,
        last_score: Option<f32>,
        hits: u32,
        misses: u32,
        age: u32,
    ) -> Self {
        Self {
            id,
            label,
            kalman,
            state,
            last_score,
            hits,
            misses,
            age,
        }
    }
}

/// Container holding every active track, monotonically assigns
/// IDs.
#[derive(Debug, Default)]
pub struct TrackStore {
    tracks: Vec<Track>,
    next_id: u64,
}

impl TrackStore {
    /// Empty store.
    pub fn new() -> Self {
        Self {
            tracks: Vec::new(),
            next_id: 1,
        }
    }

    /// Reset — drop every track + rewind the ID counter.  Called
    /// on scene cuts.
    pub fn reset(&mut self) {
        self.tracks.clear();
        self.next_id = 1;
    }

    /// Number of active tracks (including Tentative + Lost).
    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    /// `true` when no tracks are active.
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    /// Borrow the active track list.
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// Mutable borrow of the active track list.
    pub fn tracks_mut(&mut self) -> &mut [Track] {
        &mut self.tracks
    }

    /// Register a new track from a first detection.
    pub fn create_track(&mut self, label: String, bbox: &BBox, score: f32) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.tracks.push(Track::new(id, label, bbox, score));
        id
    }

    /// Read the monotonic ID counter — used by state-snapshot
    /// so a restored session picks up its ID sequence where it
    /// left off.
    pub fn next_id(&self) -> u64 {
        self.next_id
    }

    /// Set the monotonic ID counter.  Used by state-restore.
    /// The caller must ensure `value` is greater than every
    /// existing track's `id` so freshly-created tracks don't
    /// collide.
    pub fn set_next_id(&mut self, value: u64) {
        self.next_id = value;
    }

    /// Push a fully-formed track (from state-restore) into the
    /// store.  Does NOT advance `next_id`.
    pub fn push_track(&mut self, track: Track) {
        self.tracks.push(track);
    }

    /// Purge tracks that have exceeded the max-age threshold OR
    /// tentative tracks whose first-frame confirmation failed.
    pub fn purge(&mut self, max_age: u32) {
        self.tracks.retain(|t| match t.state {
            TrackState::Tentative => t.misses == 0, // one strike and out for tentative
            TrackState::Confirmed => t.misses <= max_age,
            TrackState::Lost => t.misses <= max_age,
            TrackState::Removed => false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_at(x: f32, y: f32) -> BBox {
        BBox::xywh(x, y, 10.0, 10.0)
    }

    #[test]
    fn new_track_starts_tentative_with_one_hit() {
        let t = Track::new(1, "person".into(), &box_at(0.0, 0.0), 0.9);
        assert_eq!(t.id, 1);
        assert_eq!(t.state, TrackState::Tentative);
        assert_eq!(t.hits, 1);
        assert_eq!(t.misses, 0);
    }

    #[test]
    fn hit_below_min_hits_stays_tentative() {
        let mut t = Track::new(1, "p".into(), &box_at(0.0, 0.0), 0.9);
        t.predict();
        t.update_with_hit(&box_at(1.0, 0.0), "p", 0.9, /* min_hits */ 3);
        assert_eq!(t.state, TrackState::Tentative);
    }

    #[test]
    fn hit_at_min_hits_promotes_to_confirmed() {
        let mut t = Track::new(1, "p".into(), &box_at(0.0, 0.0), 0.9);
        for i in 1..3 {
            t.predict();
            t.update_with_hit(&box_at(i as f32, 0.0), "p", 0.9, 3);
        }
        assert_eq!(t.state, TrackState::Confirmed);
    }

    #[test]
    fn miss_on_confirmed_moves_to_lost() {
        let mut t = Track::new(1, "p".into(), &box_at(0.0, 0.0), 0.9);
        t.state = TrackState::Confirmed;
        t.predict();
        t.update_with_miss();
        assert_eq!(t.state, TrackState::Lost);
        assert_eq!(t.misses, 1);
    }

    #[test]
    fn hit_on_lost_track_recovers_to_confirmed() {
        let mut t = Track::new(1, "p".into(), &box_at(0.0, 0.0), 0.9);
        t.state = TrackState::Lost;
        t.hits = 5;
        t.predict();
        t.update_with_hit(&box_at(1.0, 0.0), "p", 0.9, 3);
        assert_eq!(t.state, TrackState::Confirmed);
        assert_eq!(t.misses, 0);
    }

    #[test]
    fn purge_removes_tentative_after_first_miss() {
        let mut store = TrackStore::new();
        store.create_track("p".into(), &box_at(0.0, 0.0), 0.9);
        store.tracks_mut()[0].predict();
        store.tracks_mut()[0].update_with_miss();
        store.purge(30);
        assert!(store.is_empty());
    }

    #[test]
    fn purge_keeps_confirmed_within_max_age() {
        let mut store = TrackStore::new();
        store.create_track("p".into(), &box_at(0.0, 0.0), 0.9);
        store.tracks_mut()[0].state = TrackState::Confirmed;
        store.tracks_mut()[0].hits = 10;
        store.tracks_mut()[0].misses = 20;
        store.purge(30);
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn purge_removes_confirmed_beyond_max_age() {
        let mut store = TrackStore::new();
        store.create_track("p".into(), &box_at(0.0, 0.0), 0.9);
        store.tracks_mut()[0].state = TrackState::Confirmed;
        store.tracks_mut()[0].misses = 31;
        store.purge(30);
        assert!(store.is_empty());
    }

    #[test]
    fn ids_are_monotonic_across_creations() {
        let mut store = TrackStore::new();
        let id1 = store.create_track("p".into(), &box_at(0.0, 0.0), 0.9);
        let id2 = store.create_track("p".into(), &box_at(10.0, 0.0), 0.9);
        let id3 = store.create_track("p".into(), &box_at(20.0, 0.0), 0.9);
        assert!(id1 < id2 && id2 < id3);
    }

    #[test]
    fn reset_wipes_tracks_and_rewinds_ids() {
        let mut store = TrackStore::new();
        store.create_track("p".into(), &box_at(0.0, 0.0), 0.9);
        store.create_track("p".into(), &box_at(10.0, 0.0), 0.9);
        assert_eq!(store.len(), 2);
        store.reset();
        assert!(store.is_empty());
        // Next ID after reset starts from 1 again.
        let id_after = store.create_track("p".into(), &box_at(0.0, 0.0), 0.9);
        assert_eq!(id_after, 1);
    }
}
