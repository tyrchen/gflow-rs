//! The cut: picked clips joined with ffmpeg's concat **filter** at constant 24 fps (the concat
//! demuxer drifted 7 s of audio over a 3-minute film), the clips' own sound, an optional
//! voiceover and music bed ducked under it, and captions as burned-in text (when ffmpeg has
//! libass) or a subtitle track.

use std::{
    ffi::OsString,
    fmt::Write as _,
    path::{Path, PathBuf},
};

use serde::Serialize;

/// Frames per second of every cut.
pub const CUT_FPS: u32 = 24;
/// The captions file name inside the cut directory (relative, so the filter graph needs no
/// path escaping).
pub const CAPTIONS_FILE: &str = "captions.srt";
/// The shot timeline written next to the cut (JSON: shot, start, duration).
pub const TIMELINE_FILE: &str = "timeline.json";

/// One clip of the cut.
#[derive(Debug, Clone, PartialEq)]
pub struct CutClip {
    /// The shot it belongs to.
    pub shot: String,
    /// The file (absolute).
    pub path: PathBuf,
    /// Its video duration, in seconds.
    pub duration: f64,
    /// Whether it carries sound.
    pub has_audio: bool,
    /// Its caption.
    pub caption: Option<String>,
}

/// How captions reach the cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CaptionMode {
    /// No captions.
    None,
    /// Burned into the picture.
    Burn,
    /// A subtitle track.
    Track,
}

/// Everything the cut is assembled from.
#[derive(Debug, Clone, PartialEq)]
pub struct CutPlan {
    /// The clips, in order.
    pub clips: Vec<CutClip>,
    /// Output width.
    pub width: u32,
    /// Output height.
    pub height: u32,
    /// Keep the clips' own sound.
    pub clip_audio: bool,
    /// The voiceover (absolute).
    pub voiceover: Option<PathBuf>,
    /// The music bed (absolute).
    pub music: Option<PathBuf>,
    /// Loop the music to fill the cut (a bed file); a composed score is never looped, so a take
    /// a few frames short ends in silence instead of restarting.
    pub music_loop: bool,
    /// The music level.
    pub music_volume: f32,
    /// Duck the music under the voiceover.
    pub duck: bool,
    /// How captions are added (from `CAPTIONS_FILE` in the working directory).
    pub captions: CaptionMode,
    /// Seconds the last frame is held after the last clip; the sound plays on.
    pub hold: f64,
}

impl CutPlan {
    /// The clips' length.
    #[must_use]
    pub fn duration(&self) -> f64 {
        self.clips.iter().map(|c| c.duration).sum()
    }

    /// The cut's length: the clips, then the held last frame.
    #[must_use]
    pub fn total(&self) -> f64 {
        self.duration() + self.hold
    }

    /// Where each shot sits on the cut. Clip lengths are measured, not nominal: Flow's 1080p
    /// exports run one frame short of the clip (143 frames for a 6 s clip), so a narration laid
    /// out on nominal lengths drifts by a frame per shot.
    #[must_use]
    pub fn timeline(&self) -> Vec<ShotSpan> {
        timeline(&self.clips)
    }

    /// The ffmpeg arguments writing the cut to `out` (run in the directory holding
    /// `CAPTIONS_FILE`).
    #[must_use]
    pub fn ffmpeg_args(&self, out: &Path) -> Vec<OsString> {
        let mut args: Vec<OsString> = ["-y", "-hide_banner", "-nostats", "-v", "error"]
            .map(OsString::from)
            .to_vec();
        for clip in &self.clips {
            args.extend(["-i".into(), clip.path.clone().into()]);
        }
        let mut next = self.clips.len();
        let voiceover = self.voiceover.as_ref().map(|path| {
            args.extend(["-i".into(), path.clone().into()]);
            next += 1;
            next - 1
        });
        let music = self.music.as_ref().map(|path| {
            if self.music_loop {
                args.extend(["-stream_loop".into(), "-1".into()]);
            }
            args.extend(["-i".into(), path.clone().into()]);
            next += 1;
            next - 1
        });
        let subtitles = (self.captions == CaptionMode::Track).then(|| {
            args.extend(["-i".into(), CAPTIONS_FILE.into()]);
            next
        });
        args.extend([
            "-filter_complex".into(),
            self.graph(voiceover, music).into(),
        ]);
        args.extend(["-map", "[vout]", "-map", "[aout]"].map(OsString::from));
        if let Some(index) = subtitles {
            args.extend([
                "-map".into(),
                format!("{index}:s").into(),
                "-c:s".into(),
                "mov_text".into(),
            ]);
        }
        args.extend(
            [
                "-c:v",
                "libx264",
                "-preset",
                "medium",
                "-crf",
                "18",
                "-pix_fmt",
                "yuv420p",
                "-r",
                &CUT_FPS.to_string(),
                "-fps_mode",
                "cfr",
                "-c:a",
                "aac",
                "-b:a",
                "192k",
                "-ar",
                "48000",
                "-t",
                &format!("{:.3}", self.total()),
                "-movflags",
                "+faststart",
            ]
            .map(OsString::from),
        );
        args.push(out.into());
        args
    }

