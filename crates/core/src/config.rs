//! Runtime configuration: `config.yaml`, overridden by `GF_CONFIG_*` environment variables
//! (`GF_CONFIG_OUTPUT_DIR`, `GF_CONFIG_POLL_INTERVAL_SECS`, …).
//!
//! ```yaml
//! outputDir: ./gf-out
//! chromePath: /Applications/Google Chrome.app/Contents/MacOS/Google Chrome
//! httpTimeoutSecs: 120
//! pollIntervalSecs: 5
//! ```

use std::{path::PathBuf, time::Duration};

use serde::Deserialize;

use crate::{GfError, Result, paths::Layout};

/// gf's settings.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Config {
    /// Where single commands write their results.
    pub output_dir: PathBuf,
    /// The Chrome binary; found automatically when unset.
    pub chrome_path: Option<PathBuf>,
    /// The ffmpeg binary (default: `ffmpeg` on `PATH`).
    pub ffmpeg_path: Option<PathBuf>,
    /// The ffprobe binary (default: `ffprobe` on `PATH`).
    pub ffprobe_path: Option<PathBuf>,
    /// Timeout of one HTTP request (a synchronous image generation takes about 20 s).
    pub http_timeout_secs: u64,
    /// Interval between status polls (Flow's own app polls every 5 s).
    pub poll_interval_secs: u64,
    /// How long one Chrome navigation may take.
    pub navigation_timeout_secs: u64,
    /// The most credits one command may spend without an explicit `--max-credits`.
    pub max_credits: u64,
    /// How long `video gen` waits for a clip before handing back its record id.
    pub video_timeout_secs: u64,
    /// An HTTP(S) proxy (`http://127.0.0.1:7890`) used by **both** Chrome and the HTTP client, so
    /// the token and the request leave by the same route. Unset: both connect directly (Chrome
    /// ignores the system proxy).
    pub proxy: Option<String>,
    /// Seconds a freshly opened Flow page dwells before it mints its first token. A token minted
    /// a second after Chrome started was refused while later ones passed (PM-21).
    pub mint_warmup_secs: u64,
    /// Seconds to wait after an unusual-activity refusal before the one retry from a fresh
    /// browser (a back-to-back retry was refused too; one 36 s later passed).
    pub refusal_retry_secs: u64,
    /// The file holding the Gemini API key for Lyria music (default:
    /// `~/.config/gemini/api-key`; `GEMINI_API_KEY` overrides it).
    pub gemini_api_key_file: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            output_dir: PathBuf::from("gf-out"),
            chrome_path: None,
            ffmpeg_path: None,
            ffprobe_path: None,
            http_timeout_secs: 120,
            poll_interval_secs: 5,
            navigation_timeout_secs: 45,
            max_credits: 50,
            video_timeout_secs: 900,
            proxy: None,
            mint_warmup_secs: 4,
            refusal_retry_secs: 30,
            gemini_api_key_file: None,
        }
    }
}

