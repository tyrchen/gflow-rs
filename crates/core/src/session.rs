//! The credentials a Flow call carries: the cookie header and the user agent.

use std::{
    fmt,
    time::{SystemTime, UNIX_EPOCH},
};

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use tokio::{fs, io::AsyncWriteExt};

use crate::{GfError, Result, profile::Profile};

const FLOW_HOST: &str = "flow.google.com";

/// The cookies and user agent of a signed-in browser profile.
#[derive(Clone)]
pub struct Session {
    cookies: SecretString,
    /// The user agent to send (the profile's Chrome, reduced form).
    pub user_agent: String,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("cookies", &"<redacted>")
            .field("user_agent", &self.user_agent)
            .finish()
    }
}

/// A cookie as the browser reports it.
#[derive(Debug, Clone, Deserialize)]
pub struct BrowserCookie {
    /// Name.
    pub name: String,
    /// Value.
    pub value: String,
    /// Domain (a leading dot marks a domain cookie).
    pub domain: String,
}

impl Session {
    /// The session a browser on this profile would present to `https://flow.google.com/`:
    /// every cookie whose domain matches the host (RFC 6265 §5.1.3).
    ///
    /// Returns `None` when no cookie applies (a profile that never signed in).
    #[must_use]
    pub fn from_cookies(cookies: &[BrowserCookie], user_agent: String) -> Option<Self> {
        let header = cookies
            .iter()
            .filter(|c| !c.name.is_empty() && !c.value.is_empty() && domain_matches(&c.domain))
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ");
        (!header.is_empty()).then(|| Self {
            cookies: SecretString::from(header),
            user_agent,
        })
    }

    /// The `cookie` header value. Only for the request itself.
    #[must_use]
    pub fn cookie_header(&self) -> &str {
        self.cookies.expose_secret()
    }

    /// Persist this session for reads that do not start Chrome (mode 0600).
    ///
    /// # Errors
    ///
    /// [`GfError::Io`] on a write failure.
    pub async fn save(&self, profile: &Profile) -> Result<()> {
        let snapshot = Snapshot {
            cookie_header: self.cookie_header().to_owned(),
            user_agent: self.user_agent.clone(),
            saved_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        };
        let path = profile.snapshot_file();
        let tmp = path.with_extension("json.tmp");
        let body = serde_json::to_vec(&snapshot)
            .map_err(|e| GfError::Usage(format!("encoding session: {e}")))?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options
            .open(&tmp)
            .await
            .map_err(GfError::io(format!("writing {}", tmp.display())))?;
        file.write_all(&body)
            .await
            .map_err(GfError::io("writing session snapshot"))?;
        file.sync_all()
            .await
            .map_err(GfError::io("writing session snapshot"))?;
        fs::rename(&tmp, &path)
            .await
            .map_err(GfError::io(format!("replacing {}", path.display())))
    }

    /// The saved session, when there is a readable one.
    pub async fn load(profile: &Profile) -> Option<Self> {
        let bytes = fs::read(profile.snapshot_file()).await.ok()?;
        let snapshot: Snapshot = serde_json::from_slice(&bytes).ok()?;
        (!snapshot.cookie_header.is_empty()).then(|| Self {
            cookies: SecretString::from(snapshot.cookie_header),
            user_agent: snapshot.user_agent,
        })
    }

    /// Forget the saved session.
    pub async fn forget(profile: &Profile) {
        // A missing snapshot is already forgotten.
        let _ = fs::remove_file(profile.snapshot_file()).await;
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Snapshot {
    cookie_header: String,
    user_agent: String,
    saved_at: u64,
}

/// RFC 6265 §5.1.3 against `flow.google.com`: a leading dot is a domain cookie, none is host-only.
fn domain_matches(domain: &str) -> bool {
    let domain = domain.to_ascii_lowercase();
    match domain.strip_prefix('.') {
        Some(suffix) => FLOW_HOST == suffix || FLOW_HOST.ends_with(&format!(".{suffix}")),
        None => domain == FLOW_HOST,
    }
}

/// The user agent Chrome `major` sends, in reduced form, for this platform.
#[must_use]
pub fn reduced_user_agent(major: u32) -> String {
    let platform = if cfg!(target_os = "macos") {
        "Macintosh; Intel Mac OS X 10_15_7"
    } else if cfg!(target_os = "windows") {
        "Windows NT 10.0; Win64; x64"
    } else {
        "X11; Linux x86_64"
    };
    format!(
        "Mozilla/5.0 ({platform}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 \
         Safari/537.36"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(name: &str, domain: &str) -> BrowserCookie {
        BrowserCookie {
            name: name.into(),
            value: "v".into(),
            domain: domain.into(),
        }
    }

    #[test]
    fn test_should_send_only_cookies_matching_flow_host() {
        let cookies = [
            cookie("SID", ".google.com"),
            cookie("OSID", "flow.google.com"),
            cookie("X", "accounts.google.com"),
            cookie("Y", ".labs.google"),
            cookie("Z", ".oogle.com"),
        ];
        let s = Session::from_cookies(&cookies, "ua".into()).expect("session");
        assert_eq!(s.cookie_header(), "SID=v; OSID=v");
        assert!(Session::from_cookies(&[cookie("X", "example.com")], "ua".into()).is_none());
    }

    #[test]
    fn test_should_redact_cookies_in_debug() {
        let s =
            Session::from_cookies(&[cookie("SID", ".google.com")], "ua".into()).expect("session");
        assert!(!format!("{s:?}").contains("SID=v"));
    }

    #[tokio::test]
    async fn test_should_round_trip_snapshot_privately() {
        let dir = tempfile::tempdir().expect("tempdir");
        let profile = Profile {
            name: "p".parse().expect("name"),
            dir: dir.path().into(),
        };
        let s =
            Session::from_cookies(&[cookie("SID", ".google.com")], "ua".into()).expect("session");
        s.save(&profile).await.expect("save");
        let loaded = Session::load(&profile).await.expect("load");
        assert_eq!(loaded.cookie_header(), "SID=v");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = tokio::fs::metadata(profile.snapshot_file())
                .await
                .expect("meta")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        Session::forget(&profile).await;
        assert!(Session::load(&profile).await.is_none());
    }
}