    fn graph(&self, voiceover: Option<usize>, music: Option<usize>) -> String {
        const AFMT: &str = "aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo";
        let (w, h) = (self.width, self.height);
        let mut g = String::new();
        let mut concat = String::new();
        for (i, clip) in self.clips.iter().enumerate() {
            let d = clip.duration;
            let _ = write!(
                g,
                "[{i}:v]scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:\
                 (oh-ih)/2,setsar=1,fps={CUT_FPS},format=yuv420p,trim=duration={d:.3},\
                 setpts=PTS-STARTPTS[v{i}];"
            );
            if self.clip_audio && clip.has_audio {
                let _ = write!(
                    g,
                    "[{i}:a]{AFMT},apad,atrim=duration={d:.3},asetpts=PTS-STARTPTS[a{i}];"
                );
            } else {
                let _ = write!(
                    g,
                    "anullsrc=r=48000:cl=stereo,{AFMT},atrim=duration={d:.3}[a{i}];"
                );
            }
            let _ = write!(concat, "[v{i}][a{i}]");
        }
        let _ = write!(
            g,
            "{concat}concat=n={}:v=1:a=1[vcat][acat];",
            self.clips.len()
        );
        if self.hold > 0.0 {
            let _ = write!(
                g,
                "[vcat]tpad=stop_mode=clone:stop_duration={hold:.3}[vheld];\
                 [acat]apad=pad_dur={hold:.3}[aheld];",
                hold = self.hold
            );
        } else {
            g.push_str("[vcat]null[vheld];[acat]anull[aheld];");
        }
        if self.captions == CaptionMode::Burn {
            let _ = write!(g, "[vheld]subtitles={CAPTIONS_FILE}[vout];");
        } else {
            g.push_str("[vheld]null[vout];");
        }
        let mut mix = vec!["[aheld]".to_owned()];
        let ducking = self.duck && voiceover.is_some() && music.is_some();
        if let Some(vo) = voiceover {
            if ducking {
                let _ = write!(g, "[{vo}:a]{AFMT},asplit=2[vo][vokey];");
            } else {
                let _ = write!(g, "[{vo}:a]{AFMT}[vo];");
            }
            mix.push("[vo]".into());
        }
        if let Some(m) = music {
            let _ = write!(g, "[{m}:a]{AFMT},volume={:.2}[bed];", self.music_volume);
            if ducking {
                g.push_str(
                    "[bed][vokey]sidechaincompress=threshold=0.03:ratio=8:attack=20:\
                     release=400[music];",
                );
            } else {
                g.push_str("[bed]anull[music];");
            }
            mix.push("[music]".into());
        }
        if mix.len() == 1 {
            g.push_str("[aheld]alimiter=limit=0.95[aout]");
        } else {
            let _ = write!(
                g,
                "{}amix=inputs={}:normalize=0:duration=first:dropout_transition=0,\
                 alimiter=limit=0.95[aout]",
                mix.concat(),
                mix.len()
            );
        }
        g
    }
}

/// An SRT of the clips' captions, timed by the clips' places in the cut; `None` without captions.
#[must_use]
pub fn srt(clips: &[CutClip]) -> Option<String> {
    let mut out = String::new();
    let mut at = 0.0;
    let mut n = 0;
    for clip in clips {
        if let Some(caption) = &clip.caption {
            n += 1;
            let _ = write!(
                out,
                "{n}\n{} --> {}\n{caption}\n\n",
                timestamp(at),
                timestamp(at + clip.duration)
            );
        }
        at += clip.duration;
    }
    (n > 0).then_some(out)
}

/// `HH:MM:SS,mmm`.
fn timestamp(seconds: f64) -> String {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a cut is at most a few hours long and never negative"
    )]
    let ms = (seconds.max(0.0) * 1000.0).round() as u64;
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// Where each clip sits on a cut made of `clips`, in order.
#[must_use]
pub fn timeline(clips: &[CutClip]) -> Vec<ShotSpan> {
    let mut start = 0.0;
    clips
        .iter()
        .map(|c| {
            let span = ShotSpan {
                shot: c.shot.clone(),
                start: millis(start),
                duration: millis(c.duration),
            };
            start += c.duration;
            span
        })
        .collect()
}

/// One shot's place on the cut, in seconds.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShotSpan {
    /// The shot.
    pub shot: String,
    /// Where it starts.
    pub start: f64,
    /// How long it runs.
    pub duration: f64,
}

