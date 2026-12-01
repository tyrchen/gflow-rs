//! The browser actor: owns one Chrome process and answers "mint a token" and "give me the
//! session".
//!
//! One page target is kept armed on a `flow.google.com/project/<id>` page, where Google's
//! reCAPTCHA Enterprise script runs. A token minted on one project's page is accepted for any
//! project. The page is replaced after 10 minutes without a mint (a page resumed after a long idle
//! or a system sleep was refused) and after any refusal (a refused page stays refused; a fresh
//! one passes) — both measured by gflow-cli.

use std::{
    path::PathBuf,
    time::{Duration, SystemTime},
};

use gflow_wire::{
    ORIGIN, ProjectId,
    rpc::{RecaptchaAction, RecaptchaToken},
};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};
use tracing::{debug, info, warn};

use super::{
    cdp::Cdp,
    launch::{ChromeProcess, Visibility, launch_with_devtools},
};
use crate::{
    GfError, Result,
    session::{BrowserCookie, Session, reduced_user_agent},
    writes::MintTrace,
};

const REARM_AFTER: Duration = Duration::from_secs(600);
const MINT_BUDGET: Duration = Duration::from_secs(15);
const MINT_RETRY: Duration = Duration::from_millis(500);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// How to start the browser.
#[derive(Debug, Clone)]
pub struct BrowserOptions {
    /// The Chrome binary.
    pub chrome: PathBuf,
    /// The profile's Chrome user-data directory.
    pub user_data_dir: PathBuf,
    /// Headless or headed.
    pub visibility: Visibility,
    /// How long a navigation may take.
    pub navigation_timeout: Duration,
    /// The profile name, for error messages.
    pub profile: String,
    /// The proxy Chrome must use (none: direct).
    pub proxy: Option<String>,
    /// How long a freshly opened page dwells before its first mint.
    pub warmup: Duration,
}

/// A minted token and how it was minted.
#[derive(Debug)]
pub struct Minted {
    /// The token.
    pub token: RecaptchaToken,
    /// How it was minted (for the write log).
    pub trace: MintTrace,
}

