//! Redaction of token-like strings before anything reaches a log or a file.

use std::fmt::Write;

const MIN_TOKEN_RUN: usize = 120;

/// Replace every run of 120+ token characters (`[A-Za-z0-9_-]`) with `<redacted:N>`.
///
/// reCAPTCHA tokens, signed URL signatures and cookies all look like this; nothing legitimate
/// in a Flow payload does.
///
/// ```
/// let token = "a".repeat(200);
/// assert_eq!(flow_wire::redact_tokens(&format!("[\"{token}\",1]")), "[\"<redacted:200>\",1]");
/// ```
#[must_use]
pub fn redact_tokens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.len() >= MIN_TOKEN_RUN {
            let _ = write!(out, "<redacted:{}>", run.len());
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}
