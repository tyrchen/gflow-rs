//! Human and JSON output. JSON goes to stdout as one document; logs and prompts go to stderr.

use std::io::Write;

use gflow_core::GfError;
use serde::Serialize;
use serde_json::json;

/// Where results go.
#[derive(Debug, Clone, Copy)]
pub struct Output {
    json: bool,
}

impl Output {
    pub const fn new(json: bool) -> Self {
        Self { json }
    }

    /// Print a result: `{"status":"ok", ...value}` in JSON mode, else `human()`.
    pub fn ok<T: Serialize>(self, value: &T, human: impl FnOnce() -> String) {
        let mut stdout = std::io::stdout().lock();
        let text = if self.json {
            let mut doc = serde_json::to_value(value)
                .unwrap_or_else(|e| json!({ "encodingError": e.to_string() }));
            if let Some(obj) = doc.as_object_mut() {
                obj.insert("status".into(), json!("ok"));
            } else {
                doc = json!({ "status": "ok", "result": doc });
            }
            serde_json::to_string_pretty(&doc).unwrap_or_default()
        } else {
            human()
        };
        // A closed stdout (`gf … | head`) is not an error worth reporting.
        let _ = writeln!(stdout, "{text}");
    }

    /// A progress note on stderr (suppressed in JSON mode).
    pub fn note(self, text: &str) {
        if !self.json {
            let _ = writeln!(std::io::stderr().lock(), "{text}");
        }
    }

    /// Report a failure together with what was done before it: in JSON the failure document
    /// gains `key`; otherwise `human` is printed on stderr before the error.
    pub fn fail_with<T: Serialize>(
        self,
        error: &GfError,
        key: &str,
        value: &T,
        human: impl FnOnce() -> String,
    ) {
        if self.json {
            let mut doc = fail_document(error);
            if let (Some(obj), Ok(extra)) = (doc.as_object_mut(), serde_json::to_value(value)) {
                obj.insert(key.to_owned(), extra);
            }
            let _ = writeln!(
                std::io::stdout().lock(),
                "{}",
                serde_json::to_string_pretty(&doc).unwrap_or_default()
            );
        } else {
            let text = human();
            if !text.is_empty() {
                let _ = writeln!(std::io::stderr().lock(), "{text}");
            }
            self.fail(error);
        }
    }

    /// Report a failure.
    pub fn fail(self, error: &GfError) {
        if self.json {
            let doc = fail_document(error);
            let _ = writeln!(
                std::io::stdout().lock(),
                "{}",
                serde_json::to_string_pretty(&doc).unwrap_or_default()
            );
        } else {
            let mut stderr = std::io::stderr().lock();
            let _ = writeln!(stderr, "error: {error}");
            if error.charged() == gflow_core::Charged::Maybe {
                let _ = writeln!(
                    stderr,
                    "note: Flow may have accepted (and billed) this request; it was not resent."
                );
            }
        }
    }
}

/// The JSON failure document: `{"status":"fail","error":{class, message, charged, nextAction,
/// exitCode, …details}}`.
pub fn fail_document(error: &GfError) -> serde_json::Value {
    let mut detail = json!({
        "class": error.class(),
        "message": error.to_string(),
        "charged": error.charged(),
        "nextAction": error.next_action(),
        "exitCode": error.exit_code(),
    });
    if let (Some(obj), Some(serde_json::Value::Object(extra))) =
        (detail.as_object_mut(), error.details())
    {
        obj.extend(extra);
    }
    json!({ "status": "fail", "error": detail })
}

/// Render rows as an aligned text table.
pub fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if let Some(w) = widths.get_mut(i) {
                *w = (*w).max(cell.chars().count());
            }
        }
    }
    let line = |cells: Vec<String>| {
        cells
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c:<width$}", width = widths.get(i).copied().unwrap_or(0)))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_owned()
    };
    let mut out = vec![line(headers.iter().map(|h| (*h).to_owned()).collect())];
    out.extend(rows.iter().map(|r| line(r.clone())));
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_render_the_failure_contract() {
        let doc = fail_document(&GfError::StillRunning {
            record_id: "W".into(),
            project: "P".into(),
        });
        assert_eq!(doc["status"], "fail");
        let error = &doc["error"];
        assert_eq!(error["class"], "stillRunning");
        assert_eq!(error["charged"], "yes");
        assert_eq!(error["nextAction"], "wait");
        assert_eq!(error["exitCode"], 4);
        assert_eq!(error["recordId"], "W");
        assert_eq!(error["project"], "P");
        let plain = fail_document(&GfError::Usage("bad".into()));
        assert_eq!(plain["error"]["class"], "usage");
        assert_eq!(plain["error"]["nextAction"], "fixInput");
    }

    #[test]
    fn test_should_align_tables() {
        let t = table(&["A", "BB"], &[vec!["xyz".into(), "1".into()]]);
        assert_eq!(t, "A    BB\nxyz  1");
    }
}
