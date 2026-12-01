//! The credit ledger: one JSON line per event of every token-bearing write, append-only.
//!
//! A write is recorded **before** it is sent (`pending`, with the estimate and the balance), then
//! again when Flow answers (`accepted` / `refused` / `indeterminate`), and once more when the
//! generation finishes (`done` / `failed`, with the balance after it). A pending line with nothing
//! after it is a request whose outcome must be reconciled in Flow.

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use tokio::{fs, io::AsyncWriteExt};

use crate::{GfError, Result, profile::create_private_dir};

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LedgerEvent {
    /// About to send.
    Pending,
    /// Flow accepted the request.
    Accepted,
    /// Nothing reached Flow (a local or connection failure before the send).
    NotSent,
    /// Flow refused or rejected it without billing.
    Refused,
    /// Sent, outcome unknown.
    Indeterminate,
    /// The generation finished.
    Done,
    /// The generation failed.
    Failed,
}

/// One ledger line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LedgerEntry {
    /// Unix seconds.
    pub at: u64,
    /// The request this line belongs to (a client request id).
    pub request: String,
    /// What happened.
    pub event: LedgerEvent,
    /// The profile.
    pub profile: String,
    /// The project.
    pub project: String,
    /// The wire key.
    pub wire_key: String,
    /// The estimate, in credits.
    pub estimate: u64,
    /// The balance read with the event, when one was read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance: Option<u64>,
    /// The generation record, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_id: Option<String>,
    /// What the balance moved by between `pending` and `done`/`failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charged: Option<i64>,
    /// A short note (an error class, a cause).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl LedgerEntry {
    /// A line for `event` with the time set now and no optional fields.
    #[must_use]
    pub fn new(
        event: LedgerEvent,
        request: &str,
        profile: &str,
        project: &str,
        wire_key: &str,
        estimate: u64,
    ) -> Self {
        Self {
            at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            request: request.to_owned(),
            event,
            profile: profile.to_owned(),
            project: project.to_owned(),
            wire_key: wire_key.to_owned(),
            estimate,
            balance: None,
            record_id: None,
            charged: None,
            note: None,
        }
    }
}

/// The ledger file.
#[derive(Debug, Clone)]
pub struct Ledger {
    path: PathBuf,
}

impl Ledger {
    /// The ledger at `path`.
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Its path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append one line (mode 0600, created when missing).
    ///
    /// # Errors
    ///
    /// [`GfError::Io`] on a write failure.
    pub async fn append(&self, entry: &LedgerEntry) -> Result<()> {
        append_json_line(&self.path, entry).await
    }

    /// The last `n` readable lines, oldest first.
    ///
    /// # Errors
    ///
    /// [`GfError::Io`] when the file exists but cannot be read.
    pub async fn tail(&self, n: usize) -> Result<Vec<LedgerEntry>> {
        let text = match fs::read_to_string(&self.path).await {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(GfError::io(format!("reading {}", self.path.display()))(e)),
        };
        let entries: Vec<LedgerEntry> = text
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        let skip = entries.len().saturating_sub(n);
        Ok(entries.into_iter().skip(skip).collect())
    }
}

/// Append `value` as one JSON line to `path` (file mode 0600, directory created private), and
/// sync it.
pub(crate) async fn append_json_line(path: &Path, value: &impl Serialize) -> Result<()> {
    if let Some(dir) = path.parent() {
        create_private_dir(dir).await?;
    }
    let mut line = serde_json::to_string(value)
        .map_err(|e| GfError::Usage(format!("encoding {}: {e}", path.display())))?;
    line.push('\n');
    let mut options = fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(path)
        .await
        .map_err(GfError::io(format!("opening {}", path.display())))?;
    file.write_all(line.as_bytes())
        .await
        .map_err(GfError::io(format!("writing {}", path.display())))?;
    file.sync_data()
        .await
        .map_err(GfError::io(format!("writing {}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_should_append_and_tail() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ledger = Ledger::new(dir.path().join("ledger.jsonl"));
        for (i, event) in [
            LedgerEvent::Pending,
            LedgerEvent::Accepted,
            LedgerEvent::Done,
        ]
        .into_iter()
        .enumerate()
        {
            let mut e = LedgerEntry::new(event, "R", "p", "proj", "k", 5);
            e.charged = (event == LedgerEvent::Done).then_some(5);
            e.note = Some(i.to_string());
            ledger.append(&e).await.expect("append");
        }
        let tail = ledger.tail(2).await.expect("tail");
        assert_eq!(
            tail.iter().map(|e| e.event).collect::<Vec<_>>(),
            [LedgerEvent::Accepted, LedgerEvent::Done]
        );
        assert_eq!(tail.last().and_then(|e| e.charged), Some(5));
        let missing = Ledger::new(dir.path().join("none"));
        assert_eq!(missing.tail(5).await.expect("empty"), Vec::new());
    }
}
