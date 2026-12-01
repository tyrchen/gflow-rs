//! The command line.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use flow_wire::{
    ProjectId,
    rpc::{ImageAspect, ImageModel},
};
use gf_core::profile::ProfileName;

/// Make videos with your Google Flow credits.
#[derive(Debug, Parser)]
#[command(name = "gf", version, about, propagate_version = true)]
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
pub enum DevCommand {
    /// Record Flow's batchexecute traffic while you use Flow in a Chrome window (redacted JSONL).
    Capture {
        /// The output file.
        #[arg(short, long, default_value = "gf-capture.jsonl")]
        out: PathBuf,
    },
    /// Save Flow's raw model catalog (HTrJv), for analysing per-model costs and limits.
    Catalog {
        /// The output file.
        #[arg(short, long, default_value = "gf-catalog.json")]
        out: PathBuf,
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

const MAX_PROMPT_BYTES: usize = 4000;
const MAX_TITLE_BYTES: usize = 200;

fn prompt(s: &str) -> Result<String, String> {
    bounded_text(s, MAX_PROMPT_BYTES, "prompt")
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
