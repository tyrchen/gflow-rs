//! Media downloads from Flow's signed URLs, and atomic saving.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use gflow_wire::rpc::UploadMime;
use reqwest::{Client, Url};
use tokio::{fs, io::AsyncWriteExt};

use crate::{GfError, Result, profile::create_private_dir};

const ALLOWED_HOST_SUFFIXES: [&str; 4] = [
    "flow-content.google",
    "googleusercontent.com",
    "googleapis.com",
    "google.com",
];

/// How long one media download may take (a clip is tens of MB; links can be slow).
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

/// Largest image gf will download.
pub const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
/// Largest clip gf will download.
pub const MAX_VIDEO_BYTES: u64 = 1024 * 1024 * 1024;

/// Whether `url` is an https URL on a Google media host.
#[must_use]
pub fn is_allowed_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    parsed.scheme() == "https"
        && ALLOWED_HOST_SUFFIXES
            .iter()
            .any(|s| host == *s || host.ends_with(&format!(".{s}")))
}

/// Fetch a signed media URL: allowlisted host, no cookies, no redirects, bounded size, and the
/// stated size checked when Flow gave one.
///
/// # Errors
///
/// [`GfError::Download`] on any refusal or mismatch.
pub async fn fetch(
    http: &Client,
    url: &str,
    expected_size: Option<u64>,
    max_bytes: u64,
) -> Result<Vec<u8>> {
    if !is_allowed_url(url) {
        return Err(GfError::Download(
            "refusing a media URL outside Google's media hosts".into(),
        ));
    }
    let mut response = http
        .get(url)
        .timeout(DOWNLOAD_TIMEOUT)
        .send()
        .await
        .map_err(|e| GfError::Download(format!("request failed: {}", e.without_url())))?;
    if response.status().as_u16() != 200 {
        return Err(GfError::Download(format!(
            "the media host answered HTTP {}",
            response.status().as_u16()
        )));
    }
    if response.content_length().is_some_and(|n| n > max_bytes) {
        return Err(GfError::Download(format!(
            "media larger than {max_bytes} bytes"
        )));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| GfError::Download(format!("reading failed: {}", e.without_url())))?
    {
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > max_bytes {
            return Err(GfError::Download(format!(
                "media larger than {max_bytes} bytes"
            )));
        }
    }
    if let Some(expected) = expected_size.filter(|&n| n != bytes.len() as u64) {
        return Err(GfError::Download(format!(
            "expected {expected} bytes, got {}",
            bytes.len()
        )));
    }
    Ok(bytes)
}

/// The extension the bytes' magic numbers name (`mp4` for an ISO media file).
#[must_use]
pub fn sniff_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.get(4..8) == Some(b"ftyp") {
        return Some("mp4");
    }
    UploadMime::sniff(bytes).map(UploadMime::extension)
}

/// Write `bytes` to `dir/<stem>.<ext>` atomically, never overwriting: an existing file gets a
/// `-1`, `-2`, … suffix.
///
/// # Errors
///
/// [`GfError::Download`] for bytes of an unknown type; [`GfError::Io`] on a write failure.
pub async fn save(dir: &Path, stem: &str, bytes: &[u8]) -> Result<PathBuf> {
    let ext = sniff_extension(bytes).ok_or_else(|| {
        GfError::Download("the downloaded file is not a known image or video".into())
    })?;
    create_private_dir(dir).await?;
    let mut path = dir.join(format!("{stem}.{ext}"));
    let mut n = 1;
    while fs::try_exists(&path).await.unwrap_or(false) {
        path = dir.join(format!("{stem}-{n}.{ext}"));
        n += 1;
    }
    let tmp = path.with_extension(format!("{ext}.part"));
    let mut file = fs::File::create(&tmp)
        .await
        .map_err(GfError::io(format!("creating {}", tmp.display())))?;
    file.write_all(bytes)
        .await
        .map_err(GfError::io(format!("writing {}", tmp.display())))?;
    file.sync_all()
        .await
        .map_err(GfError::io(format!("writing {}", tmp.display())))?;
    fs::rename(&tmp, &path)
        .await
        .map_err(GfError::io(format!("renaming {}", path.display())))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case("https://flow-content.google/video/x?Signature=s", true)]
    #[case("https://lh3.googleusercontent.com/a", true)]
    #[case("http://flow-content.google/video/x", false)]
    #[case("https://flow-content.google.evil.com/x", false)]
    #[case("https://evilgoogle.com/x", false)]
    #[case("not a url", false)]
    fn test_should_allow_only_google_media_hosts(#[case] url: &str, #[case] allowed: bool) {
        assert_eq!(is_allowed_url(url), allowed);
    }

    #[tokio::test]
    async fn test_should_save_without_overwriting() {
        let dir = tempfile::tempdir().expect("tempdir");
        let png = b"\x89PNG\r\n\x1a\nrest";
        let first = save(dir.path(), "m", png).await.expect("save");
        let second = save(dir.path(), "m", png).await.expect("save");
        assert_eq!(first.file_name().and_then(|n| n.to_str()), Some("m.png"));
        assert_eq!(second.file_name().and_then(|n| n.to_str()), Some("m-1.png"));
        assert!(save(dir.path(), "x", b"<html>").await.is_err());
    }

    #[test]
    fn test_should_sniff_mp4() {
        assert_eq!(sniff_extension(b"\0\0\0\x18ftypmp42"), Some("mp4"));
    }
}
