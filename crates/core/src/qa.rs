//! `gf qa`: objective checks of a clip or a cut, and a 1 fps contact sheet for the human review
//! that no metric replaces (objects appearing from nowhere even *raise* motion scores).
//!
//! Thresholds come from the Python project's calibrated QA (25 clips, 24 fps, 720p):
//!
//! | check | how | passes when |
//! |---|---|---|
//! | `avGap` | ffprobe stream durations | video and audio lengths within 0.1 s |
//! | `audioStart` | ffprobe start times | audio starts −45 ms … +125 ms from the video (ITU-R BT.1359) |
//! | `loudness` | `volumedetect` | mean volume above −40 dB |
//! | `motion` | `tblend=difference,signalstats` on the centre region | 10th-percentile frame difference above 0.15 (a held frame sits near 0) |
//! | `bars` | flat black rows/columns in 5 sampled frames | no letterbox or pillarbox bars (`cropdetect` missed a 72 px bar) |
//! | `blackEdges` | `blackdetect` | no black frames at the head or tail |

use std::{
    ffi::OsString,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use tokio::fs;

use crate::{
    GfError, Result,
    mediakit::{ANALYSE_TIMEOUT, MediaKit, Probe},
    profile::create_private_dir,
};

/// Largest allowed difference between the video and audio stream lengths.
const MAX_AV_GAP_S: f64 = 0.1;
/// The audio may start this much before the video…
const AUDIO_EARLY_S: f64 = -0.045;
/// …or this much after it.
const AUDIO_LATE_S: f64 = 0.125;
/// Quietest acceptable mean volume.
const MIN_MEAN_VOLUME_DB: f64 = -40.0;
/// Smallest acceptable 10th-percentile frame difference of the centre region.
const MIN_MOTION_P10: f64 = 0.15;
/// Frames sampled for bars.
const BAR_SAMPLES: u32 = 5;
/// Sample size for bar detection.
const BAR_W: usize = 320;
const BAR_H: usize = 180;
/// A bar is at least this share of the frame on both sides.
const MIN_BAR_SHARE: f64 = 0.02;
/// A row or column is "bar" when no pixel in it is brighter than this (limited-range black is 16).
const BAR_MAX_LUMA: u8 = 32;
/// Most frames in a contact sheet.
const MAX_SHEET_FRAMES: u32 = 120;
/// Columns of a contact sheet.
const SHEET_COLUMNS: u32 = 6;

/// One check's result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    /// The check.
    pub name: String,
    /// Whether it passed.
    pub pass: bool,
    /// What was measured.
    pub value: String,
    /// What passes.
    pub expect: String,
}

/// QA of one file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QaReport {
    /// The file.
    pub path: PathBuf,
    /// Its probe.
    pub probe: Probe,
    /// Every check.
    pub checks: Vec<Check>,
    /// The contact sheet: one frame a second, row-major, six to a row (cell k is second k);
    /// files over two minutes are sampled evenly at 120 frames.
    pub contact_sheet: PathBuf,
    /// Whether every check passed. The contact sheet still needs a person.
    pub pass: bool,
}

