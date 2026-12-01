//! The operations gf offers, on one profile.
//!
//! Reads go over HTTPS with the saved cookie snapshot and need no browser; when the snapshot is
//! missing or rejected, Chrome is started headless, its live cookies are saved, and the read is
//! retried once. Token-bearing writes always use the live browser (it mints the token) and follow
//! the rules of [`crate::submit`].

use std::path::{Path, PathBuf};

use flow_wire::{
    Envelope, MediaId, ProjectId, RpcCall, ShellTokens, WireError, redact_tokens,
    rpc::{
        self, Credits, ImageRecord, ImageRequest, ModelFamily, ProjectSummary, RecaptchaAction,
        RecaptchaToken, UploadMime, UploadRequest,
    },
};
use tokio::fs;
use tracing::{info, warn};

use crate::{
    GfError, Result,
    chrome::{BrowserHandle, BrowserOptions, Visibility, find_chrome},
    config::Config,
    download,
    paths::Layout,
    profile::{Profile, create_private_dir},
    session::Session,
    submit::{Decision, decide},
    wire::{ReadFailure, WireClient},
};

/// Largest image gf uploads (Flow's own limit is 20 MB).
pub const MAX_UPLOAD_BYTES: u64 = 20 * 1024 * 1024;

/// A connection to Flow for one profile.
#[derive(Debug)]
pub struct Flow {
    profile: Profile,
    config: Config,
    layout: Layout,
    wire: WireClient,
    browser: Option<BrowserHandle>,
    visibility: Visibility,
    session: Option<(Session, ShellTokens)>,
    stats: FlowStats,
}

/// Counters of one connection, for diagnostics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FlowStats {
    /// Token-bearing writes Flow refused as unusual activity (each not billed).
    pub refused: u32,
}

impl Flow {
    /// Prepare a connection; nothing is started or sent yet.
    ///
    /// # Errors
    ///
    /// [`GfError::Network`] when the HTTP client cannot be built.
    pub fn new(profile: Profile, config: Config, layout: Layout) -> Result<Self> {
        let wire = WireClient::new(config.http_timeout(), config.proxy.as_deref())?;
        Ok(Self {
            profile,
            config,
            layout,
            wire,
            browser: None,
            visibility: Visibility::Headless,
            session: None,
            stats: FlowStats::default(),
        })
    }

    /// Show the browser window (for diagnosing a refusal); headless is the default.
    #[must_use]
    pub const fn with_visibility(mut self, visibility: Visibility) -> Self {
        self.visibility = visibility;
        self
    }

    /// This connection's counters.
    #[must_use]
    pub const fn stats(&self) -> FlowStats {
        self.stats
    }

    /// The profile in use.
    #[must_use]
    pub const fn profile(&self) -> &Profile {
        &self.profile
    }

    async fn browser(&mut self) -> Result<&BrowserHandle> {
        if self.browser.is_none() {
            let chrome = find_chrome(self.config.chrome_path.as_deref()).await?;
            let options = BrowserOptions {
                chrome,
                user_data_dir: self.profile.chrome_dir(),
                visibility: self.visibility,
                navigation_timeout: self.config.navigation_timeout(),
                profile: self.profile.name.to_string(),
                proxy: self.config.proxy.clone(),
            };
            self.browser = Some(BrowserHandle::launch(options).await?);
        }
        self.browser
            .as_ref()
            .ok_or_else(|| GfError::Chrome("the browser did not start".into()))
    }

    /// Replace the browser process with a fresh one (after a refusal).
    async fn restart_browser(&mut self) -> Result<()> {
        if let Some(browser) = self.browser.take() {
            browser.shutdown().await;
        }
        self.session = None;
        self.browser().await.map(|_| ())
    }

    fn signed_out(&self) -> GfError {
        GfError::SignedOut {
            profile: self.profile.name.to_string(),
        }
    }

