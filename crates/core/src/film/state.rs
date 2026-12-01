//! The film's state file: what each node produced, under which input hash.
//!
//! `<work dir>/state.json` is rewritten atomically (temporary file, then rename) after every node,
//! so an interrupted run resumes where it stopped. A clip's state is written **before** its
//! billable submit (`sending`) and right after Flow accepts it (`submitted`): whatever happens in
//! between, the next run finds the clip there and never sends it again on its own.

use std::{
    collections::BTreeMap,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use gflow_wire::{MediaId, ProjectId};
use serde::{Deserialize, Serialize};
use tokio::fs;

use crate::{
    GfError, Result,
    flow::VideoJob,
    profile::{create_private_dir, write_private},
};

/// The state format version.
const VERSION: u32 = 1;
/// Largest state file read.
const MAX_STATE_BYTES: u64 = 16 * 1024 * 1024;
/// The state file's name inside the work directory.
pub const STATE_FILE: &str = "state.json";
/// The lock file's name inside the work directory.
const LOCK_FILE: &str = ".lock";

/// Everything a film has produced.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilmState {
    /// The format version.
    pub version: u32,
    /// The Flow project the film's media live in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    /// Plates by node name (`cast:chen`).
    #[serde(default)]
    pub plates: BTreeMap<String, Plate>,
    /// Keyframe candidates by shot id.
    #[serde(default)]
    pub keys: BTreeMap<String, Keyframes>,
    /// Clips by shot id.
    #[serde(default)]
    pub clips: BTreeMap<String, Clip>,
    /// The last cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut: Option<Cut>,
    /// The composed score.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<ScoreTake>,
}

/// A score composed for the cut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoreTake {
    /// The input hash (model, prompt, take) it was composed from.
    pub hash: String,
    /// The fitted track, relative to the work directory.
    pub path: PathBuf,
    /// Lyria's original track, relative to the work directory.
    pub original: PathBuf,
}

/// A plate in the project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plate {
    /// The input hash it was made from.
    pub hash: String,
    /// Its media id in the project.
    pub media_id: MediaId,
    /// The local image (relative to the work directory, or to the manifest for a provided one).
    pub path: PathBuf,
}

/// A shot's keyframe candidates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Keyframes {
    /// The input hash they were made from.
    pub hash: String,
    /// The candidates, in order (`film pick` numbers them from 1).
    pub candidates: Vec<Candidate>,
    /// The picked candidate, 1-based.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picked: Option<u8>,
}

impl Keyframes {
    /// The picked candidate.
    #[must_use]
    pub fn picked(&self) -> Option<&Candidate> {
        self.picked
            .and_then(|n| self.candidates.get(usize::from(n).checked_sub(1)?))
    }
}

/// One keyframe candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    /// Its media id in the project.
    pub media_id: MediaId,
    /// The local image, relative to the work directory.
    pub path: PathBuf,
}

/// A shot's clip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Clip {
    /// The input hash it was requested with.
    pub hash: String,
    /// Where it stands.
    pub stage: ClipStage,
}

/// Where a clip stands. Only [`ClipStage::Done`] is final; the others are resolved by the next run
/// (`Submitted`: wait for it) or by the author (`Sending`, `Indeterminate`, `Failed`: check the
/// project, then `--redo clip:<shot>`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "state")]
#[allow(
    clippy::large_enum_variant,
    reason = "persisted state, a handful per film; boxing would buy nothing"
)]
pub enum ClipStage {
    /// The submit was about to be sent when the run stopped: it may have reached Flow.
    Sending,
    /// Flow accepted it; it is rendering, or done and not fully collected yet.
    Submitted {
        /// The job.
        job: VideoJob,
        /// The downloaded clip, once collected (relative to the work directory).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<PathBuf>,
        /// What the job cost, once settled.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        charged: Option<i64>,
        /// The requested 1080p export, so a resumed run waits for it instead of asking again.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        export: Option<VideoJob>,
    },
    /// Collected.
    Done {
        /// The generation record.
        record_id: String,
        /// The local clip, relative to the work directory.
        path: PathBuf,
        /// The 1080p export, relative to the work directory.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upscaled: Option<PathBuf>,
        /// The quoted price.
        credits: u64,
        /// What the balance moved by while it rendered.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        charged: Option<i64>,
    },
    /// Flow failed the generation.
    Failed {
        /// The generation record.
        record_id: String,
        /// Flow's reason.
        message: String,
    },
    /// The submit was sent and its outcome is unknown.
    Indeterminate {
        /// Why.
        cause: String,
    },
}

/// The last assembled cut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cut {
    /// The input hash it was assembled from.
    pub hash: String,
    /// The file, relative to the work directory.
    pub path: PathBuf,
}