/// Check `path` and write its contact sheet into `out_dir`.
///
/// # Errors
///
/// [`GfError::Ffmpeg`] when the file has no video or an analysis fails.
pub async fn qa(kit: &MediaKit, path: &Path, out_dir: &Path) -> Result<QaReport> {
    // Absolute, so a name starting with '-' can never read as an ffmpeg option.
    let resolved = match fs::canonicalize(path).await {
        Ok(p) => p,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(GfError::Usage(format!("{} does not exist", path.display())));
        }
        Err(e) => return Err(GfError::io(format!("reading {}", path.display()))(e)),
    };
    let path = resolved.as_path();
    let probe = kit.probe(path).await?;
    let video = probe
        .video
        .clone()
        .ok_or_else(|| GfError::Ffmpeg(format!("{} has no video stream", path.display())))?;
    create_private_dir(out_dir).await?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("clip")
        .to_owned();
    let mut checks = Vec::new();
    match &probe.audio {
        Some(audio) => {
            let gap = (video.duration - audio.duration).abs();
            checks.push(Check {
                name: "avGap".into(),
                pass: gap <= MAX_AV_GAP_S,
                value: format!("{gap:.3} s"),
                expect: "≤ 0.100 s".into(),
            });
            let offset = audio.start - video.start;
            checks.push(Check {
                name: "audioStart".into(),
                pass: (AUDIO_EARLY_S..=AUDIO_LATE_S).contains(&offset),
                value: format!("{:+.0} ms", offset * 1000.0),
                expect: "-45 … +125 ms".into(),
            });
            let volume = mean_volume(kit, path).await?;
            checks.push(Check {
                name: "loudness".into(),
                pass: volume.is_some_and(|v| v > MIN_MEAN_VOLUME_DB),
                value: volume.map_or_else(|| "silent".into(), |v| format!("{v:.1} dB")),
                expect: "> -40 dB mean".into(),
            });
        }
        None => checks.push(Check {
            name: "audio".into(),
            pass: false,
            value: "no audio stream".into(),
            expect: "an audio stream".into(),
        }),
    }
    let p10 = motion_p10(kit, path, out_dir).await?;
    checks.push(Check {
        name: "motion".into(),
        pass: p10.is_some_and(|m| m > MIN_MOTION_P10),
        value: p10.map_or_else(|| "n/a".into(), |m| format!("{m:.2}")),
        expect: "p10 > 0.15 (not a held frame)".into(),
    });
    let barred = barred_samples(kit, path, video.duration).await?;
    checks.push(Check {
        name: "bars".into(),
        pass: barred * 2 < BAR_SAMPLES,
        value: format!("{barred}/{BAR_SAMPLES} sampled frames barred"),
        expect: "no letterbox or pillarbox bars".into(),
    });
    let black = black_edges(kit, path, video.duration).await?;
    checks.push(Check {
        name: "blackEdges".into(),
        pass: black.is_empty(),
        value: if black.is_empty() {
            "none".into()
        } else {
            black.join(", ")
        },
        expect: "no black frames at the head or tail".into(),
    });
    let contact_sheet = contact_sheet(kit, path, video.duration, out_dir, &stem).await?;
    let pass = checks.iter().all(|c| c.pass);
    Ok(QaReport {
        path: path.to_path_buf(),
        probe,
        checks,
        contact_sheet,
        pass,
    })
}

fn input(path: &Path) -> Vec<OsString> {
    vec![
        "-hide_banner".into(),
        "-nostats".into(),
        "-i".into(),
        path.into(),
    ]
}

async fn mean_volume(kit: &MediaKit, path: &Path) -> Result<Option<f64>> {
    let mut args = input(path);
    args.extend(["-map", "0:a:0", "-af", "volumedetect", "-f", "null", "-"].map(OsString::from));
    let out = kit.ffmpeg(&args, None, ANALYSE_TIMEOUT).await?;
    Ok(after_marker(&out.stderr, "mean_volume:"))
}

/// The first number after `marker` in ffmpeg's log (`mean_volume: -23.4 dB`).
fn after_marker(log: &str, marker: &str) -> Option<f64> {
    log.lines().find_map(|line| {
        let rest = line.split(marker).nth(1)?;
        rest.split_whitespace().next()?.parse().ok()
    })
}

async fn motion_p10(kit: &MediaKit, path: &Path, dir: &Path) -> Result<Option<f64>> {
    // A name of our own: it goes into the filter graph, where ',' ':' or quotes would break it.
    let name = format!(".motion-{}.txt", std::process::id());
    let mut args = input(path);
    args.extend(
        [
            "-an",
            "-vf",
            &format!(
                "crop=iw*0.6:ih*0.75:iw*0.2:0,scale=320:240,tblend=all_mode=difference,\
                 signalstats,metadata=print:key=lavfi.signalstats.YAVG:file={name}"
            ),
            "-f",
            "null",
            "-",
        ]
        .map(OsString::from),
    );
    kit.ffmpeg(&args, Some(dir), ANALYSE_TIMEOUT).await?;
    let file = dir.join(&name);
    let text = fs::read_to_string(&file)
        .await
        .map_err(GfError::io(format!("reading {}", file.display())))?;
    let _ = fs::remove_file(&file).await;
    let values: Vec<f64> = text
        .lines()
        .filter_map(|l| l.strip_prefix("lavfi.signalstats.YAVG="))
        .filter_map(|v| v.trim().parse().ok())
        .collect();
    Ok(percentile10(values))
}

