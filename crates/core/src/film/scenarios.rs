//! The clip stage's billing guarantees, against a scripted Flow.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    time::Duration,
};

use gflow_wire::{
    MediaId, ProjectId, WorkflowId,
    rpc::{
        Credits, GenerationRecord, GenerationStatus, ImageRecord, ImageRequest, ModelFamily,
        ProjectSummary, VideoAspect, VideoStart,
    },
};

use super::{
    backend::FilmBackend,
    compose::Node,
    manifest::{Film, tests::sample},
    run::{Director, RunOptions, Stage},
    state::{Candidate, Clip, ClipStage, Keyframes, Plate},
};
use crate::{
    GfError, Result,
    config::Config,
    flow::{Settlement, VideoJob},
    lyria::MusicModel,
    video::VideoSpec,
};

const PROJECT: &str = "22222222-2222-4222-8222-222222222222";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Finish {
    Done,
    StillRunning,
}

/// A Flow that records every submit and answers from a script.
struct Fake {
    config: Config,
    families: Vec<ModelFamily>,
    submits: Vec<String>,
    /// Errors for the next submits, in order (none left: accept).
    failures: VecDeque<GfError>,
    finish: Finish,
}

impl Fake {
    fn new() -> Self {
        let payload: serde_json::Value = serde_json::from_str(include_str!(
            "../../../gflow-wire/fixtures/htrjv-2026-12-01.json"
        ))
        .expect("fixture");
        let envelope = gflow_wire::Envelope {
            frames: vec![gflow_wire::Frame {
                rpcid: "HTrJv".into(),
                payload: Some(payload),
            }],
            errors: vec![],
        };
        Self {
            config: Config::default(),
            families: gflow_wire::rpc::parse_model_catalog(&envelope).expect("catalog"),
            submits: Vec::new(),
            failures: VecDeque::new(),
            finish: Finish::Done,
        }
    }
}

fn unexpected<T>(what: &str) -> Result<T> {
    Err(GfError::Usage(format!(
        "the fake was not scripted for {what}"
    )))
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "the trait's async signatures"
)]
impl FilmBackend for Fake {
    fn config(&self) -> &Config {
        &self.config
    }

    async fn credits(&mut self) -> Result<Credits> {
        Ok(Credits {
            balance: 1000,
            refreshes_at: None,
            tier: Some(3),
        })
    }

    async fn model_catalog(&mut self) -> Result<Vec<ModelFamily>> {
        Ok(self.families.clone())
    }

    async fn create_project(&mut self, _title: &str) -> Result<ProjectSummary> {
        unexpected("create_project")
    }

    async fn upload_image(&mut self, _project: &ProjectId, _path: &Path) -> Result<MediaId> {
        unexpected("upload_image")
    }

    async fn generate_images(
        &mut self,
        _project: &ProjectId,
        _request: &ImageRequest,
    ) -> Result<Vec<ImageRecord>> {
        unexpected("generate_images")
    }

    async fn save_image(&self, _image: &ImageRecord, _dir: &Path) -> Result<PathBuf> {
        unexpected("save_image")
    }

    async fn submit_video(
        &mut self,
        project: &ProjectId,
        prompt: &str,
        spec: &VideoSpec,
        _start: Option<VideoStart>,
        _max_credits: u64,
    ) -> Result<VideoJob> {
        self.submits.push(prompt.to_owned());
        if let Some(e) = self.failures.pop_front() {
            return Err(e);
        }
        let quote = spec.quote(&self.families, 3)?;
        Ok(VideoJob {
            request: format!("R{}", self.submits.len()),
            project: project.clone(),
            record_id: format!("33333333-3333-4333-8333-33333333333{}", self.submits.len()),
            media_id: None,
            balance_before: 1000,
            balance_after_submit: Some(1000 - quote.credits),
            quote,
        })
    }

    async fn finish_video(&mut self, job: &VideoJob, _timeout: Duration) -> Result<Settlement> {
        if self.finish == Finish::StillRunning {
            return Err(GfError::StillRunning {
                record_id: job.record_id.clone(),
                project: job.project.to_string(),
            });
        }
        Ok(Settlement {
            record: GenerationRecord {
                record_id: job.record_id.clone(),
                project_id: Some(job.project.to_string()),
                media_id: None,
                status: GenerationStatus::Done,
                size_bytes: None,
                video_url: None,
            },
            balance_after: 0,
            charged: i64::try_from(job.quote.credits).unwrap_or_default(),
        })
    }

    async fn download_video(
        &mut self,
        _project: &ProjectId,
        record_id: &str,
        dir: &Path,
    ) -> Result<PathBuf> {
        tokio::fs::create_dir_all(dir).await.expect("mkdir");
        let path = dir.join(format!("{record_id}.mp4"));
        tokio::fs::write(&path, b"mp4").await.expect("write");
        Ok(path)
    }

