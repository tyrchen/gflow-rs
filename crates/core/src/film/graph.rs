//! The film's build graph: the input hash of every node, and where each node stands.
//!
//! A node's hash covers everything that decides its output: its assembled prompt, the model and
//! aspect, and the **outputs** (media ids) of the nodes it is made from. Changing one shot's
//! action therefore changes only that shot's keyframe and clip hashes; changing a character's
//! sheet changes that plate and every keyframe and clip that uses it.

use std::{
    collections::BTreeMap,
    fmt::{self, Write as _},
};

use gflow_wire::rpc::{ImageAspect, VideoAspect};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::fs;

use super::{
    compose::{
        FILM_IMAGE_MODEL, Node, clip_prompt, keyframe_prompt, plate_nodes, plate_prompt,
        shot_references,
    },
    manifest::{Film, PlateSource, Shot},
    state::{ClipStage, FilmState, Keyframes, Plate},
};
use crate::{GfError, Result};

/// The hex SHA-256 of length-prefixed parts (the first 128 bits: a cache key, not a signature).
#[must_use]
pub fn digest(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    hex(hasher.finalize().get(..16).unwrap_or_default())
}

/// Lower-case hex.
fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

/// The image aspect a node is generated at: the film's for sets, angles and keyframes; portrait
/// for a full-length character; square for a prop.
#[must_use]
pub const fn image_aspect(node: &Node, film_aspect: VideoAspect) -> ImageAspect {
    match node {
        Node::Cast(_) => ImageAspect::Portrait,
        Node::Prop(_) => ImageAspect::Square,
        Node::Set(_) | Node::Angle(..) | Node::Key(_) | Node::Clip(_) => match film_aspect {
            VideoAspect::Portrait => ImageAspect::Portrait,
            _ => ImageAspect::Landscape,
        },
    }
}

/// Where a node stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    /// Made from the current inputs.
    Ready,
    /// Made, but its inputs changed since.
    Stale,
    /// Not made yet.
    Missing,
    /// Waits for a node it is made from.
    Blocked,
    /// Keyframes made; none picked yet.
    Unpicked,
    /// Keyframes made and one picked.
    Picked,
    /// A clip submit may have reached Flow when the run stopped: check the project.
    Sending,
    /// A clip is rendering.
    Submitted,
    /// A clip submit's outcome is unknown: check the project.
    Indeterminate,
    /// Flow failed the clip.
    Failed,
}

impl Status {
    /// Whether the node is made from its current inputs (a lint warning about it is moot).
    #[must_use]
    pub const fn is_made(self) -> bool {
        matches!(self, Self::Ready | Self::Unpicked | Self::Picked)
    }

    /// The status as `film status` prints it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Stale => "stale",
            Self::Missing => "missing",
            Self::Blocked => "blocked",
            Self::Unpicked => "unpicked",
            Self::Picked => "picked",
            Self::Sending => "sending",
            Self::Submitted => "submitted",
            Self::Indeterminate => "indeterminate",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One node's status line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeStatus {
    /// The node.
    pub node: String,
    /// Where it stands.
    pub status: Status,
}

/// A film's graph over its current inputs.
#[derive(Debug)]
pub struct Graph<'a> {
    film: &'a Film,
    /// The content hash of every author-provided plate image.
    uploads: BTreeMap<Node, String>,
}

impl<'a> Graph<'a> {
    /// Hash the author-provided images and build the graph.
    ///
    /// # Errors
    ///
    /// I/O errors reading a provided image.
    pub async fn new(film: &'a Film) -> Result<Self> {
        let mut uploads = BTreeMap::new();
        for node in plate_nodes(film) {
            if let Some(path) = plate_source(film, &node).and_then(PlateSource::image) {
                let bytes = fs::read(&path)
                    .await
                    .map_err(GfError::io(format!("reading {}", path.display())))?;
                uploads.insert(node, hex(&Sha256::digest(&bytes)));
            }
        }
        Ok(Self { film, uploads })
    }