enum Request {
    Mint {
        project: ProjectId,
        action: RecaptchaAction,
        reply: oneshot::Sender<Result<Minted>>,
    },
    Session {
        reply: oneshot::Sender<Result<Session>>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

/// A handle on the browser actor.
#[derive(Debug)]
pub struct BrowserHandle {
    tx: mpsc::Sender<Request>,
    task: JoinHandle<()>,
    /// The actor's DevTools connection, watched for Chrome dying under it.
    cdp: Cdp,
    /// Chrome's major version.
    chrome: u32,
    /// Headless or headed.
    visibility: Visibility,
}

impl BrowserHandle {
    /// Start Chrome on the profile and the actor that owns it.
    ///
    /// # Errors
    ///
    /// [`GfError::Chrome`], [`GfError::ProfileInUse`] or [`GfError::Cdp`] when Chrome cannot
    /// be started or reached.
    pub async fn launch(options: BrowserOptions) -> Result<Self> {
        let process = launch_with_devtools(
            &options.chrome,
            &options.user_data_dir,
            options.visibility,
            options.proxy.as_deref(),
        )
        .await?;
        let cdp = Cdp::connect(&process.ws_url).await?;
        let version = cdp.call("Browser.getVersion", json!({}), None).await?;
        let product = version
            .get("product")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let major = chrome_major(product)
            .ok_or_else(|| GfError::Chrome(format!("unrecognised Chrome version {product:?}")))?;
        info!(product, "chrome started");
        let watch = cdp.clone();
        let visibility = options.visibility;
        let actor = Actor {
            started: Instant::now(),
            process,
            cdp,
            options,
            user_agent: reduced_user_agent(major),
            page: None,
            last_mint: None,
        };
        let (tx, rx) = mpsc::channel(16);
        let task = tokio::spawn(actor.run(rx));
        Ok(Self {
            tx,
            task,
            cdp: watch,
            chrome: major,
            visibility,
        })
    }

    async fn ask<T>(&self, make: impl FnOnce(oneshot::Sender<Result<T>>) -> Request) -> Result<T> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(make(reply))
            .await
            .map_err(|_| GfError::Cdp("the browser has stopped".into()))?;
        rx.await
            .map_err(|_| GfError::Cdp("the browser stopped mid-request".into()))?
    }

    /// A fresh reCAPTCHA token for `action`, minted on a page of `project` (any project of the
    /// account serves). Call immediately before the request that carries it.
    ///
    /// # Errors
    ///
    /// [`GfError::SignedOut`] when Flow redirects to Google sign-in; [`GfError::Cdp`] or
    /// [`GfError::Network`] when the page cannot be loaded or does not mint in time.
    pub async fn mint(&self, project: &ProjectId, action: RecaptchaAction) -> Result<Minted> {
        let project = project.clone();
        self.ask(|reply| Request::Mint {
            project,
            action,
            reply,
        })
        .await
    }

    /// The browser's current cookies for `flow.google.com` and its user agent.
    ///
    /// # Errors
    ///
    /// [`GfError::Cdp`] when the browser cannot be read.
    pub async fn session(&self) -> Result<Session> {
        self.ask(|reply| Request::Session { reply }).await
    }

    /// Chrome's major version.
    #[must_use]
    pub const fn chrome(&self) -> u32 {
        self.chrome
    }

    /// Headless or headed.
    #[must_use]
    pub const fn visibility(&self) -> Visibility {
        self.visibility
    }

    /// Whether the actor and its Chrome are still running (a crashed Chrome ends the actor).
    #[must_use]
    pub fn is_alive(&self) -> bool {
        !self.tx.is_closed() && !self.task.is_finished() && !self.cdp.is_closed()
    }

    /// Close Chrome gracefully (it then persists rotated cookies), killing it after a grace
    /// period. An actor that does not stop in time is aborted, which kills its Chrome.
    pub async fn shutdown(self) {
        let (reply, rx) = oneshot::channel();
        if self.tx.send(Request::Shutdown { reply }).await.is_ok() {
            let _ = timeout(SHUTDOWN_GRACE * 2, rx).await;
        }
        let mut task = self.task;
        if timeout(SHUTDOWN_GRACE, &mut task).await.is_err() {
            warn!("browser actor did not stop in time; aborting it");
            task.abort();
        }
    }
}

/// The major version in `Chrome/131.0.6778.85` or `HeadlessChrome/131.0…`.
fn chrome_major(product: &str) -> Option<u32> {
    product.split_once('/')?.1.split('.').next()?.parse().ok()
}

struct Page {
    target_id: String,
    session_id: String,
    armed: bool,
    /// Tokens minted on this page.
    mints: u32,
}

struct Actor {
    started: Instant,
    process: ChromeProcess,
    cdp: Cdp,
    options: BrowserOptions,
    user_agent: String,
    page: Option<Page>,
    last_mint: Option<SystemTime>,
}

impl Actor {
    async fn run(mut self, mut rx: mpsc::Receiver<Request>) {
        while let Some(request) = rx.recv().await {
            match request {
                Request::Mint {
                    project,
                    action,
                    reply,
                } => {
                    let _ = reply.send(self.mint(&project, action).await);
                }
                Request::Session { reply } => {
                    let _ = reply.send(self.session().await);
                }
                Request::Shutdown { reply } => {
                    self.shutdown().await;
                    let _ = reply.send(());
                    return;
                }
            }
        }
        self.shutdown().await;
    }