    /// A session from the live browser, saved as the new snapshot, with fresh shell tokens.
    async fn live_session(&mut self) -> Result<(Session, ShellTokens)> {
        let session = self.browser().await?.session().await?;
        let tokens = match self.wire.shell_tokens(&session).await {
            Ok(tokens) => tokens,
            Err(ReadFailure::Auth(why)) => {
                warn!(why, "the live browser session is not accepted");
                Session::forget(&self.profile).await;
                return Err(self.signed_out());
            }
            Err(ReadFailure::Other(e)) => return Err(e),
        };
        session.save(&self.profile).await?;
        self.session = Some((session.clone(), tokens.clone()));
        Ok((session, tokens))
    }

    /// The current session: the cached one, else the snapshot, else the live browser.
    async fn current_session(&mut self) -> Result<(Session, ShellTokens)> {
        if let Some(cached) = &self.session {
            return Ok(cached.clone());
        }
        if let Some(snapshot) = Session::load(&self.profile).await {
            match self.wire.shell_tokens(&snapshot).await {
                Ok(tokens) => {
                    self.session = Some((snapshot.clone(), tokens.clone()));
                    return Ok((snapshot, tokens));
                }
                Err(ReadFailure::Auth(why)) => {
                    info!(why, "saved session rejected; refreshing from the browser");
                }
                Err(ReadFailure::Other(e)) => return Err(e),
            }
        }
        self.live_session().await
    }

    /// Send a read; on an auth failure refresh the session from the browser and retry once.
    ///
    /// # Errors
    ///
    /// [`GfError::SignedOut`] when even the live browser's session is rejected; any transport
    /// error otherwise.
    pub async fn read(&mut self, call: &RpcCall) -> Result<Envelope> {
        let (session, tokens) = self.current_session().await?;
        match self.wire.read(&session, &tokens, call).await {
            Ok(envelope) => Ok(envelope),
            Err(ReadFailure::Other(e)) => Err(e),
            Err(ReadFailure::Auth(why)) => {
                info!(
                    why,
                    rpcid = call.rpcid,
                    "read rejected; refreshing the session"
                );
                self.session = None;
                let (session, tokens) = self.live_session().await?;
                match self.wire.read(&session, &tokens, call).await {
                    Ok(envelope) => Ok(envelope),
                    Err(ReadFailure::Auth(_)) => Err(self.signed_out()),
                    Err(ReadFailure::Other(e)) => Err(e),
                }
            }
        }
    }

    /// Check that the profile is signed in: refresh the session from the browser and read the
    /// balance with it.
    ///
    /// # Errors
    ///
    /// [`GfError::SignedOut`] when it is not.
    pub async fn verify_signed_in(&mut self) -> Result<Credits> {
        self.session = None;
        self.live_session().await?;
        self.credits().await
    }

    /// The credit balance.
    ///
    /// # Errors
    ///
    /// Transport or [`GfError::Drift`] errors.
    pub async fn credits(&mut self) -> Result<Credits> {
        let envelope = self.read(&rpc::credits()).await?;
        self.decode("nzlxg", &envelope, Credits::from_envelope)
            .await
    }

    /// Flow's model catalog.
    ///
    /// # Errors
    ///
    /// Transport or [`GfError::Drift`] errors.
    pub async fn model_catalog(&mut self) -> Result<Vec<ModelFamily>> {
        let envelope = self.read(&rpc::model_catalog()).await?;
        self.decode("HTrJv", &envelope, rpc::parse_model_catalog)
            .await
    }

    /// Flow's model catalog as the raw `HTrJv` payload (usage entries carry per-tier costs and
    /// limits that are not decoded yet), with token-like strings redacted.
    ///
    /// # Errors
    ///
    /// Transport errors, or [`GfError::Drift`] when the reply has no catalog frame.
    pub async fn model_catalog_raw(&mut self) -> Result<serde_json::Value> {
        let envelope = self.read(&rpc::model_catalog()).await?;
        let payload = self
            .decode("HTrJv", &envelope, |e| {
                e.payload("HTrJv").cloned().ok_or_else(|| WireError::Drift {
                    rpcid: "HTrJv".into(),
                    detail: "no reply frame".into(),
                })
            })
            .await?;
        serde_json::from_str(&redact_tokens(&payload.to_string()))
            .map_err(|e| GfError::Usage(format!("re-reading the redacted catalog: {e}")))
    }

