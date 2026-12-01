//! The billed stage: pricing, submitting and collecting clips.
//!
//! Order of work in a spending run: collect what earlier runs left rendering (paid clips always
//! come home first), refuse to go on while a clip's billing is unknown, price everything still to
//! make, check it against the cap and the approval, submit, then collect.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::Duration,
};

use gflow_wire::{CropBox, ProjectId, WorkflowId, rpc::VideoStart};
use tokio::fs;

use super::{
    backend::FilmBackend,
    compose::clip_prompt,
    graph::Status,
    manifest::Shot,
    run::{ClipQuote, Director, Note, RunOptions, RunReport},
    state::{Clip, ClipStage, Keyframes},
};
use crate::{
    Charged, GfError, Result,
    flow::{VideoJob, random_seed},
};

impl Director<'_> {
    /// Make the selected shots' clips (and every clip in `redo`), then collect every submitted one.
    pub(super) async fn clips(
        &mut self,
        flow: &mut impl FilmBackend,
        project: &ProjectId,
        opts: &RunOptions,
        redo: &BTreeSet<String>,
        note: Note<'_>,
        report: &mut RunReport,
    ) -> Result<()> {
        let film = self.film();
        let selected = |shot: &Shot| {
            redo.contains(shot.id.as_str())
                || opts.shots.is_empty()
                || opts.shots.iter().any(|s| s == shot.id.as_str())
        };
        let mut unresolved = Vec::new();
        let mut pending: Vec<&Shot> = Vec::new();
        for shot in film.shots.iter().filter(|s| selected(s)) {
            let status = self.graph.clip_status(shot, &self.state);
            match status {
                Status::Submitted => {}
                _ if redo.contains(shot.id.as_str()) => pending.push(shot),
                Status::Missing | Status::Stale => pending.push(shot),
                Status::Sending => unresolved.push(format!(
                    "clip:{} (the run stopped while sending it: it may be billed)",
                    shot.id
                )),
                Status::Indeterminate => unresolved.push(format!(
                    "clip:{} (its submit outcome is unknown: it may be billed)",
                    shot.id
                )),
                Status::Failed => {
                    unresolved.push(format!("clip:{} (Flow failed the generation)", shot.id));
                }
                _ => {}
            }
        }
        if !unresolved.is_empty() {
            self.collect_clips(flow, opts, note, report).await?;
            return Err(GfError::Usage(format!(
                "{}: check project {project} in Flow (gf video status), then add --redo for each \
                 to make it again",
                unresolved.join("; ")
            )));
        }
        if !pending.is_empty() {
            let quotes = self.quotes(flow, &pending).await?;
            let total = quotes
                .iter()
                .map(|q| q.credits)
                .fold(0u64, u64::saturating_add);
            let listing = quotes
                .iter()
                .map(|q| {
                    format!(
                        "{} {}{}",
                        q.shot,
                        q.credits,
                        if q.rerender { " (re-render)" } else { "" }
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            if total > opts.max_credits {
                return Err(GfError::Credits(format!(
                    "{} clip(s) cost {total} credits ({listing}), above the cap of {} (raise \
                     --max-credits, or spend on fewer shots with --shots)",
                    quotes.len(),
                    opts.max_credits
                )));
            }
            if !opts.yes {
                return Err(GfError::Usage(format!(
                    "{} clip(s) would cost {total} credits ({listing}); pass --yes to spend them",
                    quotes.len()
                )));
            }
            self.submit_clips(flow, project, &pending, &quotes, opts, note, report)
                .await?;
        }
        self.collect_clips(flow, opts, note, report).await
    }

    async fn quotes(
        &self,
        flow: &mut impl FilmBackend,
        pending: &[&Shot],
    ) -> Result<Vec<ClipQuote>> {
        let prices = self.prices(flow).await?;
        Ok(pending
            .iter()
            .map(|shot| {
                let wire_key = shot.spec.wire_key();
                ClipQuote {
                    shot: shot.id.to_string(),
                    credits: prices.get(&wire_key).copied().unwrap_or(u64::MAX),
                    rerender: matches!(
                        self.state.clips.get(shot.id.as_str()).map(|c| &c.stage),
                        Some(ClipStage::Done { .. })
                    ),
                    wire_key,
                }
            })
            .collect())
    }

    #[allow(clippy::too_many_arguments, reason = "the submit loop's whole context")]
    async fn submit_clips(
        &mut self,
        flow: &mut impl FilmBackend,
        project: &ProjectId,
        pending: &[&Shot],
        quotes: &[ClipQuote],
        opts: &RunOptions,
        note: Note<'_>,
        report: &mut RunReport,
    ) -> Result<()> {
        let film = self.film();
        let mut budget = opts.max_credits;
        for (shot, quote) in pending.iter().zip(quotes) {
            let no_pick = || GfError::Usage(format!("clip:{} has no picked keyframe", shot.id));
            let hash = self
                .graph
                .clip_hash(shot, &self.state)
                .ok_or_else(no_pick)?;
            let start = self
                .graph
                .current_keys(shot, &self.state)
                .and_then(Keyframes::picked)
                .map(|c| VideoStart {
                    media_id: c.media_id.clone(),
                    crop: CropBox([0.0, 0.0, 1.0, 1.0]),
                })
                .ok_or_else(no_pick)?;
            // The marker goes to disk before the request leaves: a run that dies in between
            // leaves "sending", which no later run resends on its own.
            let previous = self.state.clips.insert(
                shot.id.to_string(),
                Clip {
                    hash: hash.clone(),
                    stage: ClipStage::Sending,
                },
            );
            self.save().await?;
            note(&format!(
                "clip:{}: submitting {} ({} credits)…",
                shot.id, quote.wire_key, quote.credits
            ));
            let prompt = clip_prompt(film, shot);
            match flow
                .submit_video(project, &prompt, &shot.spec, Some(start), budget)
                .await
            {
                Ok(job) => {
                    budget = budget.saturating_sub(job.quote.credits);
                    report.submitted.push(quote.clone());
                    self.state.clips.insert(
                        shot.id.to_string(),
                        Clip {
                            hash,
                            stage: ClipStage::Submitted {
                                job,
                                path: None,
                                charged: None,
                                export: None,
                            },
                        },
                    );
                    self.save().await?;
                }
                Err(e) if e.charged() == Charged::No => {
                    // Provably not billed: put back what was there.
                    match previous {
                        Some(old) => self.state.clips.insert(shot.id.to_string(), old),
                        None => self.state.clips.remove(shot.id.as_str()),
                    };
                    self.save().await?;
                    return Err(e);
                }
                Err(e) => {
                    self.state.clips.insert(
                        shot.id.to_string(),
                        Clip {
                            hash,
                            stage: ClipStage::Indeterminate {
                                cause: e.to_string().chars().take(300).collect(),
                            },
                        },
                    );
                    self.save().await?;
                    return Err(e);
                }
            }
            pause_between_submits().await;
        }
        Ok(())
    }

    /// Wait for, download (and export at 1080p) every submitted clip. Each step is recorded as it
    /// completes, so a resumed run picks up after the last one: a job is never asked for twice.
    pub(super) async fn collect_clips(
        &mut self,
        flow: &mut impl FilmBackend,
        opts: &RunOptions,
        note: Note<'_>,
        report: &mut RunReport,
    ) -> Result<()> {
        let submitted: Vec<(String, String, ClipStage)> = self
            .state
            .clips
            .iter()
            .filter(|(_, clip)| matches!(clip.stage, ClipStage::Submitted { .. }))
            .map(|(shot, clip)| (shot.clone(), clip.hash.clone(), clip.stage.clone()))
            .collect();
        let mut still_running = None;
        for (shot, hash, stage) in submitted {
            match self
                .collect_one(flow, opts, note, &shot, &hash, stage)
                .await
            {
                Ok(charged) => {
                    report.charged = report.charged.saturating_add(charged);
                    report.made.push(format!("clip:{shot}"));
                }
                Err(e @ GfError::StillRunning { .. }) => {
                    note(&format!(
                        "clip:{shot}: still rendering; run the same gf film run again to collect \
                         it (it is never resubmitted)"
                    ));
                    still_running.get_or_insert(e);
                }
                Err(GfError::GenerationFailed { record_id, message }) => {
                    note(&format!("clip:{shot}: Flow failed it: {message}"));
                    self.state.clips.insert(
                        shot.clone(),
                        Clip {
                            hash,
                            stage: ClipStage::Failed {
                                record_id: record_id.clone(),
                                message: message.clone(),
                            },
                        },
                    );
                    self.save().await?;
                    return Err(GfError::GenerationFailed { record_id, message });
                }
                Err(e) => return Err(e),
            }
        }
        still_running.map_or(Ok(()), Err)
    }

    /// Collect one submitted clip; returns what it cost.
    async fn collect_one(
        &mut self,
        flow: &mut impl FilmBackend,
        opts: &RunOptions,
        note: Note<'_>,
        shot: &str,
        hash: &str,
        stage: ClipStage,
    ) -> Result<i64> {
        let ClipStage::Submitted {
            job,
            mut path,
            mut charged,
            mut export,
        } = stage
        else {
            return Ok(0);
        };
        if path.is_none() {
            note(&format!(
                "clip:{shot}: rendering (record {})…",
                job.record_id
            ));
            let settled = flow.finish_video(&job, opts.timeout).await?;
            let file = flow
                .download_video(&job.project, &job.record_id, &self.dir.join("clips"))
                .await?;
            path = Some(self.rename_into(&file, &format!("{shot}.mp4")).await?);
            charged = Some(settled.charged);
            self.set_submitted(shot, hash, &job, path.as_ref(), charged, export.as_ref())
                .await?;
        }
        let upscaled = if self.film().upscale {
            let request = if let Some(request) = export.take() {
                request
            } else {
                note(&format!("clip:{shot}: 1080p export (0 credits)…"));
                let workflow: WorkflowId = job.record_id.parse().map_err(|_| {
                    GfError::Usage(format!(
                        "clip:{shot}: {} is not a workflow id",
                        job.record_id
                    ))
                })?;
                let request = flow
                    .upscale_1080p(&job.project, &workflow, self.film().aspect)
                    .await?;
                self.set_submitted(shot, hash, &job, path.as_ref(), charged, Some(&request))
                    .await?;
                request
            };
            flow.finish_video(&request, opts.timeout).await?;
            let file = flow
                .download_video(
                    &request.project,
                    &request.record_id,
                    &self.dir.join("clips"),
                )
                .await?;
            Some(
                self.rename_into(&file, &format!("{shot}-1080p.mp4"))
                    .await?,
            )
        } else {
            None
        };
        let path = path.ok_or_else(|| GfError::Usage(format!("clip:{shot} was not downloaded")))?;
        self.state.clips.insert(
            shot.to_owned(),
            Clip {
                hash: hash.to_owned(),
                stage: ClipStage::Done {
                    record_id: job.record_id.clone(),
                    path,
                    upscaled,
                    credits: job.quote.credits,
                    charged,
                },
            },
        );
        self.save().await?;
        Ok(charged.unwrap_or_default())
    }

    async fn set_submitted(
        &mut self,
        shot: &str,
        hash: &str,
        job: &VideoJob,
        path: Option<&PathBuf>,
        charged: Option<i64>,
        export: Option<&VideoJob>,
    ) -> Result<()> {
        self.state.clips.insert(
            shot.to_owned(),
            Clip {
                hash: hash.to_owned(),
                stage: ClipStage::Submitted {
                    job: job.clone(),
                    path: path.cloned(),
                    charged,
                    export: export.cloned(),
                },
            },
        );
        self.save().await
    }

    /// Move a downloaded file to `clips/<name>` (replacing an older take) and return its path
    /// relative to the work directory.
    async fn rename_into(&self, from: &Path, name: &str) -> Result<PathBuf> {
        let target = self.dir.join("clips").join(name);
        fs::rename(from, &target)
            .await
            .map_err(GfError::io(format!("renaming {}", from.display())))?;
        Ok(target
            .strip_prefix(&self.dir)
            .unwrap_or(&target)
            .to_path_buf())
    }
}

/// A short random pause between billable submits (0.5–1.5 s), as a person would leave.
async fn pause_between_submits() {
    let jitter = random_seed().map_or(500, |s| u64::from(s % 1000));
    tokio::time::sleep(Duration::from_millis(500 + jitter)).await;
}
