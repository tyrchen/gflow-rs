//! The command line.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use gflow_core::{
    film::{compose::Node, run::Stage},
    profile::ProfileName,
    video::{Resolution, VideoModel},
};
use gflow_wire::{
    ProjectId, WorkflowId,
    rpc::{ImageAspect, ImageModel, VideoAspect},
};

/// Make videos with your Google Flow credits.
#[derive(Debug, Parser)]
#[command(
    name = "gf",
    version,
    about,
    propagate_version = true,
    after_help = "Getting started:
  gf auth login                      sign in once (a Chrome window opens)
  gf credits                         balance and pricing tier
  gf film init && gf film run        a film from a YAML manifest (images first, credits later)

Every command takes --json (one document on stdout) and exits 0 ok, 1 error, 2 usage, 3 signed
out, 4 still rendering, 10 refused, 11 content policy, 12 credits, 13 maybe billed (never
resend), 14 rejected or reply drift, 15 Chrome or ffmpeg missing, 130 interrupted."
)]
pub struct Cli {
    /// The profile (Google account) to use.
    #[arg(long, global = true, env = "GF_PROFILE")]
    pub profile: Option<ProfileName>,
    /// Print one JSON document on stdout.
    #[arg(long, global = true)]
    pub json: bool,
    /// More logging on stderr (-v, -vv).
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    pub verbose: u8,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Sign in and manage profiles.
    #[command(subcommand)]
    Auth(AuthCommand),
    /// Show the credit balance.
    Credits,
    /// List Flow's model catalog.
    Models,
    /// Manage Flow projects.
    #[command(subcommand)]
    Project(ProjectCommand),
    /// Upload a local image into a project and print its media id.
    Upload(UploadArgs),
    /// Generate images (they spend the daily image quota, not credits).
    #[command(subcommand)]
    Image(ImageCommand),
    /// Generate, follow and download videos (they spend credits).
    #[command(subcommand)]
    Video(VideoCommand),
    /// Make a film from a YAML manifest: plates, keyframes, clips, the cut.
    #[command(subcommand)]
    Film(FilmCommand),
    /// Check a clip or a cut: objective metrics and a 1 fps contact sheet to review by eye.
    #[command(after_help = "Example:
  gf qa night-shift.film/cut/night-shift.mp4 --json

Checks: audio/video length gap, audio start, loudness, motion (held frames), black bars, black
head/tail frames. The contact sheet (one frame a second, six to a row) is for the review no
metric replaces: scale drift, objects from nowhere, identity swaps, wardrobe changes, axis jumps.")]
    Qa {
        /// The video.
        path: PathBuf,
        /// Where to write the contact sheet (default: outputDir/qa).
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Show the credit ledger: every billable request gf sent, and what it cost.
    Ledger {
        /// How many lines.
        #[arg(short = 'n', long, default_value_t = 20, value_parser = clap::value_parser!(u16).range(1..=1000))]
        lines: u16,
    },
    /// Measurement tools for Flow's wire protocol.
    #[command(subcommand)]
    Dev(DevCommand),
}

#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// Sign in to Google in a Chrome window and save the session as a profile.
    Login {
        /// How long to wait for the sign-in, in seconds.
        #[arg(long, default_value_t = 900, value_parser = clap::value_parser!(u64).range(30..=3600))]
        timeout: u64,
    },
    /// Check that the profile is signed in.
    Status,
    /// List profiles.
    List,
    /// Make a profile the default.
    Use {
        /// The profile.
        name: ProfileName,
    },
    /// Delete a profile and its Google session.
    Logout {
        /// Confirm the deletion.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// List recent projects.
    List,
    /// Create a project.
    Create {
        /// Its title.
        #[arg(value_parser = title)]
        title: String,
    },
    /// Rename a project.
    Rename {
        /// The project id.
        id: ProjectId,
        /// The new title.
        #[arg(value_parser = title)]
        title: String,
    },
    /// Delete a project.
    Rm {
        /// The project id.
        id: ProjectId,
        /// Confirm the deletion.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Debug, Args)]
pub struct ProjectArg {
    /// The project (default: a project titled "gf", created when missing).
    #[arg(long)]
    pub project: Option<ProjectId>,
}

#[derive(Debug, Args)]
pub struct UploadArgs {
    /// The image (PNG, JPEG, WebP or GIF, at most 20 MB).
    pub file: PathBuf,
    #[command(flatten)]
    pub project: ProjectArg,
}

#[derive(Debug, Subcommand)]
pub enum ImageCommand {
    /// Generate images from a prompt, optionally with reference images.
    #[command(after_help = "Examples:
  gf image gen \"a lighthouse at night, rain\" -a 16:9 -n 2
  gf image gen \"the same keeper, inside the lamp room\" --ref keeper.png --ref room.png")]
    Gen(ImageGenArgs),
}

#[derive(Debug, Args)]
pub struct ImageGenArgs {
    /// The prompt.
    #[arg(value_parser = prompt)]
    pub prompt: String,
    /// The model.
    #[arg(short, long, default_value = "nano2")]
    pub model: ImageModel,
    /// The aspect ratio (1:1, 9:16, 16:9, 3:4, 4:3).
    #[arg(short, long, default_value = "16:9")]
    pub aspect: ImageAspect,
    /// How many images (1-4).
    #[arg(short = 'n', long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=4))]
    pub count: u8,
    /// A reference image: a local file (uploaded first) or `MEDIA_ID=NAME` already in the project.
    #[arg(long = "ref", value_name = "FILE|MEDIA_ID=NAME")]
    pub refs: Vec<String>,
    /// Where to save the images (default: outputDir from the configuration).
    #[arg(short, long)]
    pub out: Option<PathBuf>,
    /// Send a request shape that was never measured on the live service.
    #[arg(long)]
    pub allow_unmeasured: bool,
    /// Show the browser window.
    #[arg(long)]
    pub headed: bool,
    #[command(flatten)]
    pub project: ProjectArg,
}

#[derive(Debug, Subcommand)]
pub enum VideoCommand {
    /// Generate a clip from a prompt (text-to-video) or from a start frame (image-to-video).
    #[command(after_help = "Examples:
  gf video gen \"rain on a tin roof at dusk\" -d 4 -r 360p --dry-run     price only
  gf video gen \"slow push-in\" --frame still.png -d 6 -r 360p          a 6 credit draft
  gf video gen \"slow push-in\" --frame MEDIA_ID -d 8 --max-credits 30  720p, capped")]
    Gen(VideoGenArgs),
    /// Show where a generation stands.
    Status(RecordArgs),
    /// Wait for a generation to finish.
    Wait {
        #[command(flatten)]
        record: RecordArgs,
        /// How long to wait, in seconds (default: videoTimeoutSecs).
        #[arg(long, value_parser = clap::value_parser!(u64).range(10..=7200))]
        timeout: Option<u64>,
    },
    /// Download a finished clip.
    Download {
        #[command(flatten)]
        record: RecordArgs,
        /// The directory (default: outputDir/videos).
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Export a finished clip at 1080p (0 credits) and download it.
    Upscale {
        /// The clip's workflow id (`recordId` in `gf video gen --json`).
        #[arg(
            value_name = "WORKFLOW_ID",
            help = "The clip's workflow id (recordId in gf video gen --json)"
        )]
        workflow: WorkflowId,
        /// The clip's aspect ratio.
        #[arg(short, long, default_value = "16:9")]
        aspect: VideoAspect,
        /// The directory (default: outputDir/videos).
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Show the browser window.
        #[arg(long)]
        headed: bool,
        #[command(flatten)]
        project: ProjectArg,
    },
}