    async fn upscale_1080p(
        &mut self,
        _project: &ProjectId,
        _workflow: &WorkflowId,
        _aspect: VideoAspect,
    ) -> Result<VideoJob> {
        unexpected("upscale_1080p")
    }
    async fn compose_music(&mut self, _model: MusicModel, _prompt: &str) -> Result<Vec<u8>> {
        unexpected("compose_music")
    }
}

/// A director whose plates and keyframes are all made and picked, working in `dir`.
async fn ready<'f>(film: &'f Film, dir: &Path) -> Director<'f> {
    let mut d = Director::open_read(film).await.expect("open");
    d.dir = dir.to_path_buf();
    d.state.project = Some(PROJECT.parse().expect("id"));
    for (i, node) in super::compose::plate_nodes(film).iter().enumerate() {
        let hash = d.graph.plate_hash(node, &d.state).expect("plate hash");
        d.state.plates.insert(
            node.to_string(),
            Plate {
                hash,
                media_id: format!("44444444-4444-4444-8444-44444444444{i}")
                    .parse()
                    .expect("id"),
                path: "p.jpg".into(),
            },
        );
    }
    for (i, shot) in film.shots.iter().enumerate() {
        let hash = d.graph.key_hash(shot, &d.state).expect("key hash");
        d.state.keys.insert(
            shot.id.to_string(),
            Keyframes {
                hash,
                candidates: vec![Candidate {
                    media_id: format!("55555555-5555-4555-8555-55555555555{i}")
                        .parse()
                        .expect("id"),
                    path: "k.jpg".into(),
                }],
                picked: Some(1),
            },
        );
    }
    d
}

fn opts(yes: bool, max_credits: u64, redo: &[&str]) -> RunOptions {
    RunOptions {
        through: Stage::Clips,
        yes,
        max_credits,
        auto_pick: false,
        allow_unmeasured: false,
        timeout: Duration::from_secs(5),
        shots: Vec::new(),
        redo: redo
            .iter()
            .map(|n| n.parse::<Node>().expect("node"))
            .collect(),
    }
}

fn mark(d: &mut Director<'_>, shot: &str, stage: ClipStage) {
    let film = d.film();
    let hash = d
        .graph
        .clip_hash(film.shot(shot).expect("shot"), &d.state)
        .expect("clip hash");
    d.state.clips.insert(shot.into(), Clip { hash, stage });
}

fn stage_name(d: &Director<'_>, shot: &str) -> String {
    d.state.clips.get(shot).map_or_else(
        || "none".into(),
        |c| match &c.stage {
            ClipStage::Sending => "sending".into(),
            ClipStage::Submitted { .. } => "submitted".into(),
            ClipStage::Done { .. } => "done".into(),
            ClipStage::Failed { .. } => "failed".into(),
            ClipStage::Indeterminate { .. } => "indeterminate".into(),
        },
    )
}

fn quiet(_: &str) {}

#[tokio::test]
async fn test_should_spend_nothing_without_approval_or_over_the_cap() {
    let film = sample();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut d = ready(&film, tmp.path()).await;
    let mut fake = Fake::new();
    let (_, unapproved) = d.run(&mut fake, &opts(false, 100, &[]), &quiet).await;
    assert!(
        matches!(unapproved, Err(GfError::Usage(_))),
        "{unapproved:?}"
    );
    // s01 is 4 s at 360p (4 credits), s02 6 s at 720p (18).
    let (_, capped) = d.run(&mut fake, &opts(true, 21, &[]), &quiet).await;
    assert!(matches!(capped, Err(GfError::Credits(_))), "{capped:?}");
    assert_eq!(fake.submits.len(), 0, "{:?}", fake.submits);
    assert_eq!(d.state.clips.len(), 0);
}

#[tokio::test]
async fn test_should_make_each_clip_once() {
    let film = sample();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut d = ready(&film, tmp.path()).await;
    let mut fake = Fake::new();
    let (report, outcome) = d.run(&mut fake, &opts(true, 22, &[]), &quiet).await;
    outcome.expect("run");
    assert_eq!(fake.submits.len(), 2);
    assert_eq!(report.submitted.len(), 2);
    assert_eq!(report.charged, 22);
    assert_eq!(
        (stage_name(&d, "s01"), stage_name(&d, "s02")),
        ("done".into(), "done".into())
    );
    let (_, again) = d.run(&mut fake, &opts(true, 22, &[]), &quiet).await;
    again.expect("rerun");
    assert_eq!(fake.submits.len(), 2, "a re-run makes nothing again");
}

#[tokio::test]
async fn test_should_not_resend_a_clip_that_may_be_billed() {
    let film = sample();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut d = ready(&film, tmp.path()).await;
    mark(&mut d, "s01", ClipStage::Sending);
    let mut fake = Fake::new();
    let (_, outcome) = d.run(&mut fake, &opts(true, 100, &[]), &quiet).await;
    assert!(
        matches!(&outcome, Err(GfError::Usage(m)) if m.contains("may be billed")),
        "{outcome:?}"
    );
    assert!(
        fake.submits.is_empty(),
        "nothing is sent while a clip may be billed"
    );
    assert_eq!(stage_name(&d, "s01"), "sending");
    // Only an explicit, approved redo sends it again.
    let (_, redone) = d
        .run(&mut fake, &opts(true, 100, &["clip:s01"]), &quiet)
        .await;
    redone.expect("redo");
    assert_eq!(fake.submits.len(), 2);
    assert_eq!(stage_name(&d, "s01"), "done");
}