    /// The film.
    #[must_use]
    pub const fn film(&self) -> &'a Film {
        self.film
    }

    /// Whether a plate is an author-provided image (uploaded, not generated).
    #[must_use]
    pub fn is_upload(&self, node: &Node) -> bool {
        self.uploads.contains_key(node)
    }

    /// A plate's input hash; `None` while the plate it is made from (an angle's anchor) is not
    /// current.
    #[must_use]
    pub fn plate_hash(&self, node: &Node, state: &FilmState) -> Option<String> {
        if let Some(sha) = self.uploads.get(node) {
            return Some(digest(&["upload", &node.to_string(), sha]));
        }
        let prompt = plate_prompt(self.film, node)?;
        let aspect = format!("{:?}", image_aspect(node, self.film.aspect));
        let node_name = node.to_string();
        let mut parts = vec![
            "plate",
            node_name.as_str(),
            prompt.as_str(),
            FILM_IMAGE_MODEL.wire_key(),
            aspect.as_str(),
        ];
        let anchor;
        if let Node::Angle(set, _) = node {
            anchor = self.current_plate(&Node::Set(set.clone()), state)?;
            parts.push(anchor.media_id.as_str());
        }
        Some(digest(&parts))
    }

    /// A plate made from the current inputs.
    #[must_use]
    pub fn current_plate<'s>(&self, node: &Node, state: &'s FilmState) -> Option<&'s Plate> {
        let plate = state.plates.get(&node.to_string())?;
        (Some(&plate.hash) == self.plate_hash(node, state).as_ref()).then_some(plate)
    }

    /// A shot's keyframe input hash; `None` while one of its plates is not current.
    #[must_use]
    pub fn key_hash(&self, shot: &Shot, state: &FilmState) -> Option<String> {
        let references = shot_references(shot)
            .iter()
            .map(|r| self.current_plate(r, state).map(|p| p.media_id.to_string()))
            .collect::<Option<Vec<_>>>()?;
        let prompt = keyframe_prompt(self.film, shot);
        let candidates = shot.candidates.to_string();
        let aspect = self.film.aspect.as_str();
        let mut parts = vec!["key", prompt.as_str(), candidates.as_str(), aspect];
        parts.extend(references.iter().map(String::as_str));
        Some(digest(&parts))
    }

    /// A shot's keyframes made from the current inputs.
    #[must_use]
    pub fn current_keys<'s>(&self, shot: &Shot, state: &'s FilmState) -> Option<&'s Keyframes> {
        let keys = state.keys.get(shot.id.as_str())?;
        (Some(&keys.hash) == self.key_hash(shot, state).as_ref()).then_some(keys)
    }

    /// A shot's clip input hash; `None` until its current keyframes have a pick.
    #[must_use]
    pub fn clip_hash(&self, shot: &Shot, state: &FilmState) -> Option<String> {
        let picked = self.current_keys(shot, state)?.picked()?;
        let prompt = clip_prompt(self.film, shot);
        let key = shot.spec.wire_key();
        Some(digest(&[
            "clip",
            prompt.as_str(),
            picked.media_id.as_str(),
            key.as_str(),
            self.film.aspect.as_str(),
        ]))
    }

    /// Where every node stands, in build order.
    #[must_use]
    pub fn status(&self, state: &FilmState) -> Vec<NodeStatus> {
        let plates = plate_nodes(self.film).into_iter().map(|node| {
            let status = match (
                state.plates.get(&node.to_string()),
                self.plate_hash(&node, state),
            ) {
                (_, None) => Status::Blocked,
                (Some(p), Some(h)) if p.hash == h => Status::Ready,
                (Some(_), Some(_)) => Status::Stale,
                (None, Some(_)) => Status::Missing,
            };
            NodeStatus {
                node: node.to_string(),
                status,
            }
        });
        let keys = self.film.shots.iter().map(|shot| {
            let status = match (state.keys.get(shot.id.as_str()), self.key_hash(shot, state)) {
                (_, None) => Status::Blocked,
                (Some(k), Some(h)) if k.hash == h => {
                    if k.picked().is_some() {
                        Status::Picked
                    } else {
                        Status::Unpicked
                    }
                }
                (Some(_), Some(_)) => Status::Stale,
                (None, Some(_)) => Status::Missing,
            };
            NodeStatus {
                node: Node::Key(shot.id.clone()).to_string(),
                status,
            }
        });
        let clips = self.film.shots.iter().map(|shot| NodeStatus {
            node: Node::Clip(shot.id.clone()).to_string(),
            status: self.clip_status(shot, state),
        });
        plates.chain(keys).chain(clips).collect()
    }

    /// Where a shot's clip stands.
    #[must_use]
    pub fn clip_status(&self, shot: &Shot, state: &FilmState) -> Status {
        let hash = self.clip_hash(shot, state);
        match state.clips.get(shot.id.as_str()) {
            Some(clip) => match &clip.stage {
                ClipStage::Sending => Status::Sending,
                ClipStage::Submitted { .. } => Status::Submitted,
                ClipStage::Indeterminate { .. } => Status::Indeterminate,
                ClipStage::Failed { .. } => Status::Failed,
                ClipStage::Done { .. } if hash.as_ref() == Some(&clip.hash) => Status::Ready,
                // Made from older inputs, and the current ones are complete (a new keyframe is
                // picked): it can be made again.
                ClipStage::Done { .. } if hash.is_some() => Status::Stale,
                // Made from older inputs, and the current keyframes still need a pick.
                ClipStage::Done { .. } => Status::Blocked,
            },
            None if hash.is_some() => Status::Missing,
            None => Status::Blocked,
        }
    }
}