fn percentile10(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 10).copied()
}

async fn barred_samples(kit: &MediaKit, path: &Path, duration: f64) -> Result<u32> {
    let mut barred = 0;
    for i in 0..BAR_SAMPLES {
        let at = duration * (f64::from(i) + 0.5) / f64::from(BAR_SAMPLES);
        let mut args: Vec<OsString> = vec![
            "-hide_banner".into(),
            "-nostats".into(),
            "-v".into(),
            "error".into(),
            "-ss".into(),
            format!("{at:.3}").into(),
        ];
        args.extend(["-i".into(), path.into()]);
        args.extend(
            [
                "-frames:v",
                "1",
                "-vf",
                &format!("scale={BAR_W}:{BAR_H},format=gray"),
                "-f",
                "rawvideo",
                "-",
            ]
            .map(OsString::from),
        );
        let out = kit.ffmpeg(&args, None, ANALYSE_TIMEOUT).await?;
        if has_bars(&out.stdout, BAR_W, BAR_H) {
            barred += 1;
        }
    }
    Ok(barred)
}

/// Whether a grey frame has flat black bars on both opposite sides.
fn has_bars(gray: &[u8], w: usize, h: usize) -> bool {
    if w == 0 || h == 0 || gray.len() < w * h {
        return false;
    }
    let pixel = |x: usize, y: usize| gray.get(y * w + x).copied().unwrap_or(0);
    let dark_row = |y: usize| (0..w).all(|x| pixel(x, y) <= BAR_MAX_LUMA);
    let dark_col = |x: usize| (0..h).all(|y| pixel(x, y) <= BAR_MAX_LUMA);
    let top = (0..h).take_while(|&y| dark_row(y)).count();
    if top == h {
        return false; // a black frame, not bars
    }
    let bottom = (0..h).rev().take_while(|&y| dark_row(y)).count();
    let left = (0..w).take_while(|&x| dark_col(x)).count();
    let right = (0..w).rev().take_while(|&x| dark_col(x)).count();
    #[allow(
        clippy::cast_precision_loss,
        reason = "frame sides are a few hundred pixels"
    )]
    let share = |n: usize, of: usize| n as f64 / of as f64;
    (share(top, h) >= MIN_BAR_SHARE && share(bottom, h) >= MIN_BAR_SHARE)
        || (share(left, w) >= MIN_BAR_SHARE && share(right, w) >= MIN_BAR_SHARE)
}

async fn black_edges(kit: &MediaKit, path: &Path, duration: f64) -> Result<Vec<String>> {
    let mut args = input(path);
    args.extend(
        [
            "-an",
            "-vf",
            "blackdetect=d=0.1:pix_th=0.10",
            "-f",
            "null",
            "-",
        ]
        .map(OsString::from),
    );
    let out = kit.ffmpeg(&args, None, ANALYSE_TIMEOUT).await?;
    Ok(black_spans(&out.stderr)
        .into_iter()
        .filter_map(|(start, end)| {
            if start <= 0.05 {
                Some(format!("head 0-{end:.2} s"))
            } else if end >= duration - 0.05 {
                Some(format!("tail {start:.2}-{duration:.2} s"))
            } else {
                None
            }
        })
        .collect())
}

/// `black_start:0 black_end:0.5` spans from blackdetect's log.
fn black_spans(log: &str) -> Vec<(f64, f64)> {
    log.lines()
        .filter_map(|l| {
            Some((
                after_marker(l, "black_start:")?,
                after_marker(l, "black_end:")?,
            ))
        })
        .collect()
}

