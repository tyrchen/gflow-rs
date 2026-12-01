//! The single error type of gf, with what each failure means for credits and what to do next.

use std::{io, path::PathBuf, time::Duration};

use gflow_wire::WireError;
use serde::Serialize;
use thiserror::Error;

/// Result alias over [`GfError`].
pub type Result<T, E = GfError> = std::result::Result<T, E>;

/// Whether a failed operation may have spent credits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Charged {
    /// Flow accepted the billable request.
    Yes,
    /// Nothing billable reached Flow, or Flow said it billed nothing.
    No,
    /// The request reached Flow and the outcome is unknown.
    Maybe,
}

/// What the caller should do after a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NextAction {
    /// Fix the command line or configuration.
    FixInput,
    /// Sign in again (`gf auth login`).
    Reauth,
    /// Check the project for the result before running anything again; never blindly resend.
    Reconcile,
    /// Wait (a cooldown or a rate limit), then retry.
    Wait,
    /// Retry; nothing was sent.
    Retry,
    /// Install or repair a local dependency (Chrome, ffmpeg).
    Install,
    /// Report it: Flow's frontend probably changed.
    Report,
}

/// Every way a gf operation can fail.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum GfError {
    /// Bad arguments or configuration.
    #[error("{0}")]
    Usage(String),
    /// A request shape that was never measured on the live service.
    #[error("unmeasured request shape: {0} (pass --allow-unmeasured to send it anyway)")]
    Unmeasured(String),
    /// No profile exists, or the named one does not.
    #[error("no signed-in profile{}: run `gf auth login`", .0.as_deref().map_or_else(String::new, |p| format!(" named {p:?}")))]
    NoProfile(Option<String>),
    /// The profile's Google session is signed out or revoked.
    #[error(
        "profile {profile:?} is signed out of Google Flow: run `gf auth login --profile {profile}`"
    )]
    SignedOut {
        /// The profile name.
        profile: String,
    },
    /// Flow refused the request as unusual activity, twice. Nothing was billed.
    #[error(
        "Flow refused the request as unusual activity (not billed); wait 30-60 minutes before \
         retrying (`gf dev writes` shows the recent pattern)"
    )]
    Refused,
    /// Flow rejected the request as malformed. Nothing was billed.
    #[error(
        "Flow rejected {rpcid} as an invalid request (not billed): this request shape does not \
         match what Flow expects"
    )]
    Rejected {
        /// The rpc id.
        rpcid: String,
    },
    /// Flow refused the content. Nothing was billed.
    #[error("Flow refused the content: {reason} (not billed); change the prompt or references")]
    ContentPolicy {
        /// The safety reason Flow named.
        reason: String,
    },
    /// The balance or the cap does not cover the request.
    #[error("{0}")]
    Credits(String),
    /// A token-bearing write was sent and its outcome is unknown: it must not be resent.
    #[error(
        "{rpcid}: {cause}; the request was sent once and not resent — check project {project} \
         before retrying"
    )]
    Indeterminate {
        /// The rpc id.
        rpcid: String,
        /// Why the outcome is unknown.
        cause: String,
        /// The project to check.
        project: String,
    },
    /// Flow accepted the request and the generation is still running.
    #[error(
        "{record_id} is still rendering; check later with `gf video wait {record_id} --project \
         {project}`"
    )]
    StillRunning {
        /// The record to poll.
        record_id: String,
        /// Its project.
        project: String,
    },
    /// Flow failed the generation.
    #[error("Flow failed the generation {record_id}: {message}")]
    GenerationFailed {
        /// The record.
        record_id: String,
        /// Flow's reason.
        message: String,
    },
    /// Flow's reply did not have the measured shape.
    #[error("Flow's reply changed shape: {0}")]
    Drift(#[source] WireError),
    /// Flow is throttling this account.
    #[error("Flow is rate-limiting this account; retry after {} s", .retry_after.as_secs())]
    RateLimited {
        /// How long to wait.
        retry_after: Duration,
    },
    /// Google Chrome is missing or failed to start.
    #[error("Google Chrome is unavailable: {0}")]
    Chrome(String),
    /// Another Chrome window holds the profile.
    #[error("profile directory {0} is in use by another Chrome window: quit it and retry")]
    ProfileInUse(PathBuf),
    /// ffmpeg or ffprobe is missing.
    #[error("ffmpeg is unavailable: {0}")]
    MediaTool(String),
    /// ffmpeg or ffprobe failed.
    #[error("ffmpeg: {0}")]
    Ffmpeg(String),
    /// A DevTools protocol failure.
    #[error("Chrome DevTools: {0}")]
    Cdp(String),
    /// A network failure before anything billable was sent, or on a read.
    #[error("network: {0}")]
    Network(String),
    /// A media download failed.
    #[error("download: {0}")]
    Download(String),
    /// The user interrupted gf (Ctrl-C, SIGTERM). A billable request may have been in flight.
    #[error(
        "interrupted; if a billable request was in flight it was not resent: check `gf ledger` \
         (and `gf film status`) before running it again"
    )]
    Interrupted,
    /// Nobody completed the Google sign-in in time.
    #[error("no sign-in completed within {seconds} s: run `gf auth login` again")]
    LoginTimeout {
        /// How long gf waited.
        seconds: u64,
    },
    /// A local I/O failure.
    #[error("{context}: {source}")]
    Io {
        /// What was being done.
        context: String,
        /// The cause.
        #[source]
        source: io::Error,
    },
}

impl GfError {
    /// Wrap an I/O error with what was being done.
    pub fn io(context: impl Into<String>) -> impl FnOnce(io::Error) -> Self {
        let context = context.into();
        move |source| Self::Io { context, source }
    }