    async fn mint(&mut self, project: &ProjectId, action: RecaptchaAction) -> Result<Minted> {
        // Wall time on purpose: a monotonic clock may not count a system sleep.
        let idle = self
            .last_mint
            .and_then(|t| SystemTime::now().duration_since(t).ok());
        if idle.is_some_and(|d| d > REARM_AFTER) {
            info!(
                idle_s = idle.map(|d| d.as_secs()),
                "re-arming the mint page after an idle gap"
            );
            self.close_page().await;
        }
        let fresh_page = self.page.as_ref().is_none_or(|p| !p.armed);
        let opening = Instant::now();
        let session_id = match self.armed_page(project).await {
            Ok(id) => id,
            Err(e) => {
                self.close_page().await;
                return Err(e);
            }
        };
        let page_ms = if fresh_page { millis(opening) } else { 0 };
        let warmup_ms = if fresh_page && !self.options.warmup.is_zero() {
            // A token minted the moment the page loads scores low; let reCAPTCHA observe first.
            let dwelling = Instant::now();
            sleep(self.options.warmup).await;
            millis(dwelling)
        } else {
            0
        };
        let page_mints = self.page.as_ref().map_or(0, |p| p.mints);
        let minting = Instant::now();
        let deadline = minting + MINT_BUDGET;
        let mut polls = 0u32;
        loop {
            polls += 1;
            let remaining = deadline.saturating_duration_since(Instant::now());
            let attempt = timeout(remaining, self.evaluate(&session_id, &mint_script(action)))
                .await
                .unwrap_or_else(|_| Err(GfError::Cdp("mint timed out".into())));
            match attempt {
                Ok(Value::String(token)) if !token.is_empty() => {
                    self.last_mint = Some(SystemTime::now());
                    if let Some(page) = self.page.as_mut() {
                        page.mints += 1;
                    }
                    let trace = MintTrace {
                        fresh_page,
                        page_ms,
                        warmup_ms,
                        mint_ms: millis(minting),
                        polls,
                        idle_s: idle.map(|d| d.as_secs()),
                        page_mints,
                        browser_age_s: self.started.elapsed().as_secs(),
                    };
                    debug!(action = action.as_str(), ?trace, "minted");
                    return Ok(Minted {
                        token: RecaptchaToken::new(token),
                        trace,
                    });
                }
                Ok(other) => debug!(?other, "mint returned no token yet"),
                Err(e) => debug!(error = %e, "mint not ready"),
            }
            if Instant::now() >= deadline {
                // A page that cannot mint stays broken: start the next mint on a fresh one.
                self.close_page().await;
                return Err(GfError::Cdp(format!(
                    "reCAPTCHA did not mint a {} token within {} s on the Flow page",
                    action.as_str(),
                    MINT_BUDGET.as_secs()
                )));
            }
            sleep(MINT_RETRY).await;
        }
    }

    /// The armed page's session id; opens and navigates a page when needed.
    async fn armed_page(&mut self, project: &ProjectId) -> Result<String> {
        if self.page.as_ref().is_none_or(|p| !p.armed) {
            let page = match self.page.take() {
                Some(page) => page,
                None => self.open_page().await?,
            };
            let url = format!("{ORIGIN}/project/{project}");
            let reply = self
                .cdp
                .call(
                    "Page.navigate",
                    json!({ "url": url }),
                    Some(&page.session_id),
                )
                .await?;
            if let Some(error) = reply
                .get("errorText")
                .and_then(Value::as_str)
                .filter(|e| !e.is_empty())
            {
                self.page = Some(page);
                return Err(GfError::Network(format!(
                    "navigating to Flow failed: {error}"
                )));
            }
            self.wait_loaded(&page.session_id).await?;
            let href = self.evaluate(&page.session_id, "location.href").await?;
            let href = href.as_str().unwrap_or_default().to_owned();
            if !href.starts_with(&format!("{ORIGIN}/")) {
                self.page = Some(page);
                return Err(if href.contains("accounts.google.com") {
                    GfError::SignedOut {
                        profile: self.options.profile.clone(),
                    }
                } else {
                    GfError::Cdp(format!(
                        "Flow did not open on {ORIGIN} (landed on another host); this account is \
                         not served by flow.google.com"
                    ))
                });
            }
            self.page = Some(Page {
                armed: true,
                ..page
            });
        }
        self.page
            .as_ref()
            .map(|p| p.session_id.clone())
            .ok_or_else(|| GfError::Cdp("no page".into()))
    }

