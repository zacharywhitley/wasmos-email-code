//! ByteTrack — two-pass IoU-based tracker.
//!
//! Reference: Zhang et al., "ByteTrack: Multi-Object Tracking
//! by Associating Every Detection Box" (ECCV 2022).  Idea:
//! don't discard low-score detections; match them against
//! currently-active tracks after a first pass of high-score
//! detections.  Recovers occluded objects that a
//! threshold-based tracker would drop.
//!
//! Simplified from the reference: no Kalman-motion-cost gate,
//! no camera-motion compensation, no ReID appearance embedding.
//! IoU-only matching on Kalman-predicted boxes.

use crate::{
    bbox::BBox,
    hungarian::hungarian,
    track::{Track, TrackState, TrackStore},
    Observation,
};

/// Configuration for [`ByteTrack`].
#[derive(Debug, Clone, Copy)]
pub struct ByteTrackConfig {
    /// Score above which detections are "high confidence" —
    /// matched first + can create new tracks.  Default 0.5.
    pub high_thresh: f32,
    /// Score above which detections are "low confidence" —
    /// matched second, only against already-active tracks.
    /// Default 0.1.
    pub low_thresh: f32,
    /// Minimum IoU required to consider a track/detection pair a
    /// match.  Below this, the pair is rejected.  Default 0.3.
    pub match_iou_thresh: f32,
    /// Number of hits before a Tentative track promotes to
    /// Confirmed.  Default 3.
    pub min_hits: u32,
    /// Number of consecutive misses before a Lost track is
    /// purged from the store.  Default 30.
    pub max_age: u32,
}

impl Default for ByteTrackConfig {
    fn default() -> Self {
        Self {
            high_thresh: 0.5,
            low_thresh: 0.1,
            match_iou_thresh: 0.3,
            min_hits: 3,
            max_age: 30,
        }
    }
}

/// One track's per-frame output.  Every confirmed OR tentative
/// track that got a hit this frame emits one of these.  Lost
/// tracks stay in the store but do NOT appear in output.
#[derive(Debug, Clone)]
pub struct ByteTrackOutput {
    /// Stable track identifier.
    pub id: u64,
    /// Class label — the label of the detection that hit this
    /// frame.
    pub label: String,
    /// Detection score of the hit.
    pub score: f32,
    /// Box after the Kalman update (i.e., the fused prediction).
    pub bbox: BBox,
}

/// ByteTrack tracker.  Holds a [`TrackStore`] + config; each
/// [`Self::step`] consumes a frame's observations and returns
/// output for confirmed tracks.
#[derive(Debug)]
pub struct ByteTrack {
    config: ByteTrackConfig,
    store: TrackStore,
}

impl ByteTrack {
    /// Build with the given config.
    pub fn new(config: ByteTrackConfig) -> Self {
        Self {
            config,
            store: TrackStore::new(),
        }
    }

    /// Number of tracks currently in the store (any state).
    pub fn len(&self) -> usize {
        self.store.len()
    }

    /// `true` when no tracks are active.
    pub fn is_empty(&self) -> bool {
        self.store.is_empty()
    }

    /// Reset — drop every track + rewind the ID counter.  Call
    /// between videos / scenes.
    pub fn reset(&mut self) {
        self.store.reset();
    }

    /// Read-only borrow of the underlying track store.  Useful
    /// for diagnostics.
    pub fn tracks(&self) -> &[Track] {
        self.store.tracks()
    }

    /// Read-only borrow of the tracker config.
    pub fn config(&self) -> &ByteTrackConfig {
        &self.config
    }

    /// Mutable borrow of the tracker config.  Callers using
    /// per-push overrides mutate through this and revert after
    /// the [`Self::step`] call to keep session-scoped defaults
    /// stable.
    pub fn config_mut(&mut self) -> &mut ByteTrackConfig {
        &mut self.config
    }

    /// Read the underlying track store.  Used by state-snapshot.
    pub fn store(&self) -> &TrackStore {
        &self.store
    }

    /// Mutable borrow of the track store.  Used by state-restore
    /// to push hydrated tracks + rewind the ID counter; per-push
    /// mutation should go through [`Self::step`] instead.
    pub fn store_mut(&mut self) -> &mut TrackStore {
        &mut self.store
    }

