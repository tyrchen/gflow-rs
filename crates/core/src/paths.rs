//! Where gf keeps its files.
//!
//! - data: `$GF_HOME`, else `$XDG_DATA_HOME/gf`, else `~/.local/share/gf` (`profiles/<name>/`,
//!   `default-profile`, `ledger.jsonl`, `writes.jsonl`, `incidents/`);
//! - config: `$XDG_CONFIG_HOME/gf/config.yaml`, else `~/.config/gf/config.yaml`.

use std::{env, path::PathBuf};

use crate::{GfError, Result};

/// The resolved directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// The data directory.
    pub data_dir: PathBuf,
    /// The configuration file (may not exist).
    pub config_file: PathBuf,
}

impl Layout {
    /// Resolve from the environment.
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] when neither `GF_HOME` nor `HOME` is set.
    pub fn from_env() -> Result<Self> {
        let home = env::var_os("HOME").map(PathBuf::from);
        let var = |name: &str| {
            env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let data_dir = var("GF_HOME")
            .or_else(|| var("XDG_DATA_HOME").map(|d| d.join("gf")))
            .or_else(|| home.as_ref().map(|h| h.join(".local/share/gf")))
            .ok_or_else(|| GfError::Usage("set HOME or GF_HOME".into()))?;
        let config_file = var("XDG_CONFIG_HOME")
            .map(|d| d.join("gf"))
            .or_else(|| home.as_ref().map(|h| h.join(".config/gf")))
            .ok_or_else(|| GfError::Usage("set HOME or XDG_CONFIG_HOME".into()))?
            .join("config.yaml");
        Ok(Self {
            data_dir,
            config_file,
        })
    }

    /// The directory holding every profile.
    #[must_use]
    pub fn profiles_dir(&self) -> PathBuf {
        self.data_dir.join("profiles")
    }

    /// The file naming the default profile.
    #[must_use]
    pub fn default_profile_file(&self) -> PathBuf {
        self.data_dir.join("default-profile")
    }

    /// The credit ledger.
    #[must_use]
    pub fn ledger_file(&self) -> PathBuf {
        self.data_dir.join("ledger.jsonl")
    }

    /// The log of token-bearing write attempts (see [`crate::writes`]).
    #[must_use]
    pub fn writes_file(&self) -> PathBuf {
        self.data_dir.join("writes.jsonl")
    }

    /// Where redacted unexpected replies are kept for diagnosis.
    #[must_use]
    pub fn incidents_dir(&self) -> PathBuf {
        self.data_dir.join("incidents")
    }
}
