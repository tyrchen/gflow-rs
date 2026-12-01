//! Profiles: one Chrome user-data directory (one Google sign-in) each.

use std::{
    fmt,
    io::ErrorKind,
    path::{Path, PathBuf},
    str::FromStr,
};

use serde::Serialize;
use tokio::{fs, io::AsyncWriteExt};

use crate::{GfError, Result, paths::Layout};

/// A profile name: `[a-z0-9][a-z0-9_-]{0,31}`. It becomes a directory name, so nothing else is
/// accepted.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct ProfileName(String);

impl ProfileName {
    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ProfileName {
    type Err = GfError;

    fn from_str(s: &str) -> Result<Self> {
        let mut bytes = s.bytes();
        let first_ok = bytes
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        let rest_ok =
            bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if first_ok && rest_ok && s.len() <= 32 {
            Ok(Self(s.to_owned()))
        } else {
            Err(GfError::Usage(format!(
                "invalid profile name {s:?}: use [a-z0-9][a-z0-9_-]{{0,31}}"
            )))
        }
    }
}

impl fmt::Display for ProfileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A resolved profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Its name.
    pub name: ProfileName,
    /// Its directory.
    pub dir: PathBuf,
}

impl Profile {
    /// The Chrome user-data directory.
    #[must_use]
    pub fn chrome_dir(&self) -> PathBuf {
        self.dir.join("chrome")
    }

    /// The cookie snapshot used by reads that do not start Chrome.
    #[must_use]
    pub fn snapshot_file(&self) -> PathBuf {
        self.dir.join("session.json")
    }
}

/// The profile store under the data directory.
#[derive(Debug, Clone)]
pub struct Profiles {
    layout: Layout,
}

impl Profiles {
    /// The store for `layout`.
    #[must_use]
    pub fn new(layout: Layout) -> Self {
        Self { layout }
    }

    fn profile(&self, name: ProfileName) -> Profile {
        let dir = self.layout.profiles_dir().join(name.as_str());
        Profile { name, dir }
    }