    /// Advance one frame.  Returns one [`ByteTrackOutput`] per
    /// track that got a hit this frame (confirmed OR tentative).
    /// Lost tracks stay in the store waiting for a re-hit but
    /// do not appear in output.
    pub fn step(&mut self, observations: &[Observation]) -> Vec<ByteTrackOutput> {
        // Predict every track forward.
        for t in self.store.tracks_mut() {
            t.predict();
        }

        // Split observations into high/low bands.
        let mut high: Vec<usize> = Vec::new();
        let mut low: Vec<usize> = Vec::new();
        for (i, obs) in observations.iter().enumerate() {
            if obs.score >= self.config.high_thresh {
                high.push(i);
            } else if obs.score >= self.config.low_thresh {
                low.push(i);
            }
            // Below low_thresh: dropped entirely.
        }

        // Pass 1: match every active track against high-band
        // detections.
        let (matched_h, unmatched_tracks_after_h, unmatched_high) =
            self.match_observations(observations, &high, &self.active_track_indices());
        // Update matched high pairs.
        for &(t_idx, o_idx) in &matched_h {
            let obs = &observations[o_idx];
            self.store.tracks_mut()[t_idx].update_with_hit(
                &obs.bbox,
                &obs.label,
                obs.score,
                self.config.min_hits,
            );
        }

        // Pass 2: match unmatched tracks (from pass 1) against
        // low-band detections.  Only Confirmed/Lost tracks
        // participate — Tentative tracks that couldn't confirm on
        // pass 1 don't get a low-quality save.
        let pass2_tracks: Vec<usize> = unmatched_tracks_after_h
            .iter()
            .filter(|&&t_idx| {
                !matches!(
                    self.store.tracks()[t_idx].state,
                    TrackState::Tentative
                )
            })
            .copied()
            .collect();
        let (matched_l, _unmatched_tracks_final, _unmatched_low) =
            self.match_observations(observations, &low, &pass2_tracks);
        for &(t_idx, o_idx) in &matched_l {
            let obs = &observations[o_idx];
            self.store.tracks_mut()[t_idx].update_with_hit(
                &obs.bbox,
                &obs.label,
                obs.score,
                self.config.min_hits,
            );
        }

        // Every track still unmatched after both passes: miss.
        // Include tentative-unmatched (which purge kills).
        let matched_final_track_idxs: std::collections::HashSet<usize> =
            unmatched_tracks_after_h.iter().copied().collect();
        let matched_after_pass2: std::collections::HashSet<usize> =
            matched_l.iter().map(|(t, _)| *t).collect();
        let final_unmatched: Vec<usize> = matched_final_track_idxs
            .into_iter()
            .filter(|t| !matched_after_pass2.contains(t))
            .collect();
        // Also include tentative tracks that pass2 didn't touch.
        let tentative_unmatched: Vec<usize> = unmatched_tracks_after_h
            .iter()
            .filter(|&&t_idx| {
                matches!(
                    self.store.tracks()[t_idx].state,
                    TrackState::Tentative
                )
            })
            .copied()
            .collect();
        for t_idx in final_unmatched.iter().chain(tentative_unmatched.iter()) {
            self.store.tracks_mut()[*t_idx].update_with_miss();
        }
        // Track indices that got a hit this step (for output +
        // dedup on the tentative pass).
        let mut hit_track_idxs: std::collections::HashSet<usize> = matched_h
            .iter()
            .chain(matched_l.iter())
            .map(|(t, _)| *t)
            .collect();

        // Birth: unmatched high-band detections become new
        // tracks.
        for &o_idx in &unmatched_high {
            let obs = &observations[o_idx];
            let _new_id = self
                .store
                .create_track(obs.label.clone(), &obs.bbox, obs.score);
            // The just-created track is the last in the store.
            let idx = self.store.len() - 1;
            // Newly-born tracks start with hits=1.  If
            // `min_hits <= 1`, that one hit is enough to promote
            // to Confirmed immediately; otherwise it stays
            // Tentative until it accumulates the required hits.
            if self.config.min_hits <= 1 {
                self.store.tracks_mut()[idx].state = TrackState::Confirmed;
            }
            hit_track_idxs.insert(idx);
        }

        // Build output before purging so we still see the tracks
        // that hit this frame.  Confirmed OR Tentative are
        // eligible for output.
        let mut output: Vec<ByteTrackOutput> = Vec::new();
        for (idx, t) in self.store.tracks().iter().enumerate() {
            if !hit_track_idxs.contains(&idx) {
                continue;
            }
            if !matches!(t.state, TrackState::Confirmed | TrackState::Tentative) {
                continue;
            }
            output.push(ByteTrackOutput {
                id: t.id,
                label: t.label.clone(),
                score: t.last_score.unwrap_or(0.0),
                bbox: t.bbox(),
            });
        }

        // Purge dead tracks.
        self.store.purge(self.config.max_age);

        output
    }