fn plate_source<'f>(film: &'f Film, node: &Node) -> Option<&'f PlateSource> {
    match node {
        Node::Cast(id) => film.cast_member(id).map(|c| &c.source),
        Node::Set(id) => film.set(id).map(|s| &s.source),
        Node::Prop(id) => film.props.iter().find(|p| &p.id == id).map(|p| &p.source),
        Node::Angle(..) | Node::Key(_) | Node::Clip(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::film::{
        manifest::tests::{SAMPLE, film_from, sample},
        state::{Candidate, Clip},
    };

    const M1: &str = "33333333-3333-4333-8333-333333333331";
    const M2: &str = "33333333-3333-4333-8333-333333333332";

    fn made(graph: &Graph<'_>, state: &mut FilmState, node: &str, media: &str) {
        let node: Node = node.parse().expect("node");
        let hash = graph.plate_hash(&node, state).expect("hash");
        state.plates.insert(
            node.to_string(),
            Plate {
                hash,
                media_id: media.parse().expect("id"),
                path: "p.jpg".into(),
            },
        );
    }

    fn status_of(graph: &Graph<'_>, state: &FilmState, node: &str) -> Status {
        graph
            .status(state)
            .into_iter()
            .find(|s| s.node == node)
            .map(|s| s.status)
            .expect("node")
    }

    #[tokio::test]
    async fn test_should_track_dependencies_through_hashes() {
        let film = sample();
        let graph = Graph::new(&film).await.expect("graph");
        let mut state = FilmState::default();
        assert_eq!(
            status_of(&graph, &state, "angle:shop/bench"),
            Status::Blocked
        );
        assert_eq!(status_of(&graph, &state, "set:shop"), Status::Missing);
        made(&graph, &mut state, "set:shop", M1);
        assert_eq!(
            status_of(&graph, &state, "angle:shop/bench"),
            Status::Missing
        );
        made(&graph, &mut state, "angle:shop/bench", M2);
        made(&graph, &mut state, "cast:chen", M1);
        made(&graph, &mut state, "prop:watch", M2);
        let s1 = film.shot("s01").expect("s01");
        let key = graph.key_hash(s1, &state).expect("key hash");
        state.keys.insert(
            "s01".into(),
            Keyframes {
                hash: key,
                candidates: vec![Candidate {
                    media_id: M1.parse().expect("id"),
                    path: "k.jpg".into(),
                }],
                picked: None,
            },
        );
        assert_eq!(status_of(&graph, &state, "key:s01"), Status::Unpicked);
        assert_eq!(status_of(&graph, &state, "clip:s01"), Status::Blocked);
        if let Some(k) = state.keys.get_mut("s01") {
            k.picked = Some(1);
        }
        let clip = graph.clip_hash(s1, &state).expect("clip hash");
        state.clips.insert(
            "s01".into(),
            Clip {
                hash: clip,
                stage: ClipStage::Done {
                    record_id: "W".into(),
                    path: "c.mp4".into(),
                    upscaled: None,
                    credits: 4,
                    charged: Some(4),
                },
            },
        );
        assert_eq!(status_of(&graph, &state, "clip:s01"), Status::Ready);

        // Re-made anchor: the angle goes stale, s02's keyframe (on the angle) is blocked, and
        // s01 (on the anchor) goes stale with its clip.
        made(&graph, &mut state, "set:shop", M2);
        assert_eq!(status_of(&graph, &state, "angle:shop/bench"), Status::Stale);
        assert_eq!(status_of(&graph, &state, "key:s02"), Status::Blocked);
        assert_eq!(status_of(&graph, &state, "key:s01"), Status::Stale);
        // Its keyframes must be made and picked again before the clip can be redone.
        assert_eq!(status_of(&graph, &state, "clip:s01"), Status::Blocked);
    }

    #[tokio::test]
    async fn test_should_change_only_the_edited_shot() {
        let film = sample();
        let edited = film_from(&SAMPLE.replace("tweezers lift a gear", "tweezers drop a gear"));
        let (g1, g2) = (
            Graph::new(&film).await.expect("g"),
            Graph::new(&edited).await.expect("g"),
        );
        let mut state = FilmState::default();
        for (node, media) in [
            ("set:shop", M1),
            ("angle:shop/bench", M2),
            ("cast:chen", M1),
            ("prop:watch", M2),
        ] {
            made(&g1, &mut state, node, media);
        }
        let (a1, b1) = (film.shot("s01").expect("s"), film.shot("s02").expect("s"));
        let (a2, b2) = (
            edited.shot("s01").expect("s"),
            edited.shot("s02").expect("s"),
        );
        assert_eq!(g1.key_hash(a1, &state), g2.key_hash(a2, &state));
        assert_ne!(g1.key_hash(b1, &state), g2.key_hash(b2, &state));
    }

    #[test]
    fn test_should_length_prefix_digest_parts() {
        assert_ne!(digest(&["ab", "c"]), digest(&["a", "bc"]));
        assert_eq!(digest(&["x"]).len(), 32);
    }
}