/// Frames, columns and rows of a contact sheet for `duration` seconds.
fn sheet_layout(duration: f64) -> (u32, u32, u32) {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 1..=MAX_SHEET_FRAMES first"
    )]
    let frames = duration.round().clamp(1.0, f64::from(MAX_SHEET_FRAMES)) as u32;
    let columns = frames.min(SHEET_COLUMNS);
    (frames, columns, frames.div_ceil(columns))
}

async fn contact_sheet(
    kit: &MediaKit,
    path: &Path,
    duration: f64,
    dir: &Path,
    stem: &str,
) -> Result<PathBuf> {
    let (frames, columns, rows) = sheet_layout(duration);
    let fps = f64::from(frames) / duration.max(0.001);
    let out = dir.join(format!("{stem}_1fps.png"));
    let mut args: Vec<OsString> = vec!["-y".into(), "-v".into(), "error".into()];
    args.extend(input(path));
    args.extend(
        [
            "-an",
            "-vf",
            &format!("fps={fps:.6},scale=420:-2,tile={columns}x{rows}"),
            "-frames:v",
            "1",
            "-update",
            "1",
        ]
        .map(OsString::from),
    );
    args.push(out.clone().into());
    kit.ffmpeg(&args, None, ANALYSE_TIMEOUT).await?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(top: usize, bottom: usize, left: usize, right: usize) -> Vec<u8> {
        let (w, h) = (BAR_W, BAR_H);
        let mut f = vec![120u8; w * h];
        for y in 0..h {
            for x in 0..w {
                if y < top || y >= h - bottom || x < left || x >= w - right {
                    f[y * w + x] = 16;
                }
            }
        }
        f
    }

    #[test]
    fn test_should_detect_letterbox_and_pillarbox_bars() {
        assert!(has_bars(&frame(18, 18, 0, 0), BAR_W, BAR_H));
        assert!(has_bars(&frame(0, 0, 40, 40), BAR_W, BAR_H));
        assert!(!has_bars(&frame(18, 0, 0, 0), BAR_W, BAR_H));
        assert!(!has_bars(&frame(0, 0, 0, 0), BAR_W, BAR_H));
        assert!(!has_bars(&vec![16u8; BAR_W * BAR_H], BAR_W, BAR_H));
        assert!(!has_bars(&[], BAR_W, BAR_H));
    }

    #[test]
    fn test_should_not_take_a_dark_scene_with_detail_for_bars() {
        let mut f = frame(18, 18, 0, 0);
        f[3 * BAR_W + 100] = 90; // a lamp in the dark top rows
        f[(BAR_H - 2) * BAR_W + 5] = 90;
        assert!(!has_bars(&f, BAR_W, BAR_H));
    }

    #[test]
    fn test_should_parse_ffmpeg_analysis_logs() {
        let vol = "[Parsed_volumedetect_0 @ 0x1] mean_volume: -23.4 dB\n[..] max_volume: -2.0 dB";
        assert_eq!(after_marker(vol, "mean_volume:"), Some(-23.4));
        let black = "[blackdetect @ 0x1] black_start:0 black_end:0.5 \
                     black_duration:0.5\n[blackdetect @ 0x1] black_start:7.6 black_end:8 \
                     black_duration:0.4";
        assert_eq!(black_spans(black), vec![(0.0, 0.5), (7.6, 8.0)]);
    }

    #[test]
    fn test_should_take_the_tenth_percentile() {
        let values: Vec<f64> = (0..20).map(f64::from).collect();
        assert_eq!(percentile10(values), Some(2.0));
        assert_eq!(percentile10(vec![]), None);
    }

    #[test]
    fn test_should_lay_out_contact_sheets() {
        assert_eq!(sheet_layout(8.0), (8, 6, 2));
        assert_eq!(sheet_layout(3.0), (3, 3, 1));
        assert_eq!(sheet_layout(0.2), (1, 1, 1));
        assert_eq!(sheet_layout(600.0), (120, 6, 20));
    }
}