#[derive(Debug, Args)]
pub struct RecordArgs {
    /// The record id (a workflow id, or `<workflow>_upsampled`).
    #[arg(value_parser = record_id)]
    pub record: String,
    #[command(flatten)]
    pub project: ProjectArg,
}

#[derive(Debug, Args)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent command-line switches"
)]
pub struct VideoGenArgs {
    /// The prompt.
    #[arg(value_parser = prompt)]
    pub prompt: String,
    /// A start frame: a local image (uploaded first) or the media id of an image in the project.
    #[arg(short, long, value_name = "FILE|MEDIA_ID")]
    pub frame: Option<String>,
    /// The model.
    #[arg(short, long, default_value = "omni-1.2")]
    pub model: VideoModel,
    /// The aspect ratio (16:9 or 9:16).
    #[arg(short, long, default_value = "16:9")]
    pub aspect: VideoAspect,
    /// The length in seconds (omni-1.2: 3-15; veo-lite: 4, 6, 8).
    #[arg(short, long, default_value_t = 8, value_parser = clap::value_parser!(u8).range(3..=15))]
    pub duration: u8,
    /// The resolution (360p drafts cost a third; omni-1.2 only).
    #[arg(short, long, default_value = "720p")]
    pub resolution: Resolution,
    /// The most credits this command may spend (default: maxCredits).
    #[arg(long)]
    pub max_credits: Option<u64>,
    /// Print the price and send nothing.
    #[arg(long)]
    pub dry_run: bool,
    /// Return right after Flow accepts the request (exit 4) instead of waiting for the clip.
    #[arg(long)]
    pub no_wait: bool,
    /// How long to wait for the clip, in seconds (default: videoTimeoutSecs).
    #[arg(long, value_parser = clap::value_parser!(u64).range(10..=7200))]
    pub timeout: Option<u64>,
    /// Where to save the clip (default: outputDir/videos).
    #[arg(short, long)]
    pub out: Option<PathBuf>,
    /// Send a request shape that was never measured on the live service.
    #[arg(long)]
    pub allow_unmeasured: bool,
    /// Show the browser window.
    #[arg(long)]
    pub headed: bool,
    #[command(flatten)]
    pub project: ProjectArg,
}