    /// The account's most recent projects.
    ///
    /// # Errors
    ///
    /// Transport or [`GfError::Drift`] errors.
    pub async fn list_projects(&mut self) -> Result<Vec<ProjectSummary>> {
        let envelope = self.read(&rpc::list_projects()).await?;
        self.decode("UpteDb", &envelope, |e| {
            rpc::parse_project_list(e, "UpteDb")
        })
        .await
    }

    /// Create a project.
    ///
    /// # Errors
    ///
    /// Transport or [`GfError::Drift`] errors.
    pub async fn create_project(&mut self, title: &str) -> Result<ProjectSummary> {
        let envelope = self.read(&rpc::create_project(title)).await?;
        self.decode("jHPbke", &envelope, rpc::parse_created_project)
            .await
    }

    /// Rename a project.
    ///
    /// # Errors
    ///
    /// Transport errors, or [`GfError::Drift`] when Flow answers with an error frame.
    pub async fn rename_project(&mut self, project: &ProjectId, title: &str) -> Result<()> {
        let envelope = self.read(&rpc::rename_project(project, title)).await?;
        self.expect_frame("o8DA4", &envelope).await
    }

    /// Delete a project.
    ///
    /// # Errors
    ///
    /// Transport errors, or [`GfError::Drift`] when Flow answers with an error frame.
    pub async fn delete_project(&mut self, project: &ProjectId) -> Result<()> {
        let envelope = self.read(&rpc::delete_project(project)).await?;
        self.expect_frame("QI2zvc", &envelope).await
    }

    async fn expect_frame(&self, rpcid: &str, envelope: &Envelope) -> Result<()> {
        self.decode(rpcid, envelope, |e| match e.errors_for(rpcid).next() {
            Some(err) => Err(WireError::Drift {
                rpcid: rpcid.to_owned(),
                detail: format!("Flow refused it (gRPC {:?}, {:?})", err.code, err.reasons),
            }),
            None if e.payload(rpcid).is_some() => Ok(()),
            None => Err(WireError::Drift {
                rpcid: rpcid.to_owned(),
                detail: "no reply frame".into(),
            }),
        })
        .await
    }

    /// Decode a reply; on a shape mismatch keep a redacted copy under `incidents/`.
    async fn decode<T>(
        &self,
        rpcid: &str,
        envelope: &Envelope,
        parse: impl FnOnce(&Envelope) -> Result<T, WireError>,
    ) -> Result<T> {
        match parse(envelope) {
            Ok(value) => Ok(value),
            Err(e) => {
                self.record_incident(rpcid, envelope).await;
                Err(e.into())
            }
        }
    }

    async fn record_incident(&self, rpcid: &str, envelope: &Envelope) {
        let dir = self.layout.incidents_dir();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let path = dir.join(format!("{stamp}-{rpcid}.json"));
        let frames: Vec<_> = envelope
            .frames
            .iter()
            .map(|f| serde_json::json!({ "rpcid": f.rpcid, "payload": f.payload }))
            .collect();
        let errors: Vec<_> = envelope
            .errors
            .iter()
            .map(|e| serde_json::json!({ "rpcid": e.rpcid, "code": e.code, "reasons": e.reasons }))
            .collect();
        let body =
            redact_tokens(&serde_json::json!({ "frames": frames, "errors": errors }).to_string());
        if create_private_dir(&dir).await.is_ok() && fs::write(&path, body).await.is_ok() {
            warn!(path = %path.display(), "kept a redacted copy of the unexpected reply");
        }
    }

    /// Send a token-bearing write with the billing-safety rules: mint just in time, send once,
    /// retry once from a fresh browser only after an explicit not-billed refusal.
    async fn submit(
        &mut self,
        project: &ProjectId,
        action: RecaptchaAction,
        build: impl Fn(&RecaptchaToken) -> Result<RpcCall>,
    ) -> Result<Envelope> {
        for attempt in 0..2u8 {
            if attempt > 0 {
                warn!(
                    "Flow refused the request as unusual activity (not billed); retrying once \
                     from a fresh browser"
                );
                self.restart_browser().await?;
            }
            let (session, tokens) = self.live_session().await?;
            let token = self.browser().await?.mint(project, action).await?;
            let call = build(&token)?;
            let reply = self.wire.send_write(&session, &tokens, &call).await;
            match decide(call.rpcid, project.as_str(), reply, attempt) {
                Decision::Accepted(envelope) => return Ok(envelope),
                Decision::RetryFresh => {
                    self.stats.refused += 1;
                    if let Some(browser) = &self.browser {
                        browser.discard_page().await;
                    }
                }
                Decision::Fail(e) => {
                    if matches!(e, GfError::Refused) {
                        self.stats.refused += 1;
                    }
                    return Err(e);
                }
            }
        }
        Err(GfError::Refused)
    }

