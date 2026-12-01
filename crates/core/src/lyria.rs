//! Music from Google's Lyria on the Gemini API (`lyria-3.5`).
//!
//! Lyria is billed to the Gemini API key's Google Cloud account (about $0.08 a track, no free
//! tier), never to Flow credits. The key is read from `GEMINI_API_KEY`, else from the file named
//! by the `geminiApiKeyFile` setting, else from `$XDG_CONFIG_HOME/gemini/api-key`
//! (`~/.config/gemini/api-key`). It is never printed, logged or written anywhere.

use std::{
    env,
    path::{Path, PathBuf},
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{Client, Proxy, StatusCode};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::fs;

use crate::{GfError, Result, config::Config};

/// The Gemini API's Interactions endpoint.
const ENDPOINT: &str = "https://generativelanguage.googleapis.com/v1beta/interactions";
/// The API revision the request and reply shapes were measured with.
const API_REVISION: &str = "2026-05-20";
/// How long one track may take (a full song took about 30 s).
const TIMEOUT: Duration = Duration::from_secs(300);
/// Largest reply read (a 2-minute MP3, base64 inside JSON, is about 4 MiB).
const MAX_REPLY_BYTES: usize = 64 * 1024 * 1024;
/// Largest key file read.
const MAX_KEY_BYTES: u64 = 256;

/// A Lyria model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MusicModel {
    /// Lyria 3.5: full instrumental tracks of a couple of minutes (measured).
    #[default]
    #[serde(rename = "lyria-3.5")]
    Lyria35,
}

impl MusicModel {
    /// The model id on the Gemini API.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lyria35 => "lyria-3.5",
        }
    }
}

/// A Gemini API key. `Debug` never shows it.
pub struct GeminiKey(SecretString);

impl std::fmt::Debug for GeminiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GeminiKey(<redacted>)")
    }
}

impl GeminiKey {
    /// Check a key: 20-128 bytes of `[A-Za-z0-9._-]` (classic `AIza…` keys and the newer
    /// dotted ones).
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] for anything else (the message never contains the key).
    pub fn new(raw: &str) -> Result<Self> {
        let key = raw.trim();
        let valid = (20..=128).contains(&key.len())
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
        if valid {
            Ok(Self(SecretString::from(key.to_owned())))
        } else {
            Err(GfError::Usage(
                "the Gemini API key is not well-formed (expected 20-128 letters, digits, '.', '_' \
                 or '-')"
                    .into(),
            ))
        }
    }

    /// `GEMINI_API_KEY`, else the configured key file, else `~/.config/gemini/api-key`.
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] when no key is found or it is malformed; I/O errors.
    pub async fn load(config: &Config) -> Result<Self> {
        if let Some(key) = env::var("GEMINI_API_KEY").ok().filter(|k| !k.is_empty()) {
            return Self::new(&key);
        }
        let path = match &config.gemini_api_key_file {
            Some(path) => path.clone(),
            None => default_key_file()?,
        };
        Self::read(&path).await
    }

    async fn read(path: &Path) -> Result<Self> {
        let meta = fs::metadata(path).await.map_err(|_| {
            GfError::Usage(format!(
                "no Gemini API key: set GEMINI_API_KEY, or put the key in {} (mode 0600), or set \
                 geminiApiKeyFile in the configuration",
                path.display()
            ))
        })?;
        if meta.len() > MAX_KEY_BYTES {
            return Err(GfError::Usage(format!(
                "{} is larger than a Gemini API key",
                path.display()
            )));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(GfError::Usage(format!(
                    "{} is readable by other users; chmod 600 it",
                    path.display()
                )));
            }
        }
        let text = fs::read_to_string(path)
            .await
            .map_err(GfError::io(format!("reading {}", path.display())))?;
        Self::new(&text)
    }
}

/// `$XDG_CONFIG_HOME/gemini/api-key`, else `~/.config/gemini/api-key`.
fn default_key_file() -> Result<PathBuf> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .ok_or_else(|| GfError::Usage("set HOME or GEMINI_API_KEY".into()))?;
    Ok(base.join("gemini").join("api-key"))
}

/// A Lyria client.
#[derive(Debug)]
pub struct Lyria {
    http: Client,
    key: GeminiKey,
}

impl Lyria {
    /// A client with the key from [`GeminiKey::load`], connecting through the configured proxy.
    ///
    /// # Errors
    ///
    /// Key errors; [`GfError::Network`] when the HTTP client cannot be built.
    pub async fn from_config(config: &Config) -> Result<Self> {
        let key = GeminiKey::load(config).await?;
        let mut builder = Client::builder().timeout(TIMEOUT).no_proxy();
        if let Some(proxy) = &config.proxy {
            builder = builder
                .proxy(Proxy::all(proxy).map_err(|e| GfError::Network(format!("proxy: {e}")))?);
        }
        let http = builder
            .build()
            .map_err(|e| GfError::Network(format!("building the HTTP client: {e}")))?;
        Ok(Self { http, key })
    }