#[derive(Debug, Subcommand)]
pub enum FilmCommand {
    /// Write a starter manifest.
    Init {
        /// The file to create.
        #[arg(default_value = "film.yaml")]
        file: PathBuf,
        /// Replace an existing file.
        #[arg(long)]
        force: bool,
    },
    /// Check a manifest: limits, prompt length, risky words, dialogue pace, reference counts.
    Lint {
        #[command(flatten)]
        film: FilmArg,
        /// Treat unmeasured request shapes as warnings.
        #[arg(long)]
        allow_unmeasured: bool,
    },
    /// Show every node, its prompt, its status and the clips' exact price (sends nothing billable).
    Plan {
        #[command(flatten)]
        film: FilmArg,
        /// Print the assembled prompts too.
        #[arg(long)]
        prompts: bool,
    },
    /// Make the film: plates and keyframes (free), then, with --through and --yes, clips and the
    /// cut.
    #[command(after_help = "Typical sequence:
  gf film run                                              plates + keyframes, then stop
  gf film pick s01 2                                       choose a keyframe per shot
  gf film run --through clips --yes --max-credits 30 --shots s01    one paid trial clip
  gf film run --through cut --yes --max-credits 150                 the rest, the cut, QA
  gf film run --through clips --yes --redo clip:s03                 make one clip again

A re-run only makes what changed; a clip already paid for is never made again unless you
--redo it, and a clip whose submit outcome is unknown is never resent on its own.")]
    Run(FilmRunArgs),
    /// Choose keyframe candidate N (from 1) for a shot; review.html shows the candidates.
    Pick {
        /// The shot id.
        shot: String,
        /// The candidate number.
        #[arg(value_parser = clap::value_parser!(u8).range(1..=4))]
        n: u8,
        #[command(flatten)]
        film: FilmArg,
    },
    /// Assemble the cut from the finished clips and check it.
    Cut {
        #[command(flatten)]
        film: FilmArg,
        /// Re-assemble even when nothing changed.
        #[arg(long)]
        force: bool,
    },
    /// Show where every node stands.
    Status {
        #[command(flatten)]
        film: FilmArg,
    },
}

#[derive(Debug, Args)]
pub struct FilmArg {
    /// The manifest.
    #[arg(default_value = "film.yaml")]
    pub manifest: PathBuf,
}

