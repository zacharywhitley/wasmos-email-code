//! The six intent-level verbs.  One module per verb; each
//! module owns its builder + delegation glue.

pub mod classify;
pub mod detect;
pub mod embed;
pub mod generate;
pub mod track_hands;
pub mod transcribe;
