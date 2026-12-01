//! Finding and starting Chrome.

use std::{
    env,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::Duration,
};

use tokio::{
    fs,
    process::{Child, Command},
    time::{Instant, sleep},
};
use tracing::debug;

use crate::{GfError, Result, profile::create_private_dir};

/// Whether Chrome shows a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    /// No window (`--headless=new`). Measured to mint tokens as reliably as a headed browser.
    Headless,
    /// A normal window.
    Headed,
}

/// A running Chrome with its DevTools endpoint.
#[derive(Debug)]
pub struct ChromeProcess {
    /// The child process (killed when dropped).
    pub child: Child,
    /// The browser's DevTools WebSocket URL.
    pub ws_url: String,
}

const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
/// Chrome's stdout and stderr, in the profile's user-data directory (rewritten per launch).
const CHROME_LOG: &str = "gf-chrome.log";

/// Flags every launch carries. Chrome uses exactly the configured proxy, or none: never the
/// system proxy, so it leaves by the same route as gf's own HTTP requests.
fn base_args(user_data_dir: &Path, proxy: Option<&str>) -> Vec<String> {
    let proxy_arg = proxy.map_or_else(
        || "--no-proxy-server".to_owned(),
        |p| format!("--proxy-server={p}"),
    );
    vec![
        proxy_arg,
        format!("--user-data-dir={}", user_data_dir.display()),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--password-store=basic".into(),
        "--disable-blink-features=AutomationControlled".into(),
        "--lang=en-US".into(),
    ]
}

/// The Chrome binary: `configured`, else `$GF_CHROME`, else the platform's usual locations.
///
/// # Errors
///
/// [`GfError::Chrome`] when no Chrome is found.
pub async fn find_chrome(configured: Option<&Path>) -> Result<PathBuf> {
    let mut candidates: Vec<PathBuf> = configured.map(Path::to_path_buf).into_iter().collect();
    candidates.extend(env::var_os("GF_CHROME").map(PathBuf::from));
    if cfg!(target_os = "macos") {
        candidates.push("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into());
        if let Some(home) = env::var_os("HOME") {
            candidates.push(
                PathBuf::from(home)
                    .join("Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            );
        }
    }
    let path_dirs: Vec<PathBuf> =
        env::var_os("PATH").map_or_else(Vec::new, |p| env::split_paths(&p).collect());
    for name in [
        "google-chrome-stable",
        "google-chrome",
        "chrome",
        "chromium",
        "chromium-browser",
    ] {
        candidates.extend(path_dirs.iter().map(|d| d.join(name)));
    }
    for candidate in candidates {
        if fs::metadata(&candidate).await.is_ok_and(|m| m.is_file()) {
            return Ok(candidate);
        }
    }
    Err(GfError::Chrome(
        "Google Chrome was not found; install it or set chromePath in config.yaml (or GF_CHROME)"
            .into(),
    ))
}

/// Start Chrome with a DevTools endpoint on a random local port.
///
/// # Errors
///
/// [`GfError::ProfileInUse`] when another Chrome holds the profile; [`GfError::Chrome`] when
/// Chrome fails to start or never announces its endpoint.
pub async fn launch_with_devtools(
    chrome: &Path,
    user_data_dir: &Path,
    visibility: Visibility,
    proxy: Option<&str>,
) -> Result<ChromeProcess> {
    let port_file = user_data_dir.join("DevToolsActivePort");
    // A stale file from a previous run would point at a dead port.
    let _ = fs::remove_file(&port_file).await;
    let mut args = base_args(user_data_dir, proxy);
    args.extend([
        "--remote-debugging-port=0".into(),
        "--disable-dev-shm-usage".into(),
    ]);
    match visibility {
        Visibility::Headless => {
            args.extend(["--headless=new".into(), "--window-size=1280,720".into()]);
        }
        Visibility::Headed => args.push("--window-size=1440,900".into()),
    }
    args.push("about:blank".into());
    debug!(chrome = %chrome.display(), ?visibility, "launching chrome");
    // Chrome's own messages go to a log in the profile: they explain a failed start.
    create_private_dir(user_data_dir).await?;
    let log_path = user_data_dir.join(CHROME_LOG);
    let log = fs::File::create(&log_path)
        .await
        .map_err(GfError::io(format!("creating {}", log_path.display())))?
        .into_std()
        .await;
    let log_err = log
        .try_clone()
        .map_err(GfError::io(format!("opening {}", log_path.display())))?;
    let mut child = Command::new(chrome)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| GfError::Chrome(format!("starting {}: {e}", chrome.display())))?;
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        if let Some(ws_url) = read_port_file(&port_file).await {
            return Ok(ChromeProcess { child, ws_url });
        }
        if let Ok(Some(status)) = child.try_wait() {
            let log = fs::read_to_string(&log_path).await.unwrap_or_default();
            return Err(startup_failure(&log, status, user_data_dir));
        }
        if Instant::now() >= deadline {
            return Err(GfError::Chrome(
                "Chrome did not open its DevTools endpoint within 20 s".into(),
            ));
        }
        sleep(Duration::from_millis(100)).await;
    }
}

/// Why Chrome exited during startup, from its log.
fn startup_failure(log: &str, status: ExitStatus, user_data_dir: &Path) -> GfError {
    // Chrome hands a second launch on the same profile to the running instance and exits.
    if log.contains("existing browser session") {
        return GfError::ProfileInUse(user_data_dir.to_path_buf());
    }
    if log.contains("No usable sandbox") || log.contains("Failed to move to new namespace") {
        return GfError::Chrome(
            "Chrome cannot start its sandbox on this system (Linux without unprivileged user \
             namespaces): install your distribution's chrome-sandbox package, or allow user \
             namespaces for Chrome (Ubuntu 23.10+: an AppArmor profile); in a container, run it \
             with --security-opt seccomp=unconfined"
                .into(),
        );
    }
    let tail: String = log
        .lines()
        .filter(|l| !l.trim().is_empty())
        .rev()
        .take(3)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" | ")
        .chars()
        .take(600)
        .collect();
    GfError::Chrome(if tail.is_empty() {
        format!("Chrome exited during startup ({status})")
    } else {
        format!("Chrome exited during startup ({status}): {tail}")
    })
}

