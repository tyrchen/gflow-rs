//! The write log: one JSON line per attempt of a token-bearing write, with what Flow answered
//! and how its reCAPTCHA token was minted.
//!
//! Flow refuses a write as "unusual activity" when Google's reCAPTCHA Enterprise scores the token
//! too low, and it never says why. The score depends on the account's recent volume, the pace of
//! requests, the browser and the network, so the evidence is the history: [`WriteLog::since`]
//! and [`summarize`] turn it into the pattern `gf dev writes` shows. Nothing secret is kept: no
//! token, no prompt, no cookie.

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use tokio::fs;

use crate::{GfError, Result, ledger::append_json_line};

/// Token-bearing writes in a day above which unusual-activity refusals become likely.
pub const DAILY_WRITE_WARNING: usize = 90;

/// How a token was minted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MintTrace {
    /// The mint page was opened (navigated) for this token rather than reused.
    pub fresh_page: bool,
    /// Milliseconds spent opening and loading the page (0 when reused).
    pub page_ms: u64,
    /// Milliseconds the fresh page dwelt before minting (0 when reused or disabled).
    #[serde(default)]
    pub warmup_ms: u64,
    /// Milliseconds from a loaded page to the token.
    pub mint_ms: u64,
    /// How many times the page script was asked before it returned a token.
    pub polls: u32,
    /// Seconds since the previous token of this browser (none: the first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_s: Option<u64>,
    /// Tokens this page had minted before this one.
    pub page_mints: u32,
    /// Seconds since this Chrome started.
    pub browser_age_s: u64,
}

/// What became of one attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WriteOutcome {
    /// Flow accepted it.
    Accepted,
    /// Refused as unusual activity (not billed).
    Refused,
    /// Rejected as a bad request (not billed).
    Rejected,
    /// Refused by the content policy (not billed).
    ContentPolicy,
    /// Sent, outcome unknown.
    Indeterminate,
    /// Never reached Flow.
    NotSent,
    /// No token: the page did not mint one.
    MintFailed,
}

/// One attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteRecord {
    /// Unix seconds.
    pub at: u64,
    /// The profile.
    pub profile: String,
    /// The RPC.
    pub rpcid: String,
    /// The reCAPTCHA action (`IMAGE_GENERATION`, `VIDEO_GENERATION`).
    pub action: String,
    /// 0 for the first send, 1 for the retry from a fresh browser.
    pub attempt: u8,
    /// What became of it.
    pub outcome: WriteOutcome,
    /// `headless` or `headed`.
    pub visibility: String,
    /// Chrome's major version.
    pub chrome: u32,
    /// Whether a proxy was configured.
    pub proxy: bool,
    /// How the token was minted (none when minting failed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mint: Option<MintTrace>,
}

impl WriteRecord {
    /// Stamp `at` with the current time.
    #[must_use]
    pub fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }
}

/// The write log file.
#[derive(Debug, Clone)]
pub struct WriteLog {
    path: PathBuf,
}

impl WriteLog {
    /// The log at `path`.
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Its path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append one record (mode 0600).
    ///
    /// # Errors
    ///
    /// [`GfError::Io`] on a write failure.
    pub async fn append(&self, record: &WriteRecord) -> Result<()> {
        append_json_line(&self.path, record).await
    }

    /// The readable records at or after `at` (unix seconds), oldest first.
    ///
    /// # Errors
    ///
    /// [`GfError::Io`] when the file exists but cannot be read.
    pub async fn since(&self, at: u64) -> Result<Vec<WriteRecord>> {
        let text = match fs::read_to_string(&self.path).await {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(GfError::io(format!("reading {}", self.path.display()))(e)),
        };
        Ok(text
            .lines()
            .filter_map(|l| serde_json::from_str::<WriteRecord>(l).ok())
            .filter(|r| r.at >= at)
            .collect())
    }
}