    /// Return the indices (in the store's tracks vec) of tracks
    /// eligible to be matched this step — i.e., not Removed.
    fn active_track_indices(&self) -> Vec<usize> {
        self.store
            .tracks()
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                if matches!(t.state, TrackState::Removed) {
                    None
                } else {
                    Some(i)
                }
            })
            .collect()
    }

    /// Match a set of track indices against a set of observation
    /// indices via Hungarian on 1 - IoU.  Returns `(matched
    /// pairs, unmatched tracks, unmatched observations)`.
    fn match_observations(
        &self,
        observations: &[Observation],
        obs_idxs: &[usize],
        track_idxs: &[usize],
    ) -> (Vec<(usize, usize)>, Vec<usize>, Vec<usize>) {
        if obs_idxs.is_empty() || track_idxs.is_empty() {
            return (Vec::new(), track_idxs.to_vec(), obs_idxs.to_vec());
        }
        // Build cost matrix: rows = tracks, cols = observations.
        // Cost = 1 - IoU when IoU >= threshold, else a sentinel
        // large enough that Hungarian never picks it.
        let sentinel = 100.0f32;
        let mut cost = vec![vec![sentinel; obs_idxs.len()]; track_idxs.len()];
        for (i, &t_idx) in track_idxs.iter().enumerate() {
            let track_bbox = self.store.tracks()[t_idx].bbox();
            for (j, &o_idx) in obs_idxs.iter().enumerate() {
                let obs_bbox = &observations[o_idx].bbox;
                let iou = track_bbox.iou(obs_bbox);
                if iou >= self.config.match_iou_thresh {
                    cost[i][j] = 1.0 - iou;
                }
            }
        }
        let pairs = hungarian(&cost);
        let mut matched: Vec<(usize, usize)> = Vec::new();
        let mut matched_tracks: std::collections::HashSet<usize> =
            std::collections::HashSet::new();
        let mut matched_obs: std::collections::HashSet<usize> =
            std::collections::HashSet::new();
        for (i, j) in pairs {
            if cost[i][j] >= sentinel {
                continue; // sentinel pair — reject
            }
            let t_idx = track_idxs[i];
            let o_idx = obs_idxs[j];
            matched.push((t_idx, o_idx));
            matched_tracks.insert(t_idx);
            matched_obs.insert(o_idx);
        }
        let unmatched_tracks: Vec<usize> = track_idxs
            .iter()
            .copied()
            .filter(|t| !matched_tracks.contains(t))
            .collect();
        let unmatched_obs: Vec<usize> = obs_idxs
            .iter()
            .copied()
            .filter(|o| !matched_obs.contains(o))
            .collect();
        (matched, unmatched_tracks, unmatched_obs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(label: &str, score: f32, x: f32, y: f32, w: f32, h: f32) -> Observation {
        Observation {
            bbox: BBox::xywh(x, y, w, h),
            score,
            label: label.into(),
        }
    }

    #[test]
    fn empty_first_step_creates_new_tracks_from_high_conf() {
        let mut bt = ByteTrack::new(ByteTrackConfig::default());
        let out = bt.step(&[obs("person", 0.9, 0.0, 0.0, 10.0, 10.0)]);
        // Tentative track is created + emits output.
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].label, "person");
        assert_eq!(bt.len(), 1);
    }

    #[test]
    fn same_object_across_frames_keeps_stable_id() {
        let mut bt = ByteTrack::new(ByteTrackConfig::default());
        // 5 frames of the same object moving right by 1 pixel
        // each.  Well within IoU threshold.
        let mut last_id: Option<u64> = None;
        for i in 0..5 {
            let out = bt.step(&[obs("person", 0.9, i as f32, 0.0, 10.0, 10.0)]);
            assert_eq!(out.len(), 1);
            match last_id {
                None => last_id = Some(out[0].id),
                Some(id) => assert_eq!(out[0].id, id),
            }
        }
    }

    #[test]
    fn distinct_objects_get_distinct_ids() {
        let mut bt = ByteTrack::new(ByteTrackConfig::default());
        let out = bt.step(&[
            obs("person", 0.9, 0.0, 0.0, 10.0, 10.0),
            obs("dog", 0.9, 100.0, 100.0, 10.0, 10.0),
        ]);
        assert_eq!(out.len(), 2);
        assert_ne!(out[0].id, out[1].id);
    }

    #[test]
    fn brief_occlusion_recovers_same_id() {
        let mut cfg = ByteTrackConfig::default();
        cfg.min_hits = 1; // confirm immediately for the test
        let mut bt = ByteTrack::new(cfg);
        // Frame 1: object at (0,0).  Confirmed after 1 hit.
        let out1 = bt.step(&[obs("person", 0.9, 0.0, 0.0, 10.0, 10.0)]);
        let id = out1[0].id;
        // Frame 2: object missing (no detections at all).
        // Track goes Lost.
        let out2 = bt.step(&[]);
        assert!(out2.is_empty());
        // Frame 3: object reappears.  With Kalman prediction and
        // enough IoU, ByteTrack recovers the same ID.
        let out3 = bt.step(&[obs("person", 0.9, 1.0, 0.0, 10.0, 10.0)]);
        assert_eq!(out3.len(), 1);
        assert_eq!(out3[0].id, id);
    }

    #[test]
    fn low_confidence_alone_does_not_create_new_track() {
        let mut bt = ByteTrack::new(ByteTrackConfig::default());
        // Only a low-band detection with no active tracks →
        // pass 1 empty (no high-band), pass 2 has nothing to
        // match against, no birth.
        let out = bt.step(&[obs("person", 0.2, 0.0, 0.0, 10.0, 10.0)]);
        assert!(out.is_empty());
        assert_eq!(bt.len(), 0);
    }

    #[test]
    fn low_confidence_can_rescue_a_track() {
        let mut cfg = ByteTrackConfig::default();
        cfg.min_hits = 1;
        let mut bt = ByteTrack::new(cfg);
        // Establish a confirmed track.
        bt.step(&[obs("person", 0.9, 0.0, 0.0, 10.0, 10.0)]);
        // Only a low-confidence detection this frame — but it
        // overlaps the predicted track → ByteTrack's pass-2
        // rescues it.
        let out = bt.step(&[obs("person", 0.2, 1.0, 0.0, 10.0, 10.0)]);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn max_age_purges_lost_tracks() {
        let mut cfg = ByteTrackConfig::default();
        cfg.min_hits = 1;
        cfg.max_age = 3;
        let mut bt = ByteTrack::new(cfg);
        bt.step(&[obs("person", 0.9, 0.0, 0.0, 10.0, 10.0)]);
        for _ in 0..4 {
            bt.step(&[]); // 4 empty frames > max_age = 3
        }
        assert!(bt.is_empty());
    }

    #[test]
    fn reset_wipes_state() {
        let mut bt = ByteTrack::new(ByteTrackConfig::default());
        bt.step(&[obs("person", 0.9, 0.0, 0.0, 10.0, 10.0)]);
        assert!(!bt.is_empty());
        bt.reset();
        assert!(bt.is_empty());
        // Fresh ID counter after reset.
        let out = bt.step(&[obs("person", 0.9, 0.0, 0.0, 10.0, 10.0)]);
        assert_eq!(out[0].id, 1);
    }

    #[test]
    fn hungarian_matches_the_correct_track_when_two_objects_cross() {
        // Two objects moving toward each other; verify ID
        // stability.
        let mut cfg = ByteTrackConfig::default();
        cfg.min_hits = 1;
        let mut bt = ByteTrack::new(cfg);
        // Frame 1: A at x=0, B at x=100.
        let out1 = bt.step(&[
            obs("p", 0.9, 0.0, 0.0, 10.0, 10.0),
            obs("p", 0.9, 100.0, 0.0, 10.0, 10.0),
        ]);
        // Establish which ID belongs to which starting position.
        let (id_a, id_b) = if out1[0].bbox.x < out1[1].bbox.x {
            (out1[0].id, out1[1].id)
        } else {
            (out1[1].id, out1[0].id)
        };
        // Frame 2: they move 5 pixels toward each other.
        let out2 = bt.step(&[
            obs("p", 0.9, 5.0, 0.0, 10.0, 10.0),
            obs("p", 0.9, 95.0, 0.0, 10.0, 10.0),
        ]);
        let (id_a2, id_b2) = if out2[0].bbox.x < out2[1].bbox.x {
            (out2[0].id, out2[1].id)
        } else {
            (out2[1].id, out2[0].id)
        };
        assert_eq!(id_a, id_a2);
        assert_eq!(id_b, id_b2);
    }

    #[test]
    fn tentative_track_dies_if_first_frame_alone() {
        let mut cfg = ByteTrackConfig::default();
        cfg.min_hits = 3;
        let mut bt = ByteTrack::new(cfg);
        // Frame 1: one tentative track.
        bt.step(&[obs("person", 0.9, 0.0, 0.0, 10.0, 10.0)]);
        // Frame 2: no detections.  Tentative track misses; purge
        // removes it.
        bt.step(&[]);
        assert!(bt.is_empty());
    }

    #[test]
    fn output_omits_lost_tracks_that_did_not_hit() {
        let mut cfg = ByteTrackConfig::default();
        cfg.min_hits = 1;
        let mut bt = ByteTrack::new(cfg);
        bt.step(&[obs("person", 0.9, 0.0, 0.0, 10.0, 10.0)]);
        // Confirmed; frame 2 misses.  Output empty even though
        // the track still exists in the store (Lost state).
        let out = bt.step(&[]);
        assert!(out.is_empty());
        assert_eq!(bt.len(), 1);
    }
}