/// `seconds` rounded to the millisecond.
fn millis(seconds: f64) -> f64 {
    (seconds * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(n: u8, d: f64, audio: bool, caption: Option<&str>) -> CutClip {
        CutClip {
            shot: format!("s{n:02}"),
            path: PathBuf::from(format!("/w/c{n}.mp4")),
            duration: d,
            has_audio: audio,
            caption: caption.map(str::to_owned),
        }
    }

    fn plan() -> CutPlan {
        CutPlan {
            clips: vec![
                clip(1, 4.0, true, Some("Shanghai, 1987")),
                clip(2, 6.0, false, None),
            ],
            width: 1280,
            height: 720,
            clip_audio: true,
            voiceover: Some("/w/vo.wav".into()),
            music: Some("/w/bed.mp3".into()),
            music_loop: true,
            music_volume: 0.3,
            duck: true,
            captions: CaptionMode::Track,
            hold: 0.0,
        }
    }

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn test_should_concat_with_the_filter_at_constant_frame_rate() {
        let p = plan();
        let args = strings(&p.ffmpeg_args(Path::new("/w/cut.mp4")));
        let graph = args
            .iter()
            .skip_while(|a| *a != "-filter_complex")
            .nth(1)
            .expect("graph");
        assert!(
            graph.contains("[v0][a0][v1][a1]concat=n=2:v=1:a=1[vcat][acat]"),
            "{graph}"
        );
        assert!(graph.contains("[0:a]"), "{graph}");
        assert!(
            graph.contains("anullsrc=r=48000:cl=stereo"),
            "silent clip 2: {graph}"
        );
        assert!(graph.contains("[2:a]"), "voiceover is input 2: {graph}");
        assert!(graph.contains("[3:a]"), "music is input 3: {graph}");
        assert!(graph.contains("sidechaincompress"), "{graph}");
        assert!(graph.contains("amix=inputs=3"), "{graph}");
        assert!(!args.contains(&"concat".to_owned()), "no concat demuxer");
        let pos = |s: &str| args.iter().position(|a| a == s).expect(s);
        assert_eq!(args[pos("-fps_mode") + 1], "cfr");
        assert_eq!(args[pos("-r") + 1], "24");
        assert_eq!(args[pos("-t") + 1], "10.000");
        assert_eq!(args[pos("-stream_loop") + 3], "/w/bed.mp3");
        assert!(args.windows(2).any(|w| w[0] == "-map" && w[1] == "4:s"));
        assert_eq!(args.last().map(String::as_str), Some("/w/cut.mp4"));
    }

    #[test]
    fn test_should_burn_captions_or_skip_them() {
        let mut p = plan();
        p.captions = CaptionMode::Burn;
        p.voiceover = None;
        p.music = None;
        let args = strings(&p.ffmpeg_args(Path::new("o.mp4")));
        let graph = args.iter().find(|a| a.contains("concat=")).expect("graph");
        assert!(
            graph.contains("[vheld]subtitles=captions.srt[vout]"),
            "{graph}"
        );
        assert!(
            graph.ends_with("[aheld]alimiter=limit=0.95[aout]"),
            "{graph}"
        );
        assert!(!args.iter().any(|a| a == "mov_text"));
    }

    #[test]
    fn test_should_time_captions_by_clip_position() {
        let clips = [
            clip(1, 4.0, true, None),
            clip(2, 6.5, true, Some("Later")),
            clip(3, 2.0, true, Some("The end")),
        ];
        assert_eq!(
            srt(&clips).expect("srt"),
            "1\n00:00:04,000 --> 00:00:10,500\nLater\n\n2\n00:00:10,500 --> 00:00:12,500\nThe \
             end\n\n"
        );
        assert!(srt(&[clip(1, 1.0, true, None)]).is_none());
        assert_eq!(timestamp(3_725.25), "01:02:05,250");
    }

    #[test]
    fn test_should_place_shots_on_measured_lengths() {
        let mut plan = plan();
        plan.clips[0].duration = 5.958_333;
        let timeline = plan.timeline();
        assert_eq!(
            timeline,
            [
                ShotSpan {
                    shot: "s01".into(),
                    start: 0.0,
                    duration: 5.958
                },
                ShotSpan {
                    shot: "s02".into(),
                    start: 5.958,
                    duration: 6.0
                },
            ]
        );
    }

    #[test]
    fn test_should_hold_the_last_frame_with_the_sound_playing_on() {
        let mut plan = plan();
        plan.hold = 2.5;
        let args = strings(&plan.ffmpeg_args(Path::new("/w/out.mp4")));
        let graph = args.iter().find(|a| a.contains("concat=")).expect("graph");
        assert!(
            graph.contains("tpad=stop_mode=clone:stop_duration=2.500"),
            "{graph}"
        );
        assert!(graph.contains("apad=pad_dur=2.500"), "{graph}");
        let t = args.iter().position(|a| a == "-t").expect("-t");
        assert_eq!(args.get(t + 1).map(String::as_str), Some("12.500"));
    }
}