#[derive(Debug, Args)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent command-line switches"
)]
pub struct FilmRunArgs {
    #[command(flatten)]
    pub film: FilmArg,
    /// How far to go: keys (free, stops at the gate), clips (credits; needs --yes), cut.
    #[arg(long, default_value = "keys")]
    pub through: Stage,
    /// Approve spending credits on clips.
    #[arg(long)]
    pub yes: bool,
    /// The most credits this run may spend (default: maxCredits).
    #[arg(long)]
    pub max_credits: Option<u64>,
    /// Spend only on these shots' clips (comma-separated); the cut then waits for a full run.
    #[arg(long, value_delimiter = ',')]
    pub shots: Vec<String>,
    /// Forget a node so it is made again: cast:ID, set:ID, angle:SET/ANGLE, prop:ID, key:SHOT,
    /// clip:SHOT.
    #[arg(long, value_name = "NODE")]
    pub redo: Vec<Node>,
    /// Pick the first candidate of every shot without a pick.
    #[arg(long)]
    pub auto_pick: bool,
    /// Send request shapes that were never measured on the live service.
    #[arg(long)]
    pub allow_unmeasured: bool,
    /// How long to wait for the clips, in seconds (default: videoTimeoutSecs).
    #[arg(long, value_parser = clap::value_parser!(u64).range(10..=7200))]
    pub timeout: Option<u64>,
    /// Show the browser window.
    #[arg(long)]
    pub headed: bool,
}

#[derive(Debug, Subcommand)]
pub enum DevCommand {
    /// Record Flow's batchexecute traffic while you use Flow in a Chrome window (redacted JSONL).
    Capture {
        /// The output file.
        #[arg(short, long, default_value = "gf-capture.jsonl")]
        out: PathBuf,
    },
    /// Print (or save) the raw, redacted reply of a read, for measuring reply shapes.
    Read {
        /// What to read.
        what: RawRead,
        /// Save to this file instead of printing.
        #[arg(short, long)]
        out: Option<PathBuf>,
        #[command(flatten)]
        project: ProjectArg,
    },
    /// Show recent token-bearing writes and the pattern behind unusual-activity refusals.
    #[command(
        after_help = "Examples:\n  gf dev writes                 # the last 24 hours\n  gf dev \
                      writes --hours 2 --json"
    )]
    Writes {
        /// How many hours back to look.
        #[arg(long, default_value_t = 24, value_parser = clap::value_parser!(u16).range(1..=720))]
        hours: u16,
        /// How many of the latest attempts to list.
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u16).range(1..=1000))]
        limit: u16,
    },
    /// Measure how often headless reCAPTCHA tokens are accepted: N one-image generations.
    MintProbe {
        /// How many generations.
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u8).range(1..=20))]
        runs: u8,
        /// Show the browser window (the control arm).
        #[arg(long)]
        headed: bool,
        #[command(flatten)]
        project: ProjectArg,
    },
}

/// A read whose raw reply `gf dev read` shows.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum RawRead {
    /// `nzlxg`: the balance.
    Credits,
    /// `HTrJv`: the model catalog.
    Catalog,
    /// `UpteDb`: the project list.
    Projects,
    /// `Zzl0ze`: every record in a project.
    Contents,
}

const MAX_PROMPT_BYTES: usize = 4000;
const MAX_TITLE_BYTES: usize = 200;

fn prompt(s: &str) -> Result<String, String> {
    bounded_text(s, MAX_PROMPT_BYTES, "prompt")
}

/// A workflow id, optionally with Flow's `_upsampled` suffix.
fn record_id(s: &str) -> Result<String, String> {
    let base = s.strip_suffix("_upsampled").unwrap_or(s);
    if gflow_wire::is_uuid(base) {
        Ok(s.to_ascii_lowercase())
    } else {
        Err(format!("{s:?} is not a record id"))
    }
}

fn title(s: &str) -> Result<String, String> {
    bounded_text(s, MAX_TITLE_BYTES, "title")
}

/// Non-empty, at most `max` bytes, no control characters other than newlines.
fn bounded_text(s: &str, max: usize, what: &str) -> Result<String, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(format!("the {what} is empty"));
    }
    if trimmed.len() > max {
        return Err(format!("the {what} is longer than {max} bytes"));
    }
    if trimmed.chars().any(|c| c.is_control() && c != '\n') {
        return Err(format!("the {what} contains control characters"));
    }
    Ok(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn test_should_have_a_consistent_command_tree() {
        Cli::command().debug_assert();
    }

    #[test]
    fn test_should_bound_prompts() {
        assert!(prompt("  a cat ").is_ok_and(|p| p == "a cat"));
        assert!(prompt("").is_err());
        assert!(prompt(&"x".repeat(MAX_PROMPT_BYTES + 1)).is_err());
        assert!(prompt("a\u{0007}b").is_err());
    }
}