/// The pattern in a stretch of the log.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteSummary {
    /// Attempts in the stretch.
    pub attempts: usize,
    /// Accepted ones.
    pub accepted: usize,
    /// Unusual-activity refusals.
    pub refused: usize,
    /// Attempts in the last hour.
    pub last_hour: usize,
    /// Refusals in the last hour.
    pub refused_last_hour: usize,
    /// Refusals in a row at the end of the log.
    pub refusal_streak: usize,
    /// Accepted attempts before the first refusal of the stretch (none: no refusal).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted_before_first_refusal: Option<usize>,
    /// Seconds since the last accepted attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since_last_accepted_s: Option<u64>,
    /// Median mint time of accepted attempts, in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mint_ms_accepted: Option<u64>,
    /// Median mint time of refused attempts, in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mint_ms_refused: Option<u64>,
    /// Refused attempts whose token came from a reused page.
    pub refused_on_reused_page: usize,
}

/// Summarize `records` (oldest first) as of `now`.
#[must_use]
pub fn summarize(records: &[WriteRecord], now: u64) -> WriteSummary {
    let is = |o: WriteOutcome| move |r: &&WriteRecord| r.outcome == o;
    let hour_ago = now.saturating_sub(3600);
    let recent: Vec<&WriteRecord> = records.iter().filter(|r| r.at >= hour_ago).collect();
    let first_refusal = records
        .iter()
        .position(|r| r.outcome == WriteOutcome::Refused);
    let minted = |o: WriteOutcome| {
        median(
            records
                .iter()
                .filter(is(o))
                .filter_map(|r| r.mint.map(|m| m.mint_ms))
                .collect(),
        )
    };
    WriteSummary {
        attempts: records.len(),
        accepted: records.iter().filter(is(WriteOutcome::Accepted)).count(),
        refused: records.iter().filter(is(WriteOutcome::Refused)).count(),
        last_hour: recent.len(),
        refused_last_hour: recent
            .iter()
            .filter(|r| r.outcome == WriteOutcome::Refused)
            .count(),
        refusal_streak: records
            .iter()
            .rev()
            .take_while(|r| r.outcome == WriteOutcome::Refused)
            .count(),
        accepted_before_first_refusal: first_refusal.map(|i| {
            records
                .iter()
                .take(i)
                .filter(is(WriteOutcome::Accepted))
                .count()
        }),
        since_last_accepted_s: records
            .iter()
            .rev()
            .find(|r| r.outcome == WriteOutcome::Accepted)
            .map(|r| now.saturating_sub(r.at)),
        mint_ms_accepted: minted(WriteOutcome::Accepted),
        mint_ms_refused: minted(WriteOutcome::Refused),
        refused_on_reused_page: records
            .iter()
            .filter(is(WriteOutcome::Refused))
            .filter(|r| r.mint.is_some_and(|m| !m.fresh_page))
            .count(),
    }
}

/// A warning when the recent pattern makes a refusal likely: a refusal in the last hour that no
/// accepted request has followed yet, or a day's volume at [`DAILY_WRITE_WARNING`]. Once a
/// request passes after a refusal, the account has recovered and the warning stops.
#[must_use]
pub fn pressure(s: &WriteSummary) -> Option<String> {
    if s.refused_last_hour > 0 && s.refusal_streak > 0 {
        Some(format!(
            "Flow refused {} request(s) as unusual activity in the last hour; another refusal is \
             likely until the account has rested 30-60 minutes (`gf dev writes`)",
            s.refused_last_hour
        ))
    } else if s.attempts >= DAILY_WRITE_WARNING {
        Some(format!(
            "{} token-bearing requests in the last 24 h; above about {DAILY_WRITE_WARNING} a day \
             Flow starts refusing as unusual activity, so spread the rest over another day",
            s.attempts
        ))
    } else {
        None
    }
}

