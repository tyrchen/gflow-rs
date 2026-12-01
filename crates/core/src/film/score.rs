//! The cut's music, composed by Lyria to the measured shot timeline.
//!
//! The prompt names the whole track's style, then one timestamped section per cue, taken from
//! `cut/timeline.json`'s measured shot starts, so the music turns where the picture turns. A
//! score is content-hashed (model, prompt, take): an unchanged cut never composes again, and a
//! re-timed one (a clip made again at another length) does. Lyria follows timestamps loosely and
//! may return a longer track; the take is trimmed to the cut and faded out over its last
//! seconds, and the original is kept beside it for a hand edit.

use std::{fmt::Write as _, path::PathBuf};

use tokio::fs;

use super::{
    backend::FilmBackend,
    cut::{CutClip, ShotSpan, timeline},
    graph::digest,
    manifest::Score,
    run::{Director, Note},
    state::ScoreTake,
};
use crate::{
    GfError, Result,
    mediakit::{MediaKit, RENDER_TIMEOUT},
    profile::{create_private_dir, write_private},
};

/// The score's directory inside the work directory.
const SCORE_DIR: &str = "audio";
/// Longest fade-out at the end of a fitted score, in seconds.
const MAX_FADE_SECS: f64 = 2.0;

/// What a score for the current cut is composed from.
#[derive(Debug, Clone, PartialEq)]
pub struct ScoreJob {
    /// The prompt sent to Lyria.
    pub prompt: String,
    /// Its content hash.
    pub hash: String,
    /// The track length the cut needs (clips plus the held last frame), in seconds.
    pub length: f64,
}

impl ScoreJob {
    /// The job for `score` over a cut of `clips` holding its last frame `hold` seconds.
    #[must_use]
    pub fn new(score: &Score, clips: &[CutClip], hold: f64) -> Self {
        let spans = timeline(clips);
        let length = spans.last().map_or(0.0, |s| s.start + s.duration) + hold;
        let prompt = prompt(score, &spans, length);
        let hash = digest(&[score.model.as_str(), &prompt, &score.take.to_string()]);
        Self {
            prompt,
            hash,
            length,
        }
    }
}

/// The Lyria prompt: style, then one timestamped section per cue, from that shot's measured
/// start to the next cue (or the end).
#[must_use]
pub fn prompt(score: &Score, spans: &[ShotSpan], length: f64) -> String {
    let mut text = format!(
        "Instrumental only, no vocals. One continuous piece exactly {} long for a short film. \
         Style: {}.\nFollow this timeline:",
        clock(length),
        score.style
    );
    let starts: Vec<(f64, &str)> = score
        .cues
        .iter()
        .filter_map(|(shot, cue)| {
            spans
                .iter()
                .find(|s| s.shot == shot.as_str())
                .map(|s| (s.start, cue.as_str()))
        })
        .collect();
    if starts.first().is_none_or(|(start, _)| *start > 0.0) {
        let first = starts.first().map_or(length, |(start, _)| *start);
        let _ = write!(
            text,
            "\n[{} - {}] opening, establishing the style",
            clock(0.0),
            clock(first)
        );
    }
    for (i, (start, cue)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(length, |(next, _)| *next);
        let _ = write!(text, "\n[{} - {}] {cue}", clock(*start), clock(end));
    }
    let _ = write!(
        text,
        "\nEnd exactly at {}. No silence at the start.",
        clock(length)
    );
    text
}

/// `m:ss` of `seconds`, rounded to the second.
fn clock(seconds: f64) -> String {
    // Lengths are bounded (200 shots of at most 15 s, plus a 10 s hold): the cast cannot wrap.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a non-negative length under an hour"
    )]
    let whole = seconds.max(0.0).round() as u64;
    format!("{}:{:02}", whole / 60, whole % 60)
}

impl Director<'_> {
    /// The score job for the current clips, when the film has a score.
    ///
    /// # Errors
    ///
    /// See [`Director::cut_clips`].
    pub(super) async fn score_job(&self, kit: &MediaKit) -> Result<Option<ScoreJob>> {
        let Some(score) = &self.film().audio.score else {
            return Ok(None);
        };
        let (clips, _, _) = self.cut_clips(kit).await?;
        Ok(Some(ScoreJob::new(score, &clips, self.film().hold)))
    }

    /// The fitted score for `job` when it was composed already.
    pub(super) async fn composed(&self, job: &ScoreJob) -> Option<PathBuf> {
        let take = self.state.score.as_ref().filter(|t| t.hash == job.hash)?;
        let path = self.dir.join(&take.path);
        fs::try_exists(&path).await.ok()?.then_some(path)
    }

    /// Compose the score for the current cut unless it already exists. Lyria bills the Gemini API
    /// key's account, so a missing or out-of-date score needs `yes`.
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] without `yes`; Lyria and ffmpeg errors.
    pub async fn compose_score(
        &mut self,
        backend: &mut impl FilmBackend,
        kit: &MediaKit,
        yes: bool,
        note: Note<'_>,
    ) -> Result<()> {
        let Some(job) = self.score_job(kit).await? else {
            return Ok(());
        };
        if self.composed(&job).await.is_some() {
            return Ok(());
        }
        if !yes {
            return Err(missing_score());
        }
        let model = self.film().audio.score.as_ref().map_or_default(|s| s.model);
        note(&format!(
            "score: composing a {} track with {} (Gemini API, billed to its key; no Flow credits)…",
            clock(job.length),
            model.as_str()
        ));
        let audio = backend.compose_music(model, &job.prompt).await?;
        let dir = self.dir.join(SCORE_DIR);
        create_private_dir(&dir).await?;
        let stem = format!("score-{}", job.hash.get(..8).unwrap_or(&job.hash));
        let original = dir.join(format!("{stem}.lyria.mp3"));
        write_private(&original, &audio).await?;
        write_private(
            &dir.join(format!("{stem}.prompt.txt")),
            job.prompt.as_bytes(),
        )
        .await?;
        let fitted = dir.join(format!("{stem}.wav"));
        fit(kit, &original, &fitted, job.length).await?;
        let relative = |p: &PathBuf| p.strip_prefix(&self.dir).unwrap_or(p).to_path_buf();
        self.state.score = Some(ScoreTake {
            hash: job.hash,
            path: relative(&fitted),
            original: relative(&original),
        });
        self.save().await
    }
}

