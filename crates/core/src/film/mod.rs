//! The director layer: a YAML manifest becomes a finished film.
//!
//! 1. **plates** (images, no credits): a portrait per character, an anchor per set, an angle per
//!    set view (made *from* the anchor, never independently), a sheet per prop;
//! 2. **keyframes** (images, no credits): each shot's first frame, composed from its plates as
//!    references, in 1–4 candidates;
//! 3. **the gate**: a person picks one candidate per shot (`gf film pick`, `review.html`);
//! 4. **clips** (credits): image-to-video from each picked keyframe, priced and capped first;
//! 5. **cut** and **qa** (local ffmpeg).
//!
//! [`manifest`] validates the file, [`compose`] assembles prompts and lints, [`graph`] hashes
//! inputs so a re-run redoes only what changed, [`state`] records outputs, [`run`] drives Flow,
//! [`cut`] and [`review`] produce the local outputs.

mod assemble;
pub mod backend;
mod clips;
pub mod compose;
pub mod cut;
pub mod graph;
pub mod manifest;
pub mod review;
pub mod run;
#[cfg(test)]
mod scenarios;
pub mod score;
pub mod state;