impl Config {
    /// Load `layout.config_file` (when it exists) and `GF_CONFIG_*` overrides.
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] for an unreadable file, an unknown key or an out-of-range value.
    pub fn load(layout: &Layout) -> Result<Self> {
        let settings = config::Config::builder()
            .add_source(
                config::File::from(layout.config_file.clone())
                    .format(config::FileFormat::Yaml)
                    .required(false),
            )
            .add_source(
                config::Environment::with_prefix("GF_CONFIG")
                    .convert_case(config::Case::Camel)
                    .try_parsing(true),
            )
            .build()
            .map_err(|e| GfError::Usage(format!("configuration: {e}")))?;
        let cfg: Self = settings
            .try_deserialize()
            .map_err(|e| GfError::Usage(format!("configuration: {e}")))?;
        cfg.validate()
    }

    fn validate(self) -> Result<Self> {
        let in_range = |v: u64, lo: u64, hi: u64, name: &str| {
            if (lo..=hi).contains(&v) {
                Ok(())
            } else {
                Err(GfError::Usage(format!(
                    "{name} must be in {lo}..={hi}, got {v}"
                )))
            }
        };
        in_range(self.http_timeout_secs, 10, 600, "httpTimeoutSecs")?;
        in_range(self.poll_interval_secs, 1, 60, "pollIntervalSecs")?;
        in_range(
            self.navigation_timeout_secs,
            5,
            300,
            "navigationTimeoutSecs",
        )?;
        in_range(self.max_credits, 0, 100_000, "maxCredits")?;
        in_range(self.video_timeout_secs, 30, 7200, "videoTimeoutSecs")?;
        in_range(self.mint_warmup_secs, 0, 30, "mintWarmupSecs")?;
        in_range(self.refusal_retry_secs, 0, 600, "refusalRetrySecs")?;
        if let Some(proxy) = &self.proxy {
            validate_proxy(proxy)?;
        }
        Ok(self)
    }

    /// [`Self::http_timeout_secs`] as a duration.
    #[must_use]
    pub const fn http_timeout(&self) -> Duration {
        Duration::from_secs(self.http_timeout_secs)
    }

    /// [`Self::poll_interval_secs`] as a duration.
    #[must_use]
    pub const fn poll_interval(&self) -> Duration {
        Duration::from_secs(self.poll_interval_secs)
    }

    /// [`Self::video_timeout_secs`] as a duration.
    #[must_use]
    pub const fn video_timeout(&self) -> Duration {
        Duration::from_secs(self.video_timeout_secs)
    }

    /// [`Self::mint_warmup_secs`] as a duration.
    #[must_use]
    pub const fn mint_warmup(&self) -> Duration {
        Duration::from_secs(self.mint_warmup_secs)
    }

    /// [`Self::refusal_retry_secs`] as a duration.
    #[must_use]
    pub const fn refusal_retry(&self) -> Duration {
        Duration::from_secs(self.refusal_retry_secs)
    }

    /// [`Self::navigation_timeout_secs`] as a duration.
    #[must_use]
    pub const fn navigation_timeout(&self) -> Duration {
        Duration::from_secs(self.navigation_timeout_secs)
    }
}

/// `http://host:port` or `https://host:port`, nothing else (no credentials, no path).
fn validate_proxy(proxy: &str) -> Result<()> {
    let invalid = || {
        GfError::Usage(format!(
            "proxy must look like http://host:port, got {proxy:?}"
        ))
    };
    let rest = proxy
        .strip_prefix("http://")
        .or_else(|| proxy.strip_prefix("https://"))
        .ok_or_else(invalid)?;
    let (host, port) = rest
        .trim_end_matches('/')
        .rsplit_once(':')
        .ok_or_else(invalid)?;
    let host_ok = !host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'[' | b']' | b':'));
    if host_ok && port.parse::<u16>().is_ok_and(|p| p > 0) {
        Ok(())
    } else {
        Err(invalid())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_should_load_yaml_and_reject_unknown_keys() {
        let dir = tempfile::tempdir().expect("tempdir");
        let layout = Layout {
            data_dir: dir.path().into(),
            config_file: dir.path().join("config.yaml"),
        };
        tokio::fs::write(
            &layout.config_file,
            "outputDir: /tmp/x\npollIntervalSecs: 7\n",
        )
        .await
        .expect("write");
        let cfg = Config::load(&layout).expect("load");
        assert_eq!(cfg.output_dir, PathBuf::from("/tmp/x"));
        assert_eq!(cfg.poll_interval_secs, 7);
        tokio::fs::write(&layout.config_file, "bogus: 1\n")
            .await
            .expect("write");
        assert!(matches!(Config::load(&layout), Err(GfError::Usage(_))));
    }

    #[test]
    fn test_should_validate_proxy() {
        assert!(validate_proxy("http://127.0.0.1:7890").is_ok());
        assert!(validate_proxy("https://proxy.local:8443/").is_ok());
        for bad in [
            "socks5://h:1",
            "http://user:pw@h:1",
            "http://h",
            "http://h:0",
            "h:80",
            "http://h:80/x",
        ] {
            assert!(validate_proxy(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn test_should_reject_out_of_range_values() {
        let cfg = Config {
            poll_interval_secs: 0,
            ..Config::default()
        };
        assert!(cfg.validate().is_err());
    }
}