    async fn open_page(&self) -> Result<Page> {
        let target = self
            .cdp
            .call("Target.createTarget", json!({ "url": "about:blank" }), None)
            .await?;
        let target_id = string_field(&target, "targetId")?;
        let attached = self
            .cdp
            .call(
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
                None,
            )
            .await?;
        let session_id = string_field(&attached, "sessionId")?;
        Ok(Page {
            target_id,
            session_id,
            armed: false,
            mints: 0,
        })
    }

    async fn wait_loaded(&self, session_id: &str) -> Result<()> {
        let deadline = Instant::now() + self.options.navigation_timeout;
        loop {
            if let Ok(Value::String(state)) = self.evaluate(session_id, "document.readyState").await
                && state != "loading"
            {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(GfError::Network(format!(
                    "Flow did not load within {} s",
                    self.options.navigation_timeout.as_secs()
                )));
            }
            sleep(Duration::from_millis(250)).await;
        }
    }

    async fn evaluate(&self, session_id: &str, expression: &str) -> Result<Value> {
        let reply = self
            .cdp
            .call(
                "Runtime.evaluate",
                json!({ "expression": expression, "awaitPromise": true, "returnByValue": true }),
                Some(session_id),
            )
            .await?;
        if let Some(details) = reply.get("exceptionDetails") {
            let text = details
                .pointer("/exception/description")
                .or_else(|| details.get("text"));
            return Err(GfError::Cdp(format!(
                "page script failed: {}",
                text.and_then(Value::as_str).unwrap_or("exception")
            )));
        }
        Ok(reply
            .pointer("/result/value")
            .cloned()
            .unwrap_or(Value::Null))
    }

    async fn session(&self) -> Result<Session> {
        let reply = self.cdp.call("Storage.getCookies", json!({}), None).await?;
        let cookies: Vec<BrowserCookie> = reply
            .get("cookies")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| GfError::Cdp(format!("reading cookies: {e}")))?
            .unwrap_or_default();
        Session::from_cookies(&cookies, self.user_agent.clone()).ok_or_else(|| GfError::SignedOut {
            profile: self.options.profile.clone(),
        })
    }

    async fn close_page(&mut self) {
        if let Some(page) = self.page.take() {
            let _ = self
                .cdp
                .call(
                    "Target.closeTarget",
                    json!({ "targetId": page.target_id }),
                    None,
                )
                .await;
        }
        self.last_mint = None;
    }

    async fn shutdown(&mut self) {
        if !self.cdp.is_closed() {
            let _ = self.cdp.call("Browser.close", json!({}), None).await;
        }
        if timeout(SHUTDOWN_GRACE, self.process.child.wait())
            .await
            .is_err()
        {
            warn!("chrome did not exit in time; killing it");
            let _ = self.process.child.kill().await;
        }
    }
}

/// Milliseconds since `since`.
fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn string_field(value: &Value, key: &str) -> Result<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| GfError::Cdp(format!("DevTools reply without {key}")))
}

/// The page script: find the Enterprise site key in the page's script tag, then execute.
fn mint_script(action: RecaptchaAction) -> String {
    format!(
        r#"(async () => {{
  const tag = document.querySelector('script[src*="recaptcha/enterprise.js"]');
  const match = tag && (tag.getAttribute('src') || '').match(/[?&]render=([^&]+)/);
  if (!match) throw new Error('reCAPTCHA Enterprise script not loaded yet');
  if (typeof grecaptcha === 'undefined' || !grecaptcha.enterprise) throw new Error('grecaptcha.enterprise not ready');
  return await new Promise((resolve, reject) => grecaptcha.enterprise.ready(() =>
    grecaptcha.enterprise.execute(match[1], {{ action: '{}' }}).then(resolve, reject)));
}})()"#,
        action.as_str()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_read_chrome_major_version() {
        assert_eq!(chrome_major("Chrome/131.0.6778.85"), Some(131));
        assert_eq!(chrome_major("HeadlessChrome/142.0.1.2"), Some(142));
        assert_eq!(chrome_major("Firefox"), None);
    }

    #[test]
    fn test_should_embed_action_in_mint_script() {
        assert!(
            mint_script(RecaptchaAction::VideoGeneration).contains("action: 'VIDEO_GENERATION'")
        );
    }
}
