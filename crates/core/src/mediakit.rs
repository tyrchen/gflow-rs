//! ffmpeg and ffprobe, run as child processes in argv form (never through a shell), each under a
//! timeout and killed when abandoned.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::{process::Command, time::timeout};

use crate::{GfError, Result, config::Config};

/// How long a probe or a version check may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long one analysis pass over a clip may take.
pub const ANALYSE_TIMEOUT: Duration = Duration::from_secs(600);
/// How long assembling a cut may take.
pub const RENDER_TIMEOUT: Duration = Duration::from_secs(3600);
/// How much of a failing tool's stderr an error keeps.
const STDERR_TAIL: usize = 1500;

/// The local media tools.
#[derive(Debug, Clone)]
pub struct MediaKit {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
}

/// What ffprobe says about a file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Probe {
    /// The container duration, in seconds.
    pub duration: f64,
    /// The first video stream.
    pub video: Option<VideoStream>,
    /// The first audio stream.
    pub audio: Option<AudioStream>,
}

/// A video stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoStream {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Duration in seconds.
    pub duration: f64,
    /// Start time in seconds.
    pub start: f64,
    /// Frames per second.
    pub fps: f64,
}

/// An audio stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioStream {
    /// Duration in seconds.
    pub duration: f64,
    /// Start time in seconds.
    pub start: f64,
}

#[derive(Debug, Deserialize)]
struct ProbeJson {
    #[serde(default)]
    streams: Vec<StreamJson>,
    format: Option<FormatJson>,
}

#[derive(Debug, Deserialize)]
struct StreamJson {
    codec_type: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    duration: Option<String>,
    start_time: Option<String>,
    r_frame_rate: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FormatJson {
    duration: Option<String>,
}

impl MediaKit {
    /// Find ffmpeg and ffprobe (`ffmpegPath` / `ffprobePath` in the configuration, else on `PATH`).
    ///
    /// # Errors
    ///
    /// [`GfError::MediaTool`] when either does not run.
    pub async fn locate(config: &Config) -> Result<Self> {
        let kit = Self {
            ffmpeg: config
                .ffmpeg_path
                .clone()
                .unwrap_or_else(|| PathBuf::from("ffmpeg")),
            ffprobe: config
                .ffprobe_path
                .clone()
                .unwrap_or_else(|| PathBuf::from("ffprobe")),
        };
        for tool in [&kit.ffmpeg, &kit.ffprobe] {
            let ok = run(tool, &["-version".into()], None, PROBE_TIMEOUT)
                .await
                .is_ok();
            if !ok {
                return Err(GfError::MediaTool(format!(
                    "{} does not run (install ffmpeg, or set ffmpegPath/ffprobePath)",
                    tool.display()
                )));
            }
        }
        Ok(kit)
    }

    /// Probe a media file.
    ///
    /// # Errors
    ///
    /// [`GfError::Ffmpeg`] when ffprobe fails or reports no duration.
    pub async fn probe(&self, path: &Path) -> Result<Probe> {
        let args: Vec<OsString> = vec![
            "-v".into(),
            "error".into(),
            "-print_format".into(),
            "json".into(),
            "-show_entries".into(),
            "format=duration:stream=codec_type,width,height,duration,start_time,r_frame_rate"
                .into(),
            path.into(),
        ];
        let out = run(&self.ffprobe, &args, None, PROBE_TIMEOUT).await?;
        parse_probe(&out.stdout)
            .ok_or_else(|| GfError::Ffmpeg(format!("ffprobe found no media in {}", path.display())))
    }

    /// Whether this ffmpeg has a filter (`subtitles` needs libass).
    pub async fn has_filter(&self, name: &str) -> bool {
        let args: Vec<OsString> = vec!["-hide_banner".into(), "-filters".into()];
        run(&self.ffmpeg, &args, None, PROBE_TIMEOUT)
            .await
            .is_ok_and(|out| {
                String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .any(|l| l.split_whitespace().nth(1) == Some(name))
            })
    }

