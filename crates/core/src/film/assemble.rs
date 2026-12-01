//! Assembling the cut from the finished clips, and checking it.

use std::{path::Path, time::UNIX_EPOCH};

use tokio::fs;
use tracing::warn;

use super::{
    cut::{CAPTIONS_FILE, CaptionMode, CutClip, CutPlan, TIMELINE_FILE, srt},
    graph::{Status, digest},
    manifest::Film,
    run::{CutReport, Director, Note},
    score::{ScoreJob, missing_score},
    state::{Clip, ClipStage, Cut},
};
use crate::{
    GfError, Result,
    mediakit::{MediaKit, RENDER_TIMEOUT},
    profile::{create_private_dir, write_private},
    qa::qa,
};

/// How far the voiceover may run past the cut (a trailing breath) before it is reported.
const VOICEOVER_SLACK: f64 = 0.05;

/// Largest captions file read.
const MAX_CAPTIONS_BYTES: u64 = 1024 * 1024;

impl Director<'_> {
    /// Assemble the cut from every shot's clip and check it. Skipped when no input changed
    /// (clip files, audio, captions and settings, by content), unless `force`.
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] when a shot has no finished clip; ffmpeg errors.
    pub async fn cut(&mut self, kit: &MediaKit, force: bool, note: Note<'_>) -> Result<CutReport> {
        let film = self.film();
        let (clips, size, stale) = self.cut_clips(kit).await?;
        if !stale.is_empty() {
            note(&format!(
                "cutting older takes of {} (their inputs changed since)",
                stale.join(", ")
            ));
        }
        let cut_dir = self.dir.join("cut");
        create_private_dir(&cut_dir).await?;
        let (captions_text, captions) = captions(film, kit, &cut_dir, &clips, note).await?;
        let mut plan = CutPlan {
            clips,
            width: size.0,
            height: size.1,
            clip_audio: film.audio.clip_audio,
            voiceover: film.audio.voiceover.clone(),
            music: film.audio.music.clone(),
            music_volume: film.audio.music_volume,
            duck: film.audio.duck,
            captions,
            hold: film.hold,
            music_loop: true,
        };
        if let Some(score) = &film.audio.score {
            let job = ScoreJob::new(score, &plan.clips, film.hold);
            plan.music = Some(self.composed(&job).await.ok_or_else(missing_score)?);
            plan.music_loop = false;
        }
        let timeline = plan.timeline();
        if let Ok(body) = serde_json::to_vec_pretty(&timeline) {
            write_private(&cut_dir.join(TIMELINE_FILE), &body).await?;
        }
        let warnings = voiceover_overrun(kit, &plan).await?;
        for warning in &warnings {
            note(&format!("warning: {warning}"));
        }
        let out = cut_dir.join(format!("{}.mp4", film.slug()));
        let mut hash_input: Vec<String> = plan
            .ffmpeg_args(&out)
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        hash_input.extend(captions_text);
        for input in plan
            .clips
            .iter()
            .map(|c| c.path.as_path())
            .chain(plan.voiceover.as_deref())
            .chain(plan.music.as_deref())
        {
            hash_input.push(fingerprint(input).await?);
        }
        let hash = digest(&hash_input.iter().map(String::as_str).collect::<Vec<_>>());
        let fresh = self.state.cut.as_ref().is_some_and(|c| c.hash == hash)
            && fs::try_exists(&out).await.unwrap_or(false);
        if force || !fresh {
            note(&format!(
                "cutting {} clip(s) into {}…",
                plan.clips.len(),
                out.display()
            ));
            let tmp = cut_dir.join(format!("{}.part.mp4", film.slug()));
            kit.ffmpeg(&plan.ffmpeg_args(&tmp), Some(&cut_dir), RENDER_TIMEOUT)
                .await?;
            fs::rename(&tmp, &out)
                .await
                .map_err(GfError::io(format!("writing {}", out.display())))?;
            self.state.cut = Some(Cut {
                hash,
                path: out.strip_prefix(&self.dir).unwrap_or(&out).to_path_buf(),
            });
            self.save().await?;
        }
        note("checking the cut…");
        let report = qa(kit, &out, &self.dir.join("qa")).await?;
        if let Ok(body) = serde_json::to_vec_pretty(&report) {
            write_private(&self.dir.join(super::review::CUT_QA_FILE), &body).await?;
        }
        if let Err(e) = super::review::write(self).await {
            warn!(error = %e, "could not write review.html");
        }
        Ok(CutReport {
            path: out,
            captions,
            stale,
            timeline,
            warnings,
            qa: report,
        })
    }

    /// Every shot's finished clip (its 1080p export when there is one), the largest frame size
    /// among them, and the shots whose clip was made from older inputs.
    pub(super) async fn cut_clips(
        &self,
        kit: &MediaKit,
    ) -> Result<(Vec<CutClip>, (u32, u32), Vec<String>)> {
        let film = self.film();
        let mut clips = Vec::with_capacity(film.shots.len());
        let mut stale = Vec::new();
        let mut missing = Vec::new();
        let mut size = (0u32, 0u32);
        for shot in &film.shots {
            let Some(Clip {
                stage: ClipStage::Done { path, upscaled, .. },
                ..
            }) = self.state.clips.get(shot.id.as_str())
            else {
                missing.push(format!("clip:{}", shot.id));
                continue;
            };
            if self.graph.clip_status(shot, &self.state) != Status::Ready {
                stale.push(shot.id.to_string());
            }
            let clip_path = self.dir.join(upscaled.as_ref().unwrap_or(path));
            let probe = kit.probe(&clip_path).await?;
            let video = probe
                .video
                .ok_or_else(|| GfError::Ffmpeg(format!("{} has no video", clip_path.display())))?;
            if u64::from(video.width) * u64::from(video.height)
                > u64::from(size.0) * u64::from(size.1)
            {
                size = (video.width, video.height);
            }
            clips.push(CutClip {
                shot: shot.id.to_string(),
                path: clip_path,
                duration: video.duration,
                has_audio: probe.audio.is_some(),
                caption: shot.caption.clone(),
            });
        }
        if missing.is_empty() {
            Ok((clips, size, stale))
        } else {
            Err(GfError::Usage(format!(
                "no finished clip for {} yet: make them with gf film run --through clips --yes \
                 (gf film plan shows the price)",
                missing.join(", ")
            )))
        }
    }
}