    /// Generate images (`ogiZ0b`, synchronous). Images bill the daily image quota, not credits.
    ///
    /// # Errors
    ///
    /// Submit errors (see [`crate::submit`]), or [`GfError::Indeterminate`] when an accepted
    /// reply carries no image (the images may exist in the project).
    pub async fn generate_images(
        &mut self,
        project: &ProjectId,
        request: &ImageRequest,
    ) -> Result<Vec<ImageRecord>> {
        let batch_id = random_request_id();
        let envelope = self
            .submit(project, RecaptchaAction::ImageGeneration, |token| {
                Ok(request.build(project, token, &batch_id)?)
            })
            .await?;
        ImageRecord::from_envelope(&envelope).map_err(|e| GfError::Indeterminate {
            rpcid: "ogiZ0b".into(),
            cause: format!("accepted, but {e}"),
            project: project.to_string(),
        })
    }

    /// Upload a local image into `project` and return its media id.
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] for a file that is too large or not an image; submit errors otherwise.
    pub async fn upload_image(&mut self, project: &ProjectId, path: &Path) -> Result<MediaId> {
        let meta = fs::metadata(path)
            .await
            .map_err(GfError::io(format!("reading {}", path.display())))?;
        if meta.len() > MAX_UPLOAD_BYTES {
            return Err(GfError::Usage(format!(
                "{} is larger than 20 MB",
                path.display()
            )));
        }
        let bytes = fs::read(path)
            .await
            .map_err(GfError::io(format!("reading {}", path.display())))?;
        let mime = UploadMime::sniff(&bytes).ok_or_else(|| {
            GfError::Usage(format!(
                "{} is not a PNG, JPEG, WebP or GIF image",
                path.display()
            ))
        })?;
        let display_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("upload")
            .chars()
            .take(128)
            .collect();
        let request = UploadRequest {
            bytes,
            mime,
            display_name,
            request_ids: (random_request_id(), random_request_id()),
        };
        let envelope = self
            .submit(project, RecaptchaAction::UploadImage, |token| {
                Ok(request.build(project, token))
            })
            .await?;
        rpc::parse_uploaded_media(&envelope).map_err(|e| GfError::Indeterminate {
            rpcid: "maseQ".into(),
            cause: format!("accepted, but {e}"),
            project: project.to_string(),
        })
    }

    /// Download one generated image into `dir`.
    ///
    /// # Errors
    ///
    /// [`GfError::Download`] / [`GfError::Io`].
    pub async fn save_image(&self, image: &ImageRecord, dir: &Path) -> Result<PathBuf> {
        let bytes = download::fetch(
            self.wire.http(),
            &image.image_url,
            None,
            download::MAX_IMAGE_BYTES,
        )
        .await?;
        download::save(dir, &image.media_id, &bytes).await
    }

    /// Stop the browser, if one was started (Chrome then persists rotated cookies).
    pub async fn close(mut self) {
        if let Some(browser) = self.browser.take() {
            browser.shutdown().await;
        }
    }
}

/// An upper-case UUID from the OS random source.
#[must_use]
pub fn random_request_id() -> String {
    let mut bytes = [0u8; 16];
    // getrandom only fails when the OS has no entropy source; a zero id is still a valid id.
    let _ = getrandom::fill(&mut bytes);
    rpc::new_request_id(bytes)
}

/// A random image seed in `1..2^31`.
#[must_use]
pub fn random_seed() -> u32 {
    let mut bytes = [0u8; 4];
    let _ = getrandom::fill(&mut bytes);
    (u32::from_le_bytes(bytes) & 0x7fff_ffff).max(1)
}