    /// Every profile that has a Chrome directory, sorted.
    ///
    /// # Errors
    ///
    /// [`GfError::Io`] when the profiles directory exists but cannot be read.
    pub async fn list(&self) -> Result<Vec<ProfileName>> {
        let dir = self.layout.profiles_dir();
        let mut entries = match fs::read_dir(&dir).await {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(GfError::io(format!("reading {}", dir.display()))(e)),
        };
        let mut names = Vec::new();
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(GfError::io("listing profiles"))?
        {
            let Some(name) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<ProfileName>().ok())
            else {
                continue;
            };
            if fs::try_exists(entry.path().join("chrome"))
                .await
                .unwrap_or(false)
            {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    /// The default profile's name, when one is set and still exists.
    ///
    /// # Errors
    ///
    /// [`GfError::Io`] on an unreadable default-profile file.
    pub async fn default_name(&self) -> Result<Option<ProfileName>> {
        let file = self.layout.default_profile_file();
        let text = match fs::read_to_string(&file).await {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(GfError::io(format!("reading {}", file.display()))(e)),
        };
        let name = text.trim().parse::<ProfileName>().ok();
        Ok(match name {
            Some(name) if self.list().await?.contains(&name) => Some(name),
            _ => None,
        })
    }

    /// The profile to use: `explicit`, else the default, else the only one.
    ///
    /// # Errors
    ///
    /// [`GfError::NoProfile`] when nothing resolves; [`GfError::Usage`] when several profiles
    /// exist and none is the default.
    pub async fn resolve(&self, explicit: Option<&ProfileName>) -> Result<Profile> {
        let all = self.list().await?;
        if let Some(name) = explicit {
            return if all.contains(name) {
                Ok(self.profile(name.clone()))
            } else {
                Err(GfError::NoProfile(Some(name.to_string())))
            };
        }
        if let Some(name) = self.default_name().await? {
            return Ok(self.profile(name));
        }
        match all.as_slice() {
            [] => Err(GfError::NoProfile(None)),
            [only] => Ok(self.profile(only.clone())),
            _ => Err(GfError::Usage(
                "several profiles exist: pass --profile or run `gf auth use <name>`".into(),
            )),
        }
    }

    /// Create (or reuse) the directories of `name`, private to the user.
    ///
    /// # Errors
    ///
    /// [`GfError::Io`] when the directories cannot be created.
    pub async fn ensure(&self, name: &ProfileName) -> Result<Profile> {
        let profile = self.profile(name.clone());
        create_private_dir(&profile.chrome_dir()).await?;
        Ok(profile)
    }

    /// Make `name` the default profile.
    ///
    /// # Errors
    ///
    /// [`GfError::NoProfile`] for an unknown profile; [`GfError::Io`] on a write failure.
    pub async fn set_default(&self, name: &ProfileName) -> Result<()> {
        if !self.list().await?.contains(name) {
            return Err(GfError::NoProfile(Some(name.to_string())));
        }
        create_private_dir(&self.layout.data_dir).await?;
        let file = self.layout.default_profile_file();
        fs::write(&file, format!("{name}\n"))
            .await
            .map_err(GfError::io(format!("writing {}", file.display())))
    }

    /// Delete a profile and its Google session.
    ///
    /// # Errors
    ///
    /// [`GfError::NoProfile`] for an unknown profile; [`GfError::Io`] on a removal failure.
    pub async fn remove(&self, name: &ProfileName) -> Result<()> {
        if !self.list().await?.contains(name) {
            return Err(GfError::NoProfile(Some(name.to_string())));
        }
        let profile = self.profile(name.clone());
        fs::remove_dir_all(&profile.dir)
            .await
            .map_err(GfError::io(format!("removing {}", profile.dir.display())))
    }
}

/// `mkdir -p` with mode 0700 on Unix.
///
/// # Errors
///
/// [`GfError::Io`] when the directory cannot be created.
pub async fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder
        .create(dir)
        .await
        .map_err(GfError::io(format!("creating {}", dir.display())))
}

/// Replace `path` with `bytes` atomically and durably: a temporary file private to this process
/// (mode 0600 on Unix), synced, then renamed over `path`.
///
/// # Errors
///
/// [`GfError::Io`] when the file cannot be written.
pub async fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(&tmp)
        .await
        .map_err(GfError::io(format!("writing {}", tmp.display())))?;
    file.write_all(bytes)
        .await
        .map_err(GfError::io(format!("writing {}", tmp.display())))?;
    file.sync_all()
        .await
        .map_err(GfError::io(format!("writing {}", tmp.display())))?;
    fs::rename(&tmp, path)
        .await
        .map_err(GfError::io(format!("replacing {}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Profiles) {
        let dir = tempfile::tempdir().expect("tempdir");
        let layout = Layout {
            data_dir: dir.path().into(),
            config_file: dir.path().join("c.yaml"),
        };
        (dir, Profiles::new(layout))
    }

    #[test]
    fn test_should_validate_profile_names() {
        assert!("work".parse::<ProfileName>().is_ok());
        assert!("a_b-1".parse::<ProfileName>().is_ok());
        for bad in ["", "Work", "../x", "-x", "a/b", &"a".repeat(33)] {
            assert!(bad.parse::<ProfileName>().is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn test_should_resolve_only_profile_then_require_choice() {
        let (_dir, store) = store();
        assert!(matches!(
            store.resolve(None).await,
            Err(GfError::NoProfile(None))
        ));
        let a: ProfileName = "a".parse().expect("name");
        store.ensure(&a).await.expect("ensure");
        assert_eq!(store.resolve(None).await.expect("resolve").name, a);
        let b: ProfileName = "b".parse().expect("name");
        store.ensure(&b).await.expect("ensure");
        assert!(matches!(store.resolve(None).await, Err(GfError::Usage(_))));
        store.set_default(&b).await.expect("default");
        assert_eq!(store.resolve(None).await.expect("resolve").name, b);
        store.remove(&b).await.expect("remove");
        assert_eq!(store.resolve(None).await.expect("resolve").name, a);
    }
}
