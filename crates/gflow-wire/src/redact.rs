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
/// assert_eq!(gflow_wire::redact_tokens(&format!("[\"{token}\",1]")), "[\"<redacted:200>\",1]");
/// ```
#[must_use]
pub fn redact_tokens(text: &str) -> String {
    redact_runs(&redact_signed_query(text))
}

/// URL query parameters that make a link a bearer credential, whatever their length.
const SIGNED_PARAMS: [&str; 4] = ["signature=", "x-goog-signature=", "googleaccessid=", "sig="];

/// Blank the values of signed-URL query parameters (`Signature=…`): up to the next `&`, quote,
/// backslash or whitespace.
fn redact_signed_query(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let hit = SIGNED_PARAMS.iter().find(|p| {
            lower.get(i..).is_some_and(|rest| rest.starts_with(*p))
                && (i == 0 || matches!(text.as_bytes().get(i - 1), Some(b'?' | b'&')))
        });
        if let Some(param) = hit {
            out.push_str(text.get(i..i + param.len()).unwrap_or(param));
            i += param.len();
            let end = text
                .get(i..)
                .and_then(|rest| {
                    rest.find(|c: char| matches!(c, '&' | '"' | '\\' | '\'') || c.is_whitespace())
                })
                .map_or(text.len(), |n| i + n);
            out.push_str("<redacted>");
            i = end;
        } else {
            let c = text.get(i..).and_then(|r| r.chars().next()).unwrap_or(' ');
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

fn redact_runs(text: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_redact_short_url_signatures() {
        let url = r#"["https://flow-content.google/video/x?Expires=1&Signature=abc123&k=v"]"#;
        assert_eq!(
            redact_tokens(url),
            r#"["https://flow-content.google/video/x?Expires=1&Signature=<redacted>&k=v"]"#
        );
        assert_eq!(redact_tokens("no signature here"), "no signature here");
        assert_eq!(redact_tokens("a?sig=x y"), "a?sig=<redacted> y");
    }
}