/// A warning when the voiceover runs past the cut, whose end would silently drop its last words.
async fn voiceover_overrun(kit: &MediaKit, plan: &CutPlan) -> Result<Vec<String>> {
    let Some(voiceover) = &plan.voiceover else {
        return Ok(Vec::new());
    };
    let probe = kit.probe(voiceover).await?;
    let spoken = probe.audio.map_or(probe.duration, |a| a.duration);
    let film = plan.total();
    Ok(if spoken > film + VOICEOVER_SLACK {
        vec![format!(
            "the voiceover runs {spoken:.2} s but the cut is {film:.2} s: its last {:.2} s are \
             dropped. Lay the narration out on cut/{TIMELINE_FILE} (measured shot starts) or end \
             it earlier",
            spoken - film
        )]
    } else {
        Vec::new()
    })
}

/// A file's size and modification time: enough to notice a replaced clip or music file.
async fn fingerprint(path: &Path) -> Result<String> {
    let meta = fs::metadata(path)
        .await
        .map_err(GfError::io(format!("reading {}", path.display())))?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Ok(format!("{}:{}:{modified}", path.display(), meta.len()))
}

/// Write the cut's captions (the manifest's SRT, else the shots' captions) into `dir` and decide
/// how they reach the picture.
async fn captions(
    film: &Film,
    kit: &MediaKit,
    dir: &Path,
    clips: &[CutClip],
    note: Note<'_>,
) -> Result<(Option<String>, CaptionMode)> {
    let text = match &film.captions.file {
        Some(srt_file) => {
            let meta = fs::metadata(srt_file)
                .await
                .map_err(GfError::io(format!("reading {}", srt_file.display())))?;
            if meta.len() > MAX_CAPTIONS_BYTES {
                return Err(GfError::Usage(format!(
                    "{} is larger than 1 MiB",
                    srt_file.display()
                )));
            }
            Some(
                fs::read_to_string(srt_file)
                    .await
                    .map_err(GfError::io(format!("reading {}", srt_file.display())))?,
            )
        }
        None => srt(clips),
    };
    let Some(body) = &text else {
        return Ok((None, CaptionMode::None));
    };
    fs::write(dir.join(CAPTIONS_FILE), body)
        .await
        .map_err(GfError::io("writing the captions"))?;
    let mode = if film.captions.burn && kit.has_filter("subtitles").await {
        CaptionMode::Burn
    } else {
        if film.captions.burn {
            note(
                "this ffmpeg has no libass (subtitles filter): captions become a subtitle track \
                 instead of burned-in text",
            );
        }
        CaptionMode::Track
    };
    Ok((text, mode))
}
