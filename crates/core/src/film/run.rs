//! Driving Flow through a film: plates and keyframes (free), the gate, clips (billed, in
//! [`super::clips`]), the cut (in [`super::assemble`]).
//!
//! Billing rules on top of [`crate::flow`]'s per-request ones:
//!
//! - nothing billable runs without `--yes`, and the whole run is priced from Flow's catalog and
//!   capped by `max_credits` before the first submit;
//! - a clip is recorded as `sending` before its submit and `submitted` right after, so a run that
//!   dies in between leaves a marker the next run refuses to resend on its own;
//! - a submitted clip is only ever waited for, never resubmitted;
//! - clips whose inputs did not change are never regenerated, and `--redo clip:…` only takes effect
//!   in a run that is allowed to spend (`--through clips --yes`);
//! - one command at a time works on a film (an exclusive lock on its work directory).

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::{Path, PathBuf},
    str::FromStr,
    time::Duration,
};

use gflow_wire::{
    MediaId, ProjectId,
    rpc::{ImageReference, ImageRequest},
};
use serde::Serialize;
use tokio::fs;
use tracing::warn;

use super::{
    backend::FilmBackend,
    compose::{
        FILM_IMAGE_MODEL, Node, clip_prompt, keyframe_prompt, plate_nodes, plate_prompt,
        shot_references,
    },
    cut::{CaptionMode, ShotSpan},
    graph::{Graph, NodeStatus, Status, image_aspect},
    manifest::Film,
    state::{Candidate, ClipStage, FilmLock, FilmState, Keyframes, Plate},
};
use crate::{GfError, Result, flow::random_seed, mediakit::MediaKit, qa::QaReport};

/// How far a run goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Stage {
    /// Plates and keyframes (free), then stop at the gate.
    Keys,
    /// Also the clips (credits).
    Clips,
    /// Also the cut and its QA.
    Cut,
}

impl FromStr for Stage {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "keys" => Ok(Self::Keys),
            "clips" => Ok(Self::Clips),
            "cut" => Ok(Self::Cut),
            other => Err(format!("unknown stage {other:?} (keys, clips, cut)")),
        }
    }
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Keys => "keys",
            Self::Clips => "clips",
            Self::Cut => "cut",
        })
    }
}

/// What a run may do.
#[derive(Debug, Clone)]
pub struct RunOptions {
    /// How far to go.
    pub through: Stage,
    /// Spending is approved.
    pub yes: bool,
    /// The most credits the run may spend.
    pub max_credits: u64,
    /// Pick the first candidate of every unpicked shot.
    pub auto_pick: bool,
    /// Send request shapes that were never measured.
    pub allow_unmeasured: bool,
    /// How long to wait for the clips.
    pub timeout: Duration,
    /// Spend only on these shots' clips (empty: every shot). Plates and keyframes are always
    /// made for every shot; the cut needs every clip.
    pub shots: Vec<String>,
    /// Nodes to make again.
    pub redo: Vec<Node>,
}

/// The price of one clip about to be submitted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipQuote {
    /// The shot.
    pub shot: String,
    /// The wire key.
    pub wire_key: String,
    /// Its price on the account's tier.
    pub credits: u64,
    /// Whether it replaces a finished (paid) clip.
    pub rerender: bool,
}

/// What a run did. Returned even when the run stopped on an error, so the credits it already
/// spent are never hidden.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReport {
    /// The Flow project.
    pub project: Option<ProjectId>,
    /// Nodes made by this run.
    pub made: Vec<String>,
    /// Clips submitted by this run, with their prices.
    pub submitted: Vec<ClipQuote>,
    /// What the clips this run collected cost.
    pub charged: i64,
    /// Shots waiting for a pick.
    pub unpicked: Vec<String>,
    /// The cut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cut: Option<CutReport>,
    /// Where the run stopped, and why.
    pub stopped: String,
    /// The review page.
    pub review: PathBuf,
}

/// The assembled cut.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CutReport {
    /// The file.
    pub path: PathBuf,
    /// How captions were added.
    pub captions: CaptionMode,
    /// Shots cut from clips made from older inputs.
    pub stale: Vec<String>,
    /// Where each shot sits on the cut (also in `cut/timeline.json`).
    pub timeline: Vec<ShotSpan>,
    /// Problems worth fixing before publishing (a voiceover running past the cut).
    pub warnings: Vec<String>,
    /// Its QA.
    pub qa: QaReport,
}