    /// The process exit code (the stable core: 0 ok, 1 error, 2 usage, 3 auth, 4 still running,
    /// 10 refused, 11 content policy, 12 credits, 13 indeterminate, 14 wire drift, 15 local
    /// dependency).
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::Usage(_) | Self::Unmeasured(_) => 2,
            Self::NoProfile(_) | Self::SignedOut { .. } | Self::LoginTimeout { .. } => 3,
            Self::StillRunning { .. } => 4,
            Self::Refused => 10,
            Self::ContentPolicy { .. } => 11,
            Self::Credits(_) => 12,
            Self::Indeterminate { .. } => 13,
            Self::Drift(_) | Self::Rejected { .. } => 14,
            Self::Chrome(_) | Self::ProfileInUse(_) | Self::MediaTool(_) => 15,
            Self::Interrupted => 130,
            Self::RateLimited { .. }
            | Self::GenerationFailed { .. }
            | Self::Cdp(_)
            | Self::Network(_)
            | Self::Download(_)
            | Self::Ffmpeg(_)
            | Self::Io { .. } => 1,
        }
    }

    /// Whether the failure may have spent credits.
    #[must_use]
    pub const fn charged(&self) -> Charged {
        match self {
            Self::StillRunning { .. } => Charged::Yes,
            Self::Indeterminate { .. } | Self::GenerationFailed { .. } | Self::Interrupted => {
                Charged::Maybe
            }
            _ => Charged::No,
        }
    }

    /// What to do next.
    #[must_use]
    pub const fn next_action(&self) -> NextAction {
        match self {
            Self::Usage(_)
            | Self::Unmeasured(_)
            | Self::ContentPolicy { .. }
            | Self::Credits(_) => NextAction::FixInput,
            Self::NoProfile(_) | Self::SignedOut { .. } | Self::LoginTimeout { .. } => {
                NextAction::Reauth
            }
            Self::Indeterminate { .. } | Self::GenerationFailed { .. } | Self::Interrupted => {
                NextAction::Reconcile
            }
            Self::Refused | Self::RateLimited { .. } | Self::StillRunning { .. } => {
                NextAction::Wait
            }
            Self::Drift(_) | Self::Rejected { .. } => NextAction::Report,
            Self::Chrome(_) | Self::MediaTool(_) => NextAction::Install,
            Self::ProfileInUse(_)
            | Self::Cdp(_)
            | Self::Network(_)
            | Self::Download(_)
            | Self::Ffmpeg(_)
            | Self::Io { .. } => NextAction::Retry,
        }
    }

    /// A stable machine name for the error class.
    #[must_use]
    pub const fn class(&self) -> &'static str {
        match self {
            Self::Usage(_) => "usage",
            Self::Unmeasured(_) => "unmeasured",
            Self::NoProfile(_) => "noProfile",
            Self::SignedOut { .. } => "signedOut",
            Self::Refused => "refused",
            Self::ContentPolicy { .. } => "contentPolicy",
            Self::Credits(_) => "credits",
            Self::Indeterminate { .. } => "indeterminate",
            Self::Drift(_) => "wireDrift",
            Self::Rejected { .. } => "rejected",
            Self::StillRunning { .. } => "stillRunning",
            Self::GenerationFailed { .. } => "generationFailed",
            Self::RateLimited { .. } => "rateLimited",
            Self::Chrome(_) => "chromeUnavailable",
            Self::ProfileInUse(_) => "profileInUse",
            Self::Cdp(_) => "cdp",
            Self::Network(_) => "network",
            Self::Download(_) => "download",
            Self::MediaTool(_) => "ffmpegUnavailable",
            Self::Ffmpeg(_) => "ffmpeg",
            Self::Io { .. } => "io",
            Self::Interrupted => "interrupted",
            Self::LoginTimeout { .. } => "loginTimeout",
        }
    }
}

impl GfError {
    /// Structured fields a script needs to act on the failure (`recordId`, `project`, …).
    #[must_use]
    pub fn details(&self) -> Option<serde_json::Value> {
        use serde_json::json;
        match self {
            Self::StillRunning { record_id, project } => {
                Some(json!({ "recordId": record_id, "project": project }))
            }
            Self::Indeterminate { rpcid, project, .. } => {
                Some(json!({ "rpcid": rpcid, "project": project }))
            }
            Self::GenerationFailed { record_id, .. } => Some(json!({ "recordId": record_id })),
            Self::Rejected { rpcid } => Some(json!({ "rpcid": rpcid })),
            Self::ContentPolicy { reason } => Some(json!({ "reason": reason })),
            Self::SignedOut { profile } => Some(json!({ "profile": profile })),
            Self::RateLimited { retry_after } => {
                Some(json!({ "retryAfterSecs": retry_after.as_secs() }))
            }
            Self::ProfileInUse(path) => Some(json!({ "path": path })),
            _ => None,
        }
    }
}

impl From<WireError> for GfError {
    fn from(e: WireError) -> Self {
        match e {
            WireError::Unmeasured(what) => Self::Unmeasured(what),
            other => Self::Drift(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_mark_only_indeterminate_as_maybe_charged() {
        let e = GfError::Indeterminate {
            rpcid: "YhhmEf".into(),
            cause: "timeout".into(),
            project: "p".into(),
        };
        assert_eq!(
            (e.exit_code(), e.charged(), e.next_action()),
            (13, Charged::Maybe, NextAction::Reconcile)
        );
        assert_eq!(GfError::Refused.charged(), Charged::No);
        assert_eq!(GfError::Refused.exit_code(), 10);
    }

    #[test]
    fn test_should_map_unmeasured_wire_error_to_usage_exit() {
        let e: GfError = WireError::Unmeasured("x".into()).into();
        assert_eq!(e.exit_code(), 2);
    }
}