    /// Compose one instrumental track for `prompt`; the MP3 bytes.
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] when the key is rejected or the prompt is refused,
    /// [`GfError::RateLimited`] on 429, [`GfError::Network`] on transport errors and server
    /// failures, [`GfError::Drift`]-like [`GfError::Usage`] when the reply carries no audio.
    pub async fn compose(&self, model: MusicModel, prompt: &str) -> Result<Vec<u8>> {
        let response = self
            .http
            .post(ENDPOINT)
            .header("x-goog-api-key", self.key.0.expose_secret())
            .header("Api-Revision", API_REVISION)
            .header("Content-Type", "application/json")
            .body(json!({ "model": model.as_str(), "input": prompt }).to_string())
            .send()
            .await
            .map_err(|e| GfError::Network(format!("Lyria: {}", e.without_url())))?;
        let status = response.status();
        let body = read_capped(response).await?;
        if !status.is_success() {
            return Err(reply_error(status, &body));
        }
        audio_of(&body)
    }
}

async fn read_capped(mut response: reqwest::Response) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| GfError::Network(format!("Lyria: {}", e.without_url())))?
    {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_REPLY_BYTES {
            return Err(GfError::Network(format!(
                "Lyria's reply is larger than {MAX_REPLY_BYTES} bytes"
            )));
        }
    }
    Ok(body)
}

/// The error a non-2xx reply stands for (its message, capped; never the key).
fn reply_error(status: StatusCode, body: &[u8]) -> GfError {
    let message = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default()
        .chars()
        .take(300)
        .collect::<String>();
    match status {
        StatusCode::TOO_MANY_REQUESTS => GfError::RateLimited {
            retry_after: Duration::from_secs(60),
        },
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => GfError::Usage(format!(
            "the Gemini API key was rejected ({status}): {message}"
        )),
        s if s.is_client_error() => {
            GfError::Usage(format!("Lyria refused the request ({status}): {message}"))
        }
        _ => GfError::Network(format!("Lyria failed ({status}): {message}")),
    }
}

/// The audio bytes in an interaction reply: the `audio` block of a `model_output` step.
fn audio_of(body: &[u8]) -> Result<Vec<u8>> {
    let reply: Value = serde_json::from_slice(body)
        .map_err(|e| GfError::Usage(format!("Lyria's reply is not JSON: {e}")))?;
    let data = reply
        .get("steps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|step| step.get("content").and_then(Value::as_array))
        .flatten()
        .find(|block| block.get("type").and_then(Value::as_str) == Some("audio"))
        .and_then(|block| block.get("data").and_then(Value::as_str))
        .ok_or_else(|| {
            GfError::Usage(
                "Lyria answered without audio (the prompt may have been filtered: avoid naming \
                 artists or songs)"
                    .into(),
            )
        })?;
    STANDARD
        .decode(data)
        .map_err(|e| GfError::Usage(format!("Lyria's audio is not base64: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_find_the_audio_block() {
        let reply = json!({
            "status": "completed",
            "steps": [
                { "type": "model_output", "content": [{ "type": "text", "text": "[[A0]]" }] },
                { "type": "model_output", "content": [
                    { "type": "audio", "mime_type": "audio/mpeg", "data": STANDARD.encode(b"ID3mp3") }
                ] }
            ]
        });
        let bytes = audio_of(reply.to_string().as_bytes()).expect("audio");
        assert_eq!(bytes, b"ID3mp3");
    }

    #[test]
    fn test_should_explain_a_reply_without_audio() {
        let reply = json!({ "status": "completed", "object": "interaction" });
        let err = audio_of(reply.to_string().as_bytes()).expect_err("no audio");
        assert!(matches!(err, GfError::Usage(m) if m.contains("without audio")));
    }

    #[test]
    fn test_should_map_reply_errors() {
        let body = br#"{"error":{"code":403,"message":"API key not valid"}}"#;
        assert!(matches!(
            reply_error(StatusCode::FORBIDDEN, body),
            GfError::Usage(m) if m.contains("rejected") && m.contains("not valid")
        ));
        assert!(matches!(
            reply_error(StatusCode::TOO_MANY_REQUESTS, b""),
            GfError::RateLimited { .. }
        ));
        assert!(matches!(
            reply_error(StatusCode::BAD_GATEWAY, b""),
            GfError::Network(_)
        ));
    }

    #[test]
    fn test_should_check_keys_and_never_show_them() {
        assert!(GeminiKey::new("short").is_err());
        assert!(GeminiKey::new("has a space in it but long enough").is_err());
        let key = GeminiKey::new("AIzaSyExampleExampleExample_12345").expect("key");
        assert_eq!(format!("{key:?}"), "GeminiKey(<redacted>)");
        assert!(GeminiKey::new("AQ.Ab8RN6ExampleExampleExample-_x").is_ok());
    }

    #[tokio::test]
    async fn test_should_refuse_a_key_file_others_can_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("api-key");
        fs::write(&path, "AIzaSyExampleExampleExample_12345")
            .await
            .expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
                .await
                .expect("chmod");
            assert!(GeminiKey::read(&path).await.is_err());
            fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .await
                .expect("chmod");
        }
        assert!(GeminiKey::read(&path).await.is_ok());
    }
}