/// One line of `film plan`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanItem {
    /// The node.
    pub node: String,
    /// Where it stands.
    pub status: Status,
    /// The prompt it is (or would be) made with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// The plates it is composed from.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<String>,
    /// Images it generates.
    pub images: u8,
    /// The clip's wire key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wire_key: Option<String>,
    /// The clip's price.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credits: Option<u64>,
}

/// What `pick` changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PickOutcome {
    /// The pick replaces another one under a finished clip: that clip is now stale, and the next
    /// spending run makes it again.
    pub invalidates_clip: bool,
}

/// A film being made: its graph, its state, its work directory, and (for commands that change
/// the state) the film's lock.
#[derive(Debug)]
pub struct Director<'a> {
    pub(super) graph: Graph<'a>,
    pub(super) state: FilmState,
    pub(super) dir: PathBuf,
    _lock: Option<FilmLock>,
}

/// Progress lines for the user.
pub type Note<'n> = &'n (dyn Fn(&str) + Sync);

impl<'a> Director<'a> {
    /// Open a film to change it: take its lock, hash its inputs, read its state.
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] when another command holds the film; I/O errors; a malformed state file.
    pub async fn open(film: &'a Film) -> Result<Self> {
        let dir = film.work_dir();
        let lock = FilmLock::acquire(&dir).await?;
        Self::with_lock(film, dir, Some(lock)).await
    }

    /// Open a film to look at it (no lock; the state may be mid-run).
    ///
    /// # Errors
    ///
    /// I/O errors; a malformed state file.
    pub async fn open_read(film: &'a Film) -> Result<Self> {
        Self::with_lock(film, film.work_dir(), None).await
    }

    async fn with_lock(film: &'a Film, dir: PathBuf, lock: Option<FilmLock>) -> Result<Self> {
        Ok(Self {
            graph: Graph::new(film).await?,
            state: FilmState::load(&dir).await?,
            dir,
            _lock: lock,
        })
    }

    /// The film.
    #[must_use]
    pub const fn film(&self) -> &'a Film {
        self.graph.film()
    }

    /// The state.
    #[must_use]
    pub const fn state(&self) -> &FilmState {
        &self.state
    }

    /// The work directory.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where every node stands.
    #[must_use]
    pub fn status(&self) -> Vec<NodeStatus> {
        self.graph.status(&self.state)
    }

    pub(super) async fn save(&self) -> Result<()> {
        self.state.save(&self.dir).await
    }

    /// Pick keyframe candidate `n` (1-based) of a shot.
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] when the shot does not exist, has no current keyframes or no such
    /// candidate.
    pub async fn pick(&mut self, shot: &str, n: u8) -> Result<PickOutcome> {
        let film = self.film();
        let found = film.shot(shot).ok_or_else(|| {
            GfError::Usage(format!(
                "no shot named {shot} (shots: {})",
                film.shots
                    .iter()
                    .map(|s| s.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })?;
        if self.graph.current_keys(found, &self.state).is_none() {
            return Err(GfError::Usage(format!(
                "key:{shot} has no current keyframes: run gf film run first"
            )));
        }
        let was_ready = self.graph.clip_status(found, &self.state) == Status::Ready;
        let keys = self
            .state
            .keys
            .get_mut(shot)
            .ok_or_else(|| GfError::Usage(format!("key:{shot} has no keyframes")))?;
        if !(1..=keys.candidates.len()).contains(&usize::from(n)) {
            return Err(GfError::Usage(format!(
                "key:{shot} has candidates 1-{}, not {n}",
                keys.candidates.len()
            )));
        }
        let changed = keys.picked != Some(n);
        keys.picked = Some(n);
        self.save().await?;
        Ok(PickOutcome {
            invalidates_clip: was_ready && changed,
        })
    }

    /// Every node with its prompt and, for clips, its price (`prices`: credits by wire key).
    #[must_use]
    pub fn plan(&self, prices: &BTreeMap<String, u64>) -> Vec<PlanItem> {
        let film = self.film();
        let statuses: BTreeMap<String, Status> = self
            .status()
            .into_iter()
            .map(|s| (s.node, s.status))
            .collect();
        let status = |node: &Node| {
            statuses
                .get(&node.to_string())
                .copied()
                .unwrap_or(Status::Blocked)
        };
        let plates = plate_nodes(film).into_iter().map(|node| PlanItem {
            status: status(&node),
            prompt: plate_prompt(film, &node),
            references: match &node {
                Node::Angle(set, _) => vec![Node::Set(set.clone()).to_string()],
                _ => Vec::new(),
            },
            images: u8::from(!self.graph.is_upload(&node)),
            wire_key: None,
            credits: None,
            node: node.to_string(),
        });
        let shots = film.shots.iter().flat_map(|shot| {
            let key = Node::Key(shot.id.clone());
            let clip = Node::Clip(shot.id.clone());
            let wire_key = shot.spec.wire_key();
            [
                PlanItem {
                    status: status(&key),
                    prompt: Some(keyframe_prompt(film, shot)),
                    references: shot_references(shot).iter().map(Node::to_string).collect(),
                    images: shot.candidates,
                    wire_key: None,
                    credits: None,
                    node: key.to_string(),
                },
                PlanItem {
                    status: status(&clip),
                    prompt: Some(clip_prompt(film, shot)),
                    references: vec![key.to_string()],
                    images: 0,
                    credits: prices.get(&wire_key).copied(),
                    wire_key: Some(wire_key),
                    node: clip.to_string(),
                },
            ]
        });
        plates.chain(shots).collect()
    }

    /// Prices of every shot's clip on this account, by wire key.
    ///
    /// # Errors
    ///
    /// Read errors; a key the account's plan does not offer.
    pub async fn prices(&self, flow: &mut impl FilmBackend) -> Result<BTreeMap<String, u64>> {
        let credits = flow.credits().await?;
        let tier = credits
            .tier
            .ok_or_else(|| GfError::Usage("Flow did not say the account's pricing tier".into()))?;
        let families = flow.model_catalog().await?;
        let mut prices = BTreeMap::new();
        for shot in &self.film().shots {
            let quote = shot.spec.quote(&families, tier)?;
            prices.insert(quote.wire_key, quote.credits);
        }
        Ok(prices)
    }

    /// Run the film through `opts.through`. `note` receives progress lines. The report comes back
    /// with the error that stopped the run, if any: the state keeps everything made before it.
    pub async fn run(
        &mut self,
        flow: &mut impl FilmBackend,
        opts: &RunOptions,
        note: Note<'_>,
    ) -> (RunReport, Result<()>) {
        let mut report = RunReport {
            review: self.dir.join(super::review::REVIEW_FILE),
            ..RunReport::default()
        };
        let mut outcome = self.run_stages(flow, opts, note, &mut report).await;
        if let Err(e) = self.save().await {
            outcome = outcome.and(Err(e));
        }
        if let Err(e) = super::review::write(self).await {
            warn!(error = %e, "could not write review.html");
        }
        (report, outcome)
    }

    async fn run_stages(
        &mut self,
        flow: &mut impl FilmBackend,
        opts: &RunOptions,
        note: Note<'_>,
        report: &mut RunReport,
    ) -> Result<()> {
        let redo_clips = self.apply_redo(opts).await?;
        if let Some(unknown) = opts.shots.iter().find(|s| self.film().shot(s).is_none()) {
            return Err(GfError::Usage(format!("--shots: no shot named {unknown}")));
        }
        if opts.through == Stage::Keys && opts.yes {
            note("--yes has no effect with --through keys (the default): nothing is billed");
        }
        let project = self.project(flow, note).await?;
        report.project = Some(project.clone());
        self.plates(flow, &project, opts, note, report).await?;
        self.keyframes(flow, &project, opts, note, report).await?;
        if opts.auto_pick {
            for keys in self.state.keys.values_mut() {
                if keys.picked.is_none() && !keys.candidates.is_empty() {
                    keys.picked = Some(1);
                }
            }
        }
        report.unpicked = self
            .film()
            .shots
            .iter()
            .filter(|s| self.graph.clip_status(s, &self.state) == Status::Blocked)
            .map(|s| s.id.to_string())
            .collect();
        if opts.through == Stage::Keys {
            report.stopped = if report.unpicked.is_empty() {
                "at the gate: every shot has a keyframe; run --through clips --yes to spend".into()
            } else {
                format!(
                    "at the gate: pick keyframes for {} (gf film pick SHOT N; see review.html)",
                    report.unpicked.join(", ")
                )
            };
            return Ok(());
        }
        report
            .unpicked
            .retain(|s| opts.shots.is_empty() || opts.shots.contains(s));
        if !report.unpicked.is_empty() {
            return Err(GfError::Usage(format!(
                "pick keyframes first: {} (gf film pick SHOT N, or --auto-pick)",
                report.unpicked.join(", ")
            )));
        }
        self.clips(flow, &project, opts, &redo_clips, note, report)
            .await?;
        if opts.through == Stage::Clips || !opts.shots.is_empty() {
            report.stopped = "after the clips; run --through cut (or gf film cut)".into();
            return Ok(());
        }
        let kit = MediaKit::locate(flow.config()).await?;
        self.compose_score(flow, &kit, opts.yes, note).await?;
        report.cut = Some(self.cut(&kit, false, note).await?);
        report.stopped = "done".into();
        Ok(())
    }

    /// Forget plates and keyframes in `opts.redo` now (they are free), and return the clips to make
    /// again: those are only replaced when their new submit is about to be sent.
    async fn apply_redo(&mut self, opts: &RunOptions) -> Result<BTreeSet<String>> {
        let mut clips = BTreeSet::new();
        for node in &opts.redo {
            let known = match node {
                Node::Key(id) | Node::Clip(id) => self.film().shot(id.as_str()).is_some(),
                plate => plate_nodes(self.film()).contains(plate),
            };
            if !known {
                return Err(GfError::Usage(format!("{node} is not in this film")));
            }
            if let Node::Clip(id) = node {
                if let Some(ClipStage::Submitted { job, .. }) =
                    self.state.clips.get(id.as_str()).map(|c| &c.stage)
                {
                    return Err(GfError::Usage(format!(
                        "{node} is rendering (record {}): it is paid for; run without --redo to \
                         collect it",
                        job.record_id
                    )));
                }
                if opts.through < Stage::Clips || !opts.yes {
                    return Err(GfError::Usage(format!(
                        "--redo {node} spends credits: add --through clips --yes (gf film plan \
                         shows the price)"
                    )));
                }
                clips.insert(id.to_string());
            }
        }
        for node in &opts.redo {
            match node {
                Node::Key(id) => {
                    self.state.keys.remove(id.as_str());
                }
                Node::Clip(_) => {}
                plate => {
                    self.state.plates.remove(&plate.to_string());
                }
            }
        }
        self.save().await?;
        Ok(clips)
    }

    async fn project(&mut self, flow: &mut impl FilmBackend, note: Note<'_>) -> Result<ProjectId> {
        if let Some(project) = self
            .film()
            .project
            .clone()
            .or_else(|| self.state.project.clone())
        {
            if self.state.project.as_ref() != Some(&project) {
                self.state.project = Some(project.clone());
                self.save().await?;
            }
            return Ok(project);
        }
        let created = flow.create_project(&self.film().title).await?;
        note(&format!(
            "created Flow project {:?} ({})",
            created.title, created.id
        ));
        self.state.project = Some(created.id.clone());
        self.save().await?;
        Ok(created.id)
    }

    async fn plates(
        &mut self,
        flow: &mut impl FilmBackend,
        project: &ProjectId,
        opts: &RunOptions,
        note: Note<'_>,
        report: &mut RunReport,
    ) -> Result<()> {
        for node in plate_nodes(self.film()) {
            let Some(hash) = self.graph.plate_hash(&node, &self.state) else {
                continue;
            };
            if self
                .state
                .plates
                .get(&node.to_string())
                .is_some_and(|p| p.hash == hash)
            {
                continue;
            }
            let plate = if let Some(path) = self.provided_image(&node) {
                note(&format!("{node}: uploading {}…", path.display()));
                let media_id = flow.upload_image(project, &path).await?;
                Plate {
                    hash,
                    media_id,
                    path: Path::new("..")
                        .join(path.strip_prefix(&self.film().root).unwrap_or(&path)),
                }
            } else {
                let prompt = plate_prompt(self.film(), &node).ok_or_else(|| {
                    GfError::Usage(format!("{node} has neither a prompt nor an image"))
                })?;
                let references = match &node {
                    Node::Angle(set, _) => vec![self.reference(&Node::Set(set.clone()))?],
                    _ => Vec::new(),
                };
                note(&format!("{node}: generating…"));
                let mut made = self
                    .images(flow, project, &node, prompt, references, 1, opts)
                    .await?;
                let first = made
                    .pop()
                    .ok_or_else(|| GfError::Usage(format!("{node}: Flow returned no image")))?;
                Plate {
                    hash,
                    media_id: first.media_id,
                    path: first.path,
                }
            };
            self.state.plates.insert(node.to_string(), plate);
            self.save().await?;
            report.made.push(node.to_string());
        }
        Ok(())
    }

    fn provided_image(&self, node: &Node) -> Option<PathBuf> {
        let film = self.film();
        let source = match node {
            Node::Cast(id) => film.cast_member(id).map(|c| &c.source),
            Node::Set(id) => film.set(id).map(|s| &s.source),
            Node::Prop(id) => film.props.iter().find(|p| &p.id == id).map(|p| &p.source),
            _ => None,
        }?;
        source.image().cloned()
    }

    /// A current plate as an image reference.
    fn reference(&self, node: &Node) -> Result<ImageReference> {
        let plate = self
            .graph
            .current_plate(node, &self.state)
            .ok_or_else(|| GfError::Usage(format!("{node} is not made yet")))?;
        Ok(ImageReference {
            media_id: plate.media_id.clone(),
            display_name: node.reference_name(),
        })
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "one internal call shape for plates and keyframes"
    )]
    async fn images(
        &self,
        flow: &mut impl FilmBackend,
        project: &ProjectId,
        node: &Node,
        prompt: String,
        references: Vec<ImageReference>,
        count: u8,
        opts: &RunOptions,
    ) -> Result<Vec<Candidate>> {
        let request = ImageRequest {
            prompt,
            model: FILM_IMAGE_MODEL,
            aspect: image_aspect(node, self.film().aspect),
            seeds: (0..count)
                .map(|_| random_seed())
                .collect::<Result<Vec<_>>>()?,
            references,
        };
        if !request.is_measured() && !opts.allow_unmeasured {
            return Err(GfError::Unmeasured(format!(
                "{node}: {} reference images in one request",
                request.references.len()
            )));
        }
        let records = flow.generate_images(project, &request).await?;
        let dir = self.dir.join(match node {
            Node::Key(_) => "keys",
            _ => "plates",
        });
        let mut out = Vec::with_capacity(records.len());
        for record in &records {
            let saved = flow.save_image(record, &dir).await?;
            let media_id: MediaId = record
                .media_id
                .parse()
                .map_err(|_| GfError::Usage(format!("{node}: Flow named an invalid media id")))?;
            let name = format!(
                "{}{}",
                node.reference_name(),
                saved
                    .extension()
                    .and_then(|e| e.to_str())
                    .map_or_else(String::new, |e| format!("-{}.{e}", out.len() + 1))
            );
            let target = dir.join(name);
            fs::rename(&saved, &target)
                .await
                .map_err(GfError::io(format!("renaming {}", saved.display())))?;
            out.push(Candidate {
                media_id,
                path: target
                    .strip_prefix(&self.dir)
                    .unwrap_or(&target)
                    .to_path_buf(),
            });
        }
        Ok(out)
    }

    async fn keyframes(
        &mut self,
        flow: &mut impl FilmBackend,
        project: &ProjectId,
        opts: &RunOptions,
        note: Note<'_>,
        report: &mut RunReport,
    ) -> Result<()> {
        let film = self.film();
        for shot in &film.shots {
            let Some(hash) = self.graph.key_hash(shot, &self.state) else {
                continue;
            };
            if self
                .state
                .keys
                .get(shot.id.as_str())
                .is_some_and(|k| k.hash == hash)
            {
                continue;
            }
            let references = shot_references(shot)
                .iter()
                .map(|r| self.reference(r))
                .collect::<Result<Vec<_>>>()?;
            let key_node = Node::Key(shot.id.clone());
            note(&format!(
                "{key_node}: generating {} candidate(s)…",
                shot.candidates
            ));
            let candidates = self
                .images(
                    flow,
                    project,
                    &key_node,
                    keyframe_prompt(film, shot),
                    references,
                    shot.candidates,
                    opts,
                )
                .await?;
            let picked = (candidates.len() == 1).then_some(1);
            self.state.keys.insert(
                shot.id.to_string(),
                Keyframes {
                    hash,
                    candidates,
                    picked,
                },
            );
            self.save().await?;
            report.made.push(key_node.to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::film::{manifest::tests::sample, state::Clip};

    #[test]
    fn test_should_parse_stages_in_order() {
        assert_eq!("keys".parse::<Stage>(), Ok(Stage::Keys));
        assert!(Stage::Keys < Stage::Clips && Stage::Clips < Stage::Cut);
        assert!("all".parse::<Stage>().is_err());
    }

    fn options(through: Stage, yes: bool, redo: &[&str]) -> RunOptions {
        RunOptions {
            through,
            yes,
            max_credits: 50,
            auto_pick: false,
            allow_unmeasured: false,
            timeout: Duration::from_secs(10),
            shots: Vec::new(),
            redo: redo.iter().map(|n| n.parse().expect("node")).collect(),
        }
    }

    async fn director(film: &Film) -> (tempfile::TempDir, Director<'_>) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut d = Director::open_read(film).await.expect("open");
        d.dir = tmp.path().to_path_buf();
        (tmp, d)
    }

    #[tokio::test]
    async fn test_should_plan_every_node_with_prices() {
        let film = sample();
        let director = Director::open_read(&film).await.expect("open");
        let prices = BTreeMap::from([("macaron_cookie_i2v_4s_360p".to_owned(), 4)]);
        let plan = director.plan(&prices);
        let names: Vec<&str> = plan.iter().map(|p| p.node.as_str()).collect();
        assert_eq!(
            names,
            [
                "cast:chen",
                "set:shop",
                "angle:shop/bench",
                "prop:watch",
                "key:s01",
                "clip:s01",
                "key:s02",
                "clip:s02"
            ]
        );
        let clip1 = plan.iter().find(|p| p.node == "clip:s01").expect("clip");
        assert_eq!(clip1.credits, Some(4));
        let clip2 = plan.iter().find(|p| p.node == "clip:s02").expect("clip");
        assert_eq!(clip2.wire_key.as_deref(), Some("macaron_cookie_i2v_6s"));
        assert_eq!(clip2.credits, None);
    }

    #[tokio::test]
    async fn test_should_keep_paid_markers_unless_spending_is_approved() {
        let film = sample();
        let (_tmp, mut d) = director(&film).await;
        d.state.clips.insert(
            "s01".into(),
            Clip {
                hash: "h".into(),
                stage: ClipStage::Indeterminate {
                    cause: "timeout".into(),
                },
            },
        );
        // Without --through clips --yes a clip redo is refused and the marker stays.
        for opts in [
            options(Stage::Keys, true, &["clip:s01"]),
            options(Stage::Clips, false, &["clip:s01"]),
        ] {
            assert!(matches!(d.apply_redo(&opts).await, Err(GfError::Usage(_))));
            assert!(d.state.clips.contains_key("s01"));
        }
        // Approved: the clip is returned for re-submission, and still not forgotten yet.
        let clips = d
            .apply_redo(&options(Stage::Clips, true, &["clip:s01", "cast:chen"]))
            .await
            .expect("redo");
        assert!(clips.contains("s01"));
        assert!(d.state.clips.contains_key("s01"));
        assert!(matches!(
            d.apply_redo(&options(Stage::Clips, true, &["clip:s09"]))
                .await,
            Err(GfError::Usage(_))
        ));
    }

    #[tokio::test]
    async fn test_should_refuse_to_redo_a_rendering_clip() {
        let film = sample();
        let (_tmp, mut d) = director(&film).await;
        d.state.clips.insert(
            "s01".into(),
            Clip {
                hash: "h".into(),
                stage: ClipStage::Submitted {
                    job: crate::flow::VideoJob {
                        request: "R".into(),
                        project: "22222222-2222-4222-8222-222222222222".parse().expect("id"),
                        record_id: "W".into(),
                        media_id: None,
                        quote: crate::video::Quote {
                            wire_key: "k".into(),
                            credits: 4,
                            tier: 3,
                        },
                        balance_before: 10,
                        balance_after_submit: None,
                    },
                    path: None,
                    charged: None,
                    export: None,
                },
            },
        );
        let refused = d
            .apply_redo(&options(Stage::Clips, true, &["clip:s01"]))
            .await;
        assert!(matches!(refused, Err(GfError::Usage(_))));
    }
}