fn median(mut values: Vec<u64>) -> Option<u64> {
    values.sort_unstable();
    values.get(values.len() / 2).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(at: u64, outcome: WriteOutcome, fresh_page: bool, mint_ms: u64) -> WriteRecord {
        WriteRecord {
            at,
            profile: "default".into(),
            rpcid: "ogiZ0b".into(),
            action: "IMAGE_GENERATION".into(),
            attempt: 0,
            outcome,
            visibility: "headless".into(),
            chrome: 158,
            proxy: false,
            mint: Some(MintTrace {
                fresh_page,
                mint_ms,
                ..MintTrace::default()
            }),
        }
    }

    #[test]
    fn test_should_summarize_the_refusal_pattern() {
        let now = 10_000;
        let records = [
            record(1_000, WriteOutcome::Accepted, true, 900),
            record(2_000, WriteOutcome::Accepted, false, 300),
            record(9_000, WriteOutcome::Accepted, false, 400),
            record(9_500, WriteOutcome::Refused, false, 50),
            record(9_510, WriteOutcome::Refused, true, 60),
        ];
        let s = summarize(&records, now);
        assert_eq!((s.attempts, s.accepted, s.refused), (5, 3, 2));
        assert_eq!((s.last_hour, s.refused_last_hour), (3, 2));
        assert_eq!(s.refusal_streak, 2);
        assert_eq!(s.accepted_before_first_refusal, Some(3));
        assert_eq!(s.since_last_accepted_s, Some(1_000));
        assert_eq!(s.mint_ms_accepted, Some(400));
        assert_eq!(s.mint_ms_refused, Some(60));
        assert_eq!(s.refused_on_reused_page, 1);
    }

    #[test]
    fn test_should_warn_on_a_recent_refusal_or_a_heavy_day() {
        let now = 100_000;
        let quiet = summarize(&[record(now - 10, WriteOutcome::Accepted, true, 1)], now);
        assert_eq!(pressure(&quiet), None);
        let refused = summarize(&[record(now - 10, WriteOutcome::Refused, true, 1)], now);
        assert!(pressure(&refused).is_some_and(|m| m.contains("last hour")));
        let recovered = summarize(
            &[
                record(now - 20, WriteOutcome::Refused, true, 1),
                record(now - 10, WriteOutcome::Accepted, true, 1),
            ],
            now,
        );
        assert_eq!(pressure(&recovered), None);
        let heavy: Vec<_> = (0..DAILY_WRITE_WARNING as u64)
            .map(|i| record(now - 80_000 + i, WriteOutcome::Accepted, false, 1))
            .collect();
        assert!(pressure(&summarize(&heavy, now)).is_some_and(|m| m.contains("24 h")));
    }

    #[test]
    fn test_should_read_records_written_before_warmup_was_logged() {
        let old = r#"{"at":1,"profile":"p","rpcid":"r","action":"a","attempt":0,"outcome":"accepted","visibility":"headless","chrome":1,"proxy":false,"mint":{"freshPage":true,"pageMs":1,"mintMs":1,"polls":1,"pageMints":0,"browserAgeS":1}}"#;
        let record: WriteRecord = serde_json::from_str(old).expect("old record");
        assert_eq!(record.mint.map(|m| m.warmup_ms), Some(0));
    }

    #[test]
    fn test_should_summarize_an_empty_log() {
        let s = summarize(&[], 10);
        assert_eq!(s, WriteSummary::default());
    }

    #[tokio::test]
    async fn test_should_append_and_read_records_since_a_time() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = WriteLog::new(dir.path().join("writes.jsonl"));
        assert_eq!(log.since(0).await.expect("missing file").len(), 0);
        for at in [10, 20, 30] {
            log.append(&record(at, WriteOutcome::Accepted, true, 1))
                .await
                .expect("append");
        }
        let records = log.since(20).await.expect("since");
        assert_eq!(records.iter().map(|r| r.at).collect::<Vec<_>>(), [20, 30]);
    }
}