/// The error for a cut whose score is missing or out of date.
pub(super) fn missing_score() -> GfError {
    GfError::Usage(
        "the score for this cut is missing or out of date: gf film run --through cut --yes \
         composes it with Lyria (billed to your Gemini API key, about $0.08 a track)"
            .into(),
    )
}

/// Trim `original` to `length` seconds, fade out its end and pad a short take with silence.
async fn fit(
    kit: &MediaKit,
    original: &std::path::Path,
    fitted: &std::path::Path,
    length: f64,
) -> Result<()> {
    let fade = (length * 0.1).min(MAX_FADE_SECS);
    let filter = format!(
        "atrim=0:{length:.3},asetpts=PTS-STARTPTS,afade=t=out:st={:.3}:d={fade:.3},\
         apad=whole_dur={length:.3}",
        length - fade
    );
    let args: Vec<std::ffi::OsString> = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-v".into(),
        "error".into(),
        "-i".into(),
        original.into(),
        "-af".into(),
        filter.into(),
        "-ar".into(),
        "48000".into(),
        "-ac".into(),
        "2".into(),
        fitted.into(),
    ];
    kit.ffmpeg(&args, None, RENDER_TIMEOUT).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{film::manifest::Id, lyria::MusicModel};

    fn spans() -> Vec<ShotSpan> {
        [
            ("s01", 0.0, 3.0),
            ("s02", 3.0, 3.917),
            ("s03", 6.917, 3.917),
        ]
        .into_iter()
        .map(|(shot, start, duration)| ShotSpan {
            shot: shot.into(),
            start,
            duration,
        })
        .collect()
    }

    fn score(cues: &[(&str, &str)]) -> Score {
        Score {
            model: MusicModel::Lyria35,
            style: "guofeng: pipa, dizi, war drums".into(),
            cues: cues
                .iter()
                .map(|(s, c)| (Id::new(s).expect("id"), (*c).to_owned()))
                .collect(),
            take: 0,
        }
    }

    #[test]
    fn test_should_time_cues_on_measured_starts() {
        let text = prompt(
            &score(&[("s01", "drum roll"), ("s03", "big hit")]),
            &spans(),
            13.6,
        );
        assert!(text.contains("exactly 0:14 long"), "{text}");
        assert!(text.contains("[0:00 - 0:07] drum roll"), "{text}");
        assert!(text.contains("[0:07 - 0:14] big hit"), "{text}");
        assert!(!text.contains("opening"), "{text}");
    }

    #[test]
    fn test_should_open_before_the_first_cue() {
        let text = prompt(&score(&[("s02", "comic stop")]), &spans(), 10.8);
        assert!(text.contains("[0:00 - 0:03] opening"), "{text}");
        assert!(text.contains("[0:03 - 0:11] comic stop"), "{text}");
    }

    #[test]
    fn test_should_rehash_on_a_new_take_or_timing() {
        let clip = |shot: &str, d: f64| CutClip {
            shot: shot.into(),
            path: PathBuf::from("/w/c.mp4"),
            duration: d,
            has_audio: false,
            caption: None,
        };
        let s = score(&[("s01", "drums")]);
        let a = ScoreJob::new(&s, &[clip("s01", 6.0)], 2.0);
        assert!((a.length - 8.0).abs() < 1e-9);
        let mut again = s.clone();
        again.take = 1;
        assert_ne!(a.hash, ScoreJob::new(&again, &[clip("s01", 6.0)], 2.0).hash);
        // A frame of drift keeps the prompt (and the paid take); a second of change does not.
        assert_eq!(a.hash, ScoreJob::new(&s, &[clip("s01", 5.958)], 2.0).hash);
        assert_ne!(a.hash, ScoreJob::new(&s, &[clip("s01", 7.0)], 2.0).hash);
        assert_eq!(a.hash, ScoreJob::new(&s, &[clip("s01", 6.0)], 2.0).hash);
    }
}