impl FilmState {
    /// Read the state in `dir` (an empty state when there is none yet).
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] for a malformed or newer state file; I/O errors.
    pub async fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(STATE_FILE);
        let meta = match fs::metadata(&path).await {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok(Self {
                    version: VERSION,
                    ..Self::default()
                });
            }
            Err(e) => return Err(GfError::io(format!("reading {}", path.display()))(e)),
        };
        if meta.len() > MAX_STATE_BYTES {
            return Err(GfError::Usage(format!(
                "{} is larger than 16 MiB",
                path.display()
            )));
        }
        let bytes = fs::read(&path)
            .await
            .map_err(GfError::io(format!("reading {}", path.display())))?;
        let state: Self = serde_json::from_slice(&bytes)
            .map_err(|e| GfError::Usage(format!("{}: {e}", path.display())))?;
        if state.version != VERSION {
            return Err(GfError::Usage(format!(
                "{} has format {}; this gf reads {VERSION}",
                path.display(),
                state.version
            )));
        }
        Ok(state)
    }

    /// Write the state into `dir` atomically.
    ///
    /// # Errors
    ///
    /// I/O errors.
    pub async fn save(&self, dir: &Path) -> Result<()> {
        create_private_dir(dir).await?;
        let body = serde_json::to_vec_pretty(self)
            .map_err(|e| GfError::Usage(format!("encoding the film state: {e}")))?;
        // Synced before the rename: a `sending` marker must survive a power loss.
        write_private(&dir.join(STATE_FILE), &body).await
    }
}

/// An exclusive lock on a film's work directory, held by every command that changes its state:
/// two runs on one film would otherwise both submit the same clip. Released on drop (and by the
/// OS when the process ends).
#[derive(Debug)]
pub struct FilmLock {
    #[allow(
        clippy::disallowed_types,
        reason = "advisory locks (File::try_lock) exist only on std's File; the lock is taken \
                  without blocking"
    )]
    _file: std::fs::File,
}

impl FilmLock {
    /// Lock `dir` (created when missing).
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] when another gf command holds the film; I/O errors.
    pub async fn acquire(dir: &Path) -> Result<Self> {
        create_private_dir(dir).await?;
        let path = dir.join(LOCK_FILE);
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .await
            .map_err(GfError::io(format!("opening {}", path.display())))?
            .into_std()
            .await;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(std::fs::TryLockError::WouldBlock) => Err(GfError::Usage(format!(
                "another gf command is working on this film ({}); wait for it to finish",
                dir.display()
            ))),
            Err(std::fs::TryLockError::Error(e)) => {
                Err(GfError::io(format!("locking {}", path.display()))(e))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::Quote;

    const M: &str = "33333333-3333-4333-8333-333333333333";
    const P: &str = "22222222-2222-4222-8222-222222222222";

    #[tokio::test]
    async fn test_should_round_trip_and_start_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let empty = FilmState::load(dir.path()).await.expect("load");
        assert_eq!(empty.version, VERSION);
        let mut state = empty;
        state.project = Some(P.parse().expect("id"));
        state.keys.insert(
            "s01".into(),
            Keyframes {
                hash: "h".into(),
                candidates: vec![Candidate {
                    media_id: M.parse().expect("id"),
                    path: "keys/s01-1.jpg".into(),
                }],
                picked: Some(1),
            },
        );
        state.clips.insert(
            "s01".into(),
            Clip {
                hash: "c".into(),
                stage: ClipStage::Submitted {
                    job: VideoJob {
                        request: "R".into(),
                        project: P.parse().expect("id"),
                        record_id: "W".into(),
                        media_id: None,
                        quote: Quote {
                            wire_key: "macaron_cookie_i2v_4s_360p".into(),
                            credits: 4,
                            tier: 3,
                        },
                        balance_before: 100,
                        balance_after_submit: None,
                    },
                    path: None,
                    charged: None,
                    export: None,
                },
            },
        );
        state.save(dir.path()).await.expect("save");
        let back = FilmState::load(dir.path()).await.expect("load");
        assert_eq!(back, state);
        assert_eq!(
            back.keys
                .get("s01")
                .and_then(Keyframes::picked)
                .map(|c| c.media_id.as_str()),
            Some(M)
        );
        let raw = tokio::fs::read_to_string(dir.path().join(STATE_FILE))
            .await
            .expect("read");
        assert!(raw.contains("\"state\": \"submitted\""), "{raw}");
    }

    #[tokio::test]
    async fn test_should_refuse_a_newer_format() {
        let dir = tempfile::tempdir().expect("tempdir");
        tokio::fs::write(dir.path().join(STATE_FILE), r#"{"version": 9}"#)
            .await
            .expect("write");
        assert!(matches!(
            FilmState::load(dir.path()).await,
            Err(GfError::Usage(_))
        ));
    }

    #[tokio::test]
    async fn test_should_lock_a_film_exclusively() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = FilmLock::acquire(dir.path()).await.expect("lock");
        assert!(matches!(
            FilmLock::acquire(dir.path()).await,
            Err(GfError::Usage(_))
        ));
        drop(first);
        FilmLock::acquire(dir.path()).await.expect("relock");
    }

    #[test]
    fn test_should_ignore_an_out_of_range_pick() {
        let keys = Keyframes {
            hash: "h".into(),
            candidates: vec![],
            picked: Some(3),
        };
        assert!(keys.picked().is_none());
    }
}