#[tokio::test]
async fn test_should_stop_at_an_unknown_submit_outcome() {
    let film = sample();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut d = ready(&film, tmp.path()).await;
    let mut fake = Fake::new();
    fake.failures.push_back(GfError::Indeterminate {
        rpcid: "eb1hJf".into(),
        cause: "timeout after send".into(),
        project: PROJECT.into(),
    });
    let (_, outcome) = d.run(&mut fake, &opts(true, 100, &[]), &quiet).await;
    assert!(matches!(outcome, Err(GfError::Indeterminate { .. })));
    assert_eq!(fake.submits.len(), 1, "nothing after an unknown outcome");
    assert_eq!(stage_name(&d, "s01"), "indeterminate");
    assert_eq!(stage_name(&d, "s02"), "none");
    let state = super::state::FilmState::load(tmp.path())
        .await
        .expect("load");
    assert!(
        matches!(
            state.clips.get("s01").map(|c| &c.stage),
            Some(ClipStage::Indeterminate { .. })
        ),
        "the marker is on disk"
    );
}

#[tokio::test]
async fn test_should_restore_a_clip_after_a_refusal_that_billed_nothing() {
    let film = sample();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut d = ready(&film, tmp.path()).await;
    let mut fake = Fake::new();
    fake.failures.push_back(GfError::Refused);
    let (_, outcome) = d.run(&mut fake, &opts(true, 100, &[]), &quiet).await;
    assert!(matches!(outcome, Err(GfError::Refused)));
    assert_eq!(stage_name(&d, "s01"), "none", "safe to send again later");
}

#[tokio::test]
async fn test_should_wait_for_rendering_clips_without_resubmitting() {
    let film = sample();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut d = ready(&film, tmp.path()).await;
    let mut fake = Fake::new();
    fake.finish = Finish::StillRunning;
    let (report, outcome) = d.run(&mut fake, &opts(true, 100, &[]), &quiet).await;
    assert!(matches!(outcome, Err(GfError::StillRunning { .. })));
    assert_eq!(report.submitted.len(), 2, "the report keeps what was spent");
    assert_eq!(stage_name(&d, "s02"), "submitted");
    fake.finish = Finish::Done;
    let (_, outcome) = d.run(&mut fake, &opts(false, 0, &[]), &quiet).await;
    outcome.expect("collect without approval: nothing new is spent");
    assert_eq!(fake.submits.len(), 2);
    assert_eq!(stage_name(&d, "s02"), "done");
}

#[tokio::test]
async fn test_should_collect_paid_clips_before_reporting_unresolved_ones() {
    let film = sample();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut d = ready(&film, tmp.path()).await;
    mark(
        &mut d,
        "s01",
        ClipStage::Indeterminate {
            cause: "lost".into(),
        },
    );
    let mut fake = Fake::new();
    let job = fake
        .submit_video(
            &PROJECT.parse().expect("id"),
            "earlier",
            &film.shot("s02").expect("s02").spec,
            None,
            100,
        )
        .await
        .expect("job");
    mark(
        &mut d,
        "s02",
        ClipStage::Submitted {
            job,
            path: None,
            charged: None,
            export: None,
        },
    );
    let (_, outcome) = d.run(&mut fake, &opts(true, 100, &[]), &quiet).await;
    assert!(matches!(outcome, Err(GfError::Usage(_))));
    assert_eq!(fake.submits.len(), 1, "only the scripted earlier submit");
    assert_eq!(stage_name(&d, "s02"), "done", "the paid clip came home");
    assert_eq!(stage_name(&d, "s01"), "indeterminate");
}

#[tokio::test]
async fn test_should_not_redo_a_clip_without_a_current_pick() {
    let film = sample();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut d = ready(&film, tmp.path()).await;
    mark(
        &mut d,
        "s01",
        ClipStage::Done {
            record_id: "W".into(),
            path: "clips/s01.mp4".into(),
            upscaled: None,
            credits: 4,
            charged: Some(4),
        },
    );
    if let Some(keys) = d.state.keys.get_mut("s01") {
        keys.picked = None;
    }
    let mut fake = Fake::new();
    let (report, outcome) = d.run(&mut fake, &opts(true, 100, &[]), &quiet).await;
    assert!(matches!(outcome, Err(GfError::Usage(_))), "{outcome:?}");
    assert_eq!(report.unpicked, vec!["s01".to_owned()]);
    assert_eq!(fake.submits.len(), 0, "{:?}", fake.submits);
}