/// `DevToolsActivePort`: the port on line one, the browser target path on line two.
async fn read_port_file(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).await.ok()?;
    let mut lines = text.lines();
    let port: u16 = lines.next()?.trim().parse().ok()?;
    let target = lines.next()?.trim();
    target
        .starts_with("/devtools/browser/")
        .then(|| format!("ws://127.0.0.1:{port}{target}"))
}

/// Start a plain headed Chrome on `url` with **no** DevTools endpoint, for the human sign-in:
/// Google refuses sign-in from a browser it sees as automated.
///
/// # Errors
///
/// [`GfError::Chrome`] when Chrome fails to start.
pub fn launch_for_login(
    chrome: &Path,
    user_data_dir: &Path,
    url: &str,
    proxy: Option<&str>,
) -> Result<Child> {
    let mut args = base_args(user_data_dir, proxy);
    args.extend(["--window-size=1280,900".into(), url.to_owned()]);
    Command::new(chrome)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| GfError::Chrome(format!("starting {}: {e}", chrome.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn test_should_explain_startup_failures_from_the_log() {
        use std::os::unix::process::ExitStatusExt;
        let status = ExitStatus::from_raw(256);
        let dir = Path::new("/p");
        assert!(matches!(
            startup_failure("Opening in existing browser session.\n", status, dir),
            GfError::ProfileInUse(_)
        ));
        let sandbox = startup_failure("[1:1:ERROR] No usable sandbox! ...", status, dir);
        assert!(sandbox.to_string().contains("sandbox"), "{sandbox}");
        let other = startup_failure("a\n\nb\nc\nd\n", status, dir).to_string();
        assert!(other.ends_with("b | c | d"), "{other}");
    }

    #[tokio::test]
    async fn test_should_parse_devtools_port_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("DevToolsActivePort");
        fs::write(&file, "53421\n/devtools/browser/abc-123\n")
            .await
            .expect("write");
        assert_eq!(
            read_port_file(&file).await.as_deref(),
            Some("ws://127.0.0.1:53421/devtools/browser/abc-123")
        );
        fs::write(&file, "53421\n/evil\n").await.expect("write");
        assert!(read_port_file(&file).await.is_none());
    }
}