    /// Run ffmpeg with `args` (in `cwd` when given).
    ///
    /// # Errors
    ///
    /// [`GfError::Ffmpeg`] on a failure or timeout, with the tail of its stderr.
    pub async fn ffmpeg(
        &self,
        args: &[OsString],
        cwd: Option<&Path>,
        limit: Duration,
    ) -> Result<ToolOutput> {
        run(&self.ffmpeg, args, cwd, limit).await
    }
}

/// A finished tool run.
#[derive(Debug)]
pub struct ToolOutput {
    /// Its stdout.
    pub stdout: Vec<u8>,
    /// Its stderr (ffmpeg's analysis filters report there).
    pub stderr: String,
}

async fn run(
    program: &Path,
    args: &[OsString],
    cwd: Option<&Path>,
    limit: Duration,
) -> Result<ToolOutput> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let name = program.display().to_string();
    let output = timeout(limit, cmd.output())
        .await
        .map_err(|_| GfError::Ffmpeg(format!("{name} took longer than {} s", limit.as_secs())))?
        .map_err(|e| GfError::MediaTool(format!("{name}: {e}")))?;
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if output.status.success() {
        Ok(ToolOutput {
            stdout: output.stdout,
            stderr,
        })
    } else {
        let start = stderr.len().saturating_sub(STDERR_TAIL);
        let tail = stderr.get(start..).unwrap_or(&stderr).trim();
        Err(GfError::Ffmpeg(format!(
            "{name} failed ({}): {tail}",
            output.status
        )))
    }
}

fn parse_probe(stdout: &[u8]) -> Option<Probe> {
    let json: ProbeJson = serde_json::from_slice(stdout).ok()?;
    let number = |s: Option<&String>| s.and_then(|v| v.parse::<f64>().ok());
    let format_duration = number(json.format.as_ref().and_then(|f| f.duration.as_ref()));
    let video = json
        .streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("video"))
        .and_then(|s| {
            Some(VideoStream {
                width: s.width?,
                height: s.height?,
                duration: number(s.duration.as_ref()).or(format_duration)?,
                start: number(s.start_time.as_ref()).unwrap_or(0.0),
                fps: s.r_frame_rate.as_deref().and_then(rate).unwrap_or(0.0),
            })
        });
    let audio = json
        .streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("audio"))
        .and_then(|s| {
            Some(AudioStream {
                duration: number(s.duration.as_ref()).or(format_duration)?,
                start: number(s.start_time.as_ref()).unwrap_or(0.0),
            })
        });
    let duration = format_duration
        .or_else(|| video.as_ref().map(|v| v.duration))
        .or_else(|| audio.as_ref().map(|a| a.duration))?;
    Some(Probe {
        duration,
        video,
        audio,
    })
}

/// `24000/1001` → 23.976.
fn rate(s: &str) -> Option<f64> {
    let (num, den) = s.split_once('/')?;
    let (num, den): (f64, f64) = (num.parse().ok()?, den.parse().ok()?);
    (den > 0.0).then(|| num / den)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_parse_ffprobe_json() {
        let json = br#"{"streams":[
            {"codec_type":"video","width":1280,"height":720,"r_frame_rate":"24/1","start_time":"0.000000","duration":"8.000000"},
            {"codec_type":"audio","start_time":"0.021000","duration":"7.980000"}],
            "format":{"duration":"8.010000"}}"#;
        let p = parse_probe(json).expect("probe");
        assert!((p.duration - 8.01).abs() < 1e-9);
        let v = p.video.expect("video");
        assert_eq!((v.width, v.height), (1280, 720));
        assert!((v.fps - 24.0).abs() < 1e-9);
        let a = p.audio.expect("audio");
        assert!((a.start - 0.021).abs() < 1e-9);
    }

    #[test]
    fn test_should_fall_back_to_the_container_duration() {
        let json =
            br#"{"streams":[{"codec_type":"video","width":2,"height":2,"r_frame_rate":"0/0"}],
            "format":{"duration":"3.5"}}"#;
        let p = parse_probe(json).expect("probe");
        assert!(p.audio.is_none());
        assert!((p.video.expect("v").duration - 3.5).abs() < 1e-9);
        assert!(parse_probe(b"{}").is_none());
        assert!(parse_probe(b"not json").is_none());
    }
}
