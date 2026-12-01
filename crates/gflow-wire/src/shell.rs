//! The session tokens embedded in Flow's app shell HTML.

use std::fmt;

use crate::WireError;

/// The three values a `batchexecute` call needs besides the cookies.
///
/// Scraped from `GET https://flow.google.com/`: `SNlM0e` is the XSRF token sent as `at`,
/// `FdrFJe` the session id sent as `f.sid`, `cfb2h` the build label sent as `bl`.
#[derive(Clone, PartialEq, Eq)]
pub struct ShellTokens {
    /// The XSRF token (`at` form field). Sensitive: never logged.
    pub at: String,
    /// The session id (`f.sid` query parameter).
    pub fsid: Option<String>,
    /// The frontend build label (`bl` query parameter), e.g.
    /// `boq_labs-ai-sandbox-frontend_20261110.00_p0`.
    pub bl: Option<String>,
}

impl fmt::Debug for ShellTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShellTokens")
            .field("at", &"<redacted>")
            .field("fsid", &self.fsid)
            .field("bl", &self.bl)
            .finish()
    }
}

const MAX_TOKEN_BYTES: usize = 512;

impl ShellTokens {
    /// Read the tokens from the app shell HTML.
    ///
    /// # Errors
    ///
    /// [`WireError::SignedOut`] when the shell carries no `at` token, which is what the
    /// signed-out page looks like.
    ///
    /// ```
    /// let html = r#"<script>WIZ_global_data = {"SNlM0e":"AKx:1","FdrFJe":"-123","cfb2h":"boq_labs_20261110.00_p0"};</script>"#;
    /// let tokens = gflow_wire::ShellTokens::from_html(html)?;
    /// assert_eq!(tokens.bl.as_deref(), Some("boq_labs_20261110.00_p0"));
    /// # Ok::<(), gflow_wire::WireError>(())
    /// ```
    pub fn from_html(html: &str) -> Result<Self, WireError> {
        let at = wiz_value(html, "SNlM0e")
            .filter(|v| !v.is_empty() && v.len() <= MAX_TOKEN_BYTES)
            .ok_or(WireError::SignedOut)?;
        let fsid = wiz_value(html, "FdrFJe")
            .filter(|v| v.len() <= 32 && v.bytes().all(|b| b.is_ascii_digit() || b == b'-'));
        let bl = wiz_value(html, "cfb2h").filter(|v| is_build_label(v));
        Ok(Self {
            at: at.to_owned(),
            fsid: fsid.map(str::to_owned),
            bl: bl.map(str::to_owned),
        })
    }
}

/// The value of `"<key>":"<value>"` in the shell's `WIZ_global_data`.
fn wiz_value<'a>(html: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\":\"");
    let start = html.find(&needle)? + needle.len();
    let rest = html.get(start..)?;
    let end = rest.find('"')?;
    rest.get(..end)
}

/// `boq_[A-Za-z0-9._-]{1,80}`: the build label is remote input and goes into a URL.
fn is_build_label(v: &str) -> bool {
    v.strip_prefix("boq_").is_some_and(|rest| {
        (1..=80).contains(&rest.len())
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_read_tokens_from_signed_in_shell() {
        let html = r#"x "SNlM0e":"AKxyz:17" y "FdrFJe":"-6843" z "cfb2h":"boq_labs-ai-sandbox-frontend_20261110.00_p0""#;
        let t = ShellTokens::from_html(html).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(t.at, "AKxyz:17");
        assert_eq!(t.fsid.as_deref(), Some("-6843"));
        assert_eq!(
            t.bl.as_deref(),
            Some("boq_labs-ai-sandbox-frontend_20261110.00_p0")
        );
    }

    #[test]
    fn test_should_report_signed_out_shell() {
        assert_eq!(
            ShellTokens::from_html("<html>sign in</html>"),
            Err(WireError::SignedOut)
        );
        assert_eq!(
            ShellTokens::from_html(r#""SNlM0e":"""#),
            Err(WireError::SignedOut)
        );
    }

    #[test]
    fn test_should_drop_malformed_optional_tokens() {
        let t = ShellTokens::from_html(r#""SNlM0e":"a" "FdrFJe":"x&y" "cfb2h":"evil/../""#)
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(t.fsid.is_none());
        assert!(t.bl.is_none());
    }

    #[test]
    fn test_should_redact_at_in_debug() {
        let t = ShellTokens {
            at: "secret".into(),
            fsid: None,
            bl: None,
        };
        assert!(!format!("{t:?}").contains("secret"));
    }
}
