//! The operations gf offers, on one profile.
//!
//! Reads go over HTTPS with the saved cookie snapshot and need no browser; when the snapshot is
//! missing or rejected, Chrome is started headless, its live cookies are saved, and the read is
//! retried once. Token-bearing writes always use the live browser (it mints the token) and follow
//! the rules of [`crate::submit`].

use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gflow_wire::{
    Envelope, MediaId, ProjectId, RpcCall, ShellTokens, UNUSUAL_ACTIVITY_REASON, WireError,
    WorkflowId, centred_crop, redact_tokens,
    rpc::{
        self, Credits, GenerationRecord, ImageRecord, ImageRequest, ModelFamily, PollState,
        ProjectSummary, RecaptchaAction, RecaptchaToken, UPSAMPLER_1080P, UploadMime,
        UploadRequest, UpscaleRequest, VideoAspect, VideoInput, VideoRequest, VideoStart, record,
    },
};
use serde::{Deserialize, Serialize};
use tokio::{
    fs,
    time::{Instant, sleep},
};
use tracing::{info, warn};

use crate::{
    GfError, Result,
    chrome::{BrowserHandle, BrowserOptions, Visibility, find_chrome},
    config::Config,
    download,
    ledger::{Ledger, LedgerEntry, LedgerEvent},
    lyria::{Lyria, MusicModel},
    media::image_dimensions,
    paths::Layout,
    profile::{Profile, create_private_dir, write_private},
    session::Session,
    submit::{Decision, decide},
    video::{Quote, VideoSpec},
    wire::{ReadFailure, WireClient},
    writes::{MintTrace, WriteLog, WriteOutcome, WriteRecord, WriteSummary, pressure, summarize},
};

/// How long to back off when Flow refuses a status read as unusual activity.
const READ_REFUSAL_BACKOFF: Duration = Duration::from_secs(30);
/// Consecutive polls that find no record before a wait gives up on it (about a minute).
const MISSING_POLLS: u32 = 12;

/// How many ledger lines `finish_record` searches for the request behind a record.
const LEDGER_LOOKBACK: usize = 2000;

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
    ledger: Ledger,
    writes: WriteLog,
    pressure_checked: bool,
    catalog: Option<Vec<ModelFamily>>,
}

/// A video Flow accepted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoJob {
    /// The client request id (the ledger key).
    pub request: String,
    /// The project.
    pub project: ProjectId,
    /// The generation record id to poll.
    pub record_id: String,
    /// The media id, when the submit reply named one.
    pub media_id: Option<String>,
    /// The price and key.
    pub quote: Quote,
    /// The balance read before the submit.
    pub balance_before: u64,
    /// The balance read right after Flow accepted it: Flow takes the credits on acceptance, so
    /// the difference is this job's charge even while other jobs are submitted after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance_after_submit: Option<u64>,
}

/// A finished video job and what it cost.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settlement {
    /// The finished record.
    pub record: GenerationRecord,
    /// The balance after it.
    pub balance_after: u64,
    /// What the job cost: the balance difference across its acceptance (Flow takes the credits
    /// then), else across the whole job.
    pub charged: i64,
}

/// Seconds in a day: the window of the refusal summary.
const DAY_SECS: u64 = 24 * 3600;

/// What a write-log line records about the attempt besides its outcome.
#[derive(Debug, Clone, Copy)]
struct AttemptOf {
    action: RecaptchaAction,
    attempt: u8,
    chrome: u32,
    visibility: Visibility,
}

/// The write-log outcome of a decision.
fn write_outcome(decision: &Decision) -> WriteOutcome {
    match decision {
        Decision::Accepted(_) => WriteOutcome::Accepted,
        Decision::RetryFresh | Decision::Fail(GfError::Refused) => WriteOutcome::Refused,
        Decision::Fail(GfError::Rejected { .. }) => WriteOutcome::Rejected,
        Decision::Fail(GfError::ContentPolicy { .. }) => WriteOutcome::ContentPolicy,
        Decision::Fail(GfError::Network(_)) => WriteOutcome::NotSent,
        Decision::Fail(_) => WriteOutcome::Indeterminate,
    }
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
        let ledger = Ledger::new(layout.ledger_file());
        let writes = WriteLog::new(layout.writes_file());
        Ok(Self {
            profile,
            config,
            layout,
            wire,
            browser: None,
            visibility: Visibility::Headless,
            session: None,
            stats: FlowStats::default(),
            ledger,
            writes,
            pressure_checked: false,
            catalog: None,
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

    /// The configuration in use.
    #[must_use]
    pub const fn config(&self) -> &Config {
        &self.config
    }

    /// The profile in use.
    #[must_use]
    pub const fn profile(&self) -> &Profile {
        &self.profile
    }

    async fn browser(&mut self) -> Result<&BrowserHandle> {
        if let Some(dead) = self.browser.take_if(|b| !b.is_alive()) {
            warn!("Chrome stopped unexpectedly; starting it again");
            dead.shutdown().await;
            self.session = None;
        }
        if self.browser.is_none() {
            let chrome = find_chrome(self.config.chrome_path.as_deref()).await?;
            let options = BrowserOptions {
                chrome,
                user_data_dir: self.profile.chrome_dir(),
                visibility: self.visibility,
                navigation_timeout: self.config.navigation_timeout(),
                profile: self.profile.name.to_string(),
                proxy: self.config.proxy.clone(),
                warmup: self.config.mint_warmup(),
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
            Err(ReadFailure::Auth(why) | ReadFailure::BadRequest(why)) => {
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
                Err(ReadFailure::Auth(why) | ReadFailure::BadRequest(why)) => {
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
    /// [`GfError::SignedOut`] when even the live browser's session is rejected;
    /// [`GfError::Drift`] when the request is refused as malformed with a fresh session; any
    /// transport error otherwise.
    pub async fn read(&mut self, call: &RpcCall) -> Result<Envelope> {
        let (session, tokens) = self.current_session().await?;
        match self.wire.read(&session, &tokens, call).await {
            Ok(envelope) => Ok(envelope),
            Err(ReadFailure::Other(e)) => Err(e),
            Err(ReadFailure::Auth(why) | ReadFailure::BadRequest(why)) => {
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
                    Err(ReadFailure::BadRequest(why)) => Err(GfError::Drift(WireError::Drift {
                        rpcid: call.rpcid.into(),
                        detail: format!("{why} with a fresh session: the request shape is wrong"),
                    })),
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
        if let Some(cached) = &self.catalog {
            return Ok(cached.clone());
        }
        let envelope = self.read(&rpc::model_catalog()).await?;
        let families = self
            .decode("HTrJv", &envelope, rpc::parse_model_catalog)
            .await?;
        self.catalog = Some(families.clone());
        Ok(families)
    }

    /// The raw, redacted payload of a read, for measuring reply shapes.
    ///
    /// # Errors
    ///
    /// Transport errors, or [`GfError::Drift`] when the reply has no frame for the call.
    pub async fn read_raw(&mut self, call: &RpcCall) -> Result<serde_json::Value> {
        let envelope = self.read(call).await?;
        let rpcid = call.rpcid;
        let payload = self
            .decode(rpcid, &envelope, |e| {
                e.payload(rpcid).cloned().ok_or_else(|| WireError::Drift {
                    rpcid: rpcid.into(),
                    detail: "no reply frame".into(),
                })
            })
            .await?;
        serde_json::from_str(&redact_tokens(&payload.to_string()))
            .map_err(|e| GfError::Usage(format!("re-reading the redacted reply: {e}")))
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

    /// Create a project. It goes through the read path: a 400/401 answer means Flow refused the
    /// call before acting on it, so the one retry after a session refresh cannot create two.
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
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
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
        if create_private_dir(&dir).await.is_ok()
            && write_private(&path, body.as_bytes()).await.is_ok()
        {
            warn!(path = %path.display(), "kept a redacted copy of the unexpected reply");
        }
    }

    /// Compose an instrumental track with Lyria on the Gemini API; the MP3 bytes. Billed to the
    /// Gemini API key's Google Cloud account (no Flow credits), and recorded in the ledger with an
    /// estimate of 0 credits so every paid call stays visible.
    ///
    /// # Errors
    ///
    /// See [`Lyria::compose`]; key errors from [`Lyria::from_config`].
    pub async fn compose_music(&mut self, model: MusicModel, prompt: &str) -> Result<Vec<u8>> {
        let lyria = Lyria::from_config(&self.config).await?;
        let request = random_request_id()?;
        let entry = |event| {
            let mut line = LedgerEntry::new(
                event,
                &request,
                self.profile.name.as_str(),
                "gemini-api",
                model.as_str(),
                0,
            );
            line.note = Some("Lyria on the Gemini API: billed to the API key's account".into());
            line
        };
        self.ledger.append(&entry(LedgerEvent::Pending)).await?;
        let outcome = lyria.compose(model, prompt).await;
        let event = match &outcome {
            Ok(_) => LedgerEvent::Done,
            Err(GfError::Network(_)) => LedgerEvent::Indeterminate,
            Err(_) => LedgerEvent::Refused,
        };
        self.note(entry(event)).await;
        outcome
    }

    /// Send a token-bearing write with the billing-safety rules: mint just in time, send once,
    /// retry once from a fresh browser only after an explicit not-billed refusal.
    async fn submit(
        &mut self,
        project: &ProjectId,
        action: RecaptchaAction,
        build: impl Fn(&RecaptchaToken) -> Result<RpcCall>,
    ) -> Result<Envelope> {
        if !self.pressure_checked {
            self.pressure_checked = true;
            if let Some(warning) = pressure(&self.last_day_of_writes().await) {
                warn!("{warning}");
            }
        }
        for attempt in 0..2u8 {
            if attempt > 0 {
                let pause = self.config.refusal_retry();
                warn!(
                    "Flow refused the request as unusual activity (not billed); retrying once \
                     from a fresh browser in {} s",
                    pause.as_secs()
                );
                sleep(pause).await;
                self.restart_browser().await?;
            }
            let (session, tokens) = self.live_session().await?;
            let browser = self.browser().await?;
            let attempt_of = AttemptOf {
                action,
                attempt,
                chrome: browser.chrome(),
                visibility: browser.visibility(),
            };
            let minted = match browser.mint(project, action).await {
                Ok(minted) => minted,
                Err(e) => {
                    self.log_write(&attempt_of, "", WriteOutcome::MintFailed, None)
                        .await;
                    return Err(e);
                }
            };
            let call = build(&minted.token)?;
            let reply = self.wire.send_write(&session, &tokens, &call).await;
            let decision = decide(call.rpcid, project.as_str(), reply, attempt);
            let outcome = write_outcome(&decision);
            self.log_write(&attempt_of, call.rpcid, outcome, Some(minted.trace))
                .await;
            match decision {
                Decision::Accepted(envelope) => return Ok(envelope),
                Decision::RetryFresh => self.stats.refused += 1,
                Decision::Fail(e) => {
                    if matches!(e, GfError::Refused) {
                        self.stats.refused += 1;
                        self.warn_refusal_pattern().await;
                    }
                    return Err(e);
                }
            }
        }
        Err(GfError::Refused)
    }

    /// Append one attempt to the write log; a failure there must not fail the write.
    async fn log_write(
        &self,
        of: &AttemptOf,
        rpcid: &str,
        outcome: WriteOutcome,
        mint: Option<MintTrace>,
    ) {
        let record = WriteRecord {
            at: WriteRecord::now(),
            profile: self.profile.name.as_str().to_owned(),
            rpcid: rpcid.to_owned(),
            action: of.action.as_str().to_owned(),
            attempt: of.attempt,
            outcome,
            visibility: match of.visibility {
                Visibility::Headless => "headless",
                Visibility::Headed => "headed",
            }
            .to_owned(),
            chrome: of.chrome,
            proxy: self.config.proxy.is_some(),
            mint,
        };
        if let Err(e) = self.writes.append(&record).await {
            warn!(error = %e, "could not write the write log");
        }
    }

    /// The write log's last 24 hours (empty when it cannot be read: diagnostics never fail a
    /// write).
    async fn last_day_of_writes(&self) -> WriteSummary {
        let now = WriteRecord::now();
        match self.writes.since(now.saturating_sub(DAY_SECS)).await {
            Ok(records) => summarize(&records, now),
            Err(e) => {
                warn!(error = %e, "could not read the write log");
                WriteSummary::default()
            }
        }
    }

    /// Log the last day's pattern next to a final refusal, so the evidence is on screen.
    async fn warn_refusal_pattern(&self) {
        let s = self.last_day_of_writes().await;
        warn!(
            attempts_24h = s.attempts,
            accepted_24h = s.accepted,
            refused_24h = s.refused,
            attempts_1h = s.last_hour,
            refusal_streak = s.refusal_streak,
            "refused as unusual activity; `gf dev writes` shows the pattern"
        );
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
        let batch_id = random_request_id()?;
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
        self.upload_file(project, path)
            .await
            .map(|(media, _)| media)
    }

    /// Upload a local image as a video start frame: its media id and its centred crop to
    /// `aspect`.
    ///
    /// # Errors
    ///
    /// As [`Self::upload_image`], and [`GfError::Usage`] when the image size cannot be read.
    pub async fn upload_frame(
        &mut self,
        project: &ProjectId,
        path: &Path,
        aspect: VideoAspect,
    ) -> Result<VideoStart> {
        let (media_id, (width, height)) = self.upload_file(project, path).await?;
        Ok(VideoStart {
            media_id,
            crop: centred_crop(width, height, aspect),
        })
    }

    async fn upload_file(
        &mut self,
        project: &ProjectId,
        path: &Path,
    ) -> Result<(MediaId, (u32, u32))> {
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
        let size = image_dimensions(&bytes)
            .ok_or_else(|| GfError::Usage(format!("cannot read the size of {}", path.display())))?;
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
            request_ids: (random_request_id()?, random_request_id()?),
        };
        let envelope = self
            .submit(project, RecaptchaAction::UploadImage, |token| {
                Ok(request.build(project, token))
            })
            .await?;
        let media = rpc::parse_uploaded_media(&envelope).map_err(|e| GfError::Indeterminate {
            rpcid: "maseQ".into(),
            cause: format!("accepted, but {e}"),
            project: project.to_string(),
        })?;
        Ok((media, size))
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

    /// The price of `spec` on this account, with the balance it was read with.
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] / [`GfError::Credits`] when the request is not offered; transport errors.
    pub async fn quote_video(&mut self, spec: &VideoSpec) -> Result<(Quote, Credits)> {
        spec.validate()?;
        let credits = self.credits().await?;
        let tier = credits.tier.ok_or_else(|| {
            GfError::Drift(WireError::Drift {
                rpcid: "nzlxg".into(),
                detail: "no pricing tier at [3]".into(),
            })
        })?;
        let families = self.model_catalog().await?;
        Ok((spec.quote(&families, tier)?, credits))
    }

    fn ledger_entry(
        &self,
        event: LedgerEvent,
        request: &str,
        project: &ProjectId,
        quote: &Quote,
    ) -> LedgerEntry {
        LedgerEntry::new(
            event,
            request,
            self.profile.name.as_str(),
            project.as_str(),
            &quote.wire_key,
            quote.credits,
        )
    }

    /// Append a ledger line after the send; a failure there must not fail the job.
    async fn note(&self, entry: LedgerEntry) {
        if let Err(e) = self.ledger.append(&entry).await {
            warn!(error = %e, "could not write the ledger");
        }
    }

    /// Run one billable write under the ledger: `pending` before (a failure to record it stops the
    /// write), then the outcome.
    async fn ledgered(
        &mut self,
        project: &ProjectId,
        quote: &Quote,
        request: &str,
        balance: u64,
        build: impl Fn(&RecaptchaToken) -> Result<RpcCall>,
    ) -> Result<Envelope> {
        let mut pending = self.ledger_entry(LedgerEvent::Pending, request, project, quote);
        pending.balance = Some(balance);
        self.ledger.append(&pending).await?;
        let outcome = self
            .submit(project, RecaptchaAction::VideoGeneration, build)
            .await;
        if let Err(e) = &outcome {
            let event = match e {
                GfError::Indeterminate { .. } => LedgerEvent::Indeterminate,
                GfError::Refused | GfError::Rejected { .. } | GfError::ContentPolicy { .. } => {
                    LedgerEvent::Refused
                }
                _ => LedgerEvent::NotSent,
            };
            let mut line = self.ledger_entry(event, request, project, quote);
            line.note = Some(e.to_string().chars().take(200).collect());
            self.note(line).await;
        }
        outcome
    }

    /// Submit a video: price it from the catalog, check it against `max_credits` and the balance,
    /// record it, send it once.
    ///
    /// # Errors
    ///
    /// [`GfError::Credits`] over the cap or the balance; [`GfError::Usage`] for a start frame
    /// that does not match `spec`; submit errors.
    pub async fn submit_video(
        &mut self,
        project: &ProjectId,
        prompt: &str,
        spec: &VideoSpec,
        start: Option<VideoStart>,
        max_credits: u64,
    ) -> Result<VideoJob> {
        if spec.image_to_video != start.is_some() {
            return Err(GfError::Usage(
                "image-to-video needs exactly one start frame".into(),
            ));
        }
        let (quote, credits) = self.quote_video(spec).await?;
        if quote.credits > max_credits {
            return Err(GfError::Credits(format!(
                "{} costs {} credits, above the cap of {max_credits} (raise --max-credits or \
                 maxCredits)",
                quote.wire_key, quote.credits
            )));
        }
        if quote.credits > credits.balance {
            return Err(GfError::Credits(format!(
                "{} needs {} credits; the balance is {}",
                quote.wire_key, quote.credits, credits.balance
            )));
        }
        let request_ids = (random_request_id()?, random_request_id()?);
        let batch_id = random_request_id()?;
        let request = VideoRequest {
            prompt: prompt.to_owned(),
            wire_key: quote.wire_key.clone(),
            aspect: spec.aspect,
            input: match start {
                Some(frame) => VideoInput::Frame(frame),
                None => VideoInput::Text,
            },
            request_ids: request_ids.clone(),
            batch_id,
        };
        let rpcid = request.rpcid();
        let envelope = self
            .ledgered(project, &quote, &request_ids.0, credits.balance, |token| {
                Ok(request.build(project, token))
            })
            .await?;
        let submitted = match rpc::submitted_record(&envelope, rpcid) {
            Ok(record) => record,
            Err(e) => {
                self.record_incident(rpcid, &envelope).await;
                let mut line =
                    self.ledger_entry(LedgerEvent::Indeterminate, &request_ids.0, project, &quote);
                line.note = Some(e.to_string());
                self.note(line).await;
                return Err(GfError::Indeterminate {
                    rpcid: rpcid.into(),
                    cause: format!("accepted, but {e}"),
                    project: project.to_string(),
                });
            }
        };
        let balance_after_submit = self.balance_after_accept(credits.balance).await;
        let mut line = self.ledger_entry(LedgerEvent::Accepted, &request_ids.0, project, &quote);
        line.record_id = Some(submitted.record_id.clone());
        line.balance = balance_after_submit;
        line.charged = balance_after_submit.map(|after| balance_delta(credits.balance, after));
        self.note(line).await;
        info!(record = %submitted.record_id, key = %quote.wire_key, credits = quote.credits, "video accepted");
        Ok(VideoJob {
            request: request_ids.0,
            project: project.clone(),
            record_id: submitted.record_id,
            media_id: submitted.media_id,
            quote,
            balance_before: credits.balance,
            balance_after_submit,
        })
    }

    /// The balance right after an acceptance (best effort: a failed read leaves the charge to be
    /// settled from the final balance).
    async fn balance_after_accept(&mut self, before: u64) -> Option<u64> {
        match self.credits().await {
            Ok(after) => Some(after.balance),
            Err(e) => {
                warn!(error = %e, before, "could not read the balance after the submit");
                None
            }
        }
    }

    /// One status read of `record_id`.
    ///
    /// # Errors
    ///
    /// Transport errors; [`GfError::RateLimited`] when Flow refuses the read as unusual
    /// activity (a read bills nothing; wait and read again).
    pub async fn poll_video(&mut self, project: &ProjectId, record_id: &str) -> Result<PollState> {
        let envelope = self.read(&rpc::poll_status(record_id, project)).await?;
        if envelope.has_reason("jwpduf", UNUSUAL_ACTIVITY_REASON) {
            return Err(GfError::RateLimited {
                retry_after: READ_REFUSAL_BACKOFF,
            });
        }
        Ok(rpc::poll_state(&envelope, record_id))
    }

    /// Poll until `record_id` is finished. Transient read failures (network errors, throttling)
    /// are waited out until `timeout`: the job is not affected by them.
    ///
    /// # Errors
    ///
    /// [`GfError::GenerationFailed`] when Flow fails it; [`GfError::StillRunning`] after
    /// `timeout`; [`GfError::Usage`] when the project has no such record; other read errors
    /// (signed out, reply drift).
    pub async fn wait_video(
        &mut self,
        project: &ProjectId,
        record_id: &str,
        timeout: Duration,
    ) -> Result<GenerationRecord> {
        let deadline = Instant::now() + timeout;
        let mut missing = 0u32;
        loop {
            let mut pause = self.config.poll_interval();
            match self.poll_video(project, record_id).await {
                Ok(PollState::Done(record)) => return Ok(record),
                Ok(PollState::Failed(record)) => {
                    return Err(GfError::GenerationFailed {
                        record_id: record_id.to_owned(),
                        message: failure_message(&record),
                    });
                }
                Ok(PollState::Missing) => {
                    missing += 1;
                    if missing >= MISSING_POLLS {
                        return Err(GfError::Usage(format!(
                            "project {project} has no generation {record_id}"
                        )));
                    }
                }
                Ok(_) => missing = 0,
                Err(GfError::RateLimited { retry_after }) => {
                    warn!(record_id, "status read throttled; waiting");
                    pause = pause.max(retry_after);
                }
                Err(GfError::Network(why)) => warn!(record_id, why, "status read failed; retrying"),
                Err(e) => return Err(e),
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(GfError::StillRunning {
                    record_id: record_id.to_owned(),
                    project: project.to_string(),
                });
            }
            tokio::time::sleep(pause.min(deadline - now)).await;
        }
    }

    /// Wait for a job, then record what it cost (the balance difference) in the ledger.
    ///
    /// # Errors
    ///
    /// As [`Self::wait_video`]; a failed generation is recorded too.
    pub async fn finish_video(&mut self, job: &VideoJob, timeout: Duration) -> Result<Settlement> {
        // Only a finished or failed generation is settled; any other error leaves the job open
        // (it is paid for and may still finish), to be settled by the next wait.
        let waited = match self.wait_video(&job.project, &job.record_id, timeout).await {
            Ok(record) => Ok(record),
            Err(e @ GfError::GenerationFailed { .. }) => Err(e),
            Err(e) => return Err(e),
        };
        let balance_after = self.credits().await.map(|c| c.balance);
        let charged = job.balance_after_submit.map_or_else(
            || {
                balance_after
                    .as_ref()
                    .ok()
                    .map(|&after| balance_delta(job.balance_before, after))
            },
            |after_submit| Some(balance_delta(job.balance_before, after_submit)),
        );
        let event = if waited.is_ok() {
            LedgerEvent::Done
        } else {
            LedgerEvent::Failed
        };
        let mut line = self.ledger_entry(event, &job.request, &job.project, &job.quote);
        line.record_id = Some(job.record_id.clone());
        line.balance = balance_after.as_ref().ok().copied();
        line.charged = charged;
        self.note(line).await;
        let record = waited?;
        Ok(Settlement {
            record,
            balance_after: balance_after?,
            charged: charged.unwrap_or_default(),
        })
    }

    /// Wait for `record_id`; when the ledger holds the request that created it (a `--no-wait`
    /// submit), settle it there as [`Self::finish_video`] does.
    ///
    /// # Errors
    ///
    /// As [`Self::wait_video`].
    pub async fn finish_record(
        &mut self,
        project: &ProjectId,
        record_id: &str,
        timeout: Duration,
    ) -> Result<GenerationRecord> {
        let entries = self.ledger.tail(LEDGER_LOOKBACK).await.unwrap_or_default();
        let accepted = entries.iter().rev().find(|e| {
            e.event == LedgerEvent::Accepted && e.record_id.as_deref() == Some(record_id)
        });
        let settled = accepted.is_some_and(|a| {
            entries.iter().any(|e| {
                e.request == a.request && matches!(e.event, LedgerEvent::Done | LedgerEvent::Failed)
            })
        });
        let pending = accepted.and_then(|a| {
            entries
                .iter()
                .find(|e| e.request == a.request && e.event == LedgerEvent::Pending)
        });
        match (accepted, pending, settled) {
            (Some(accepted), Some(pending), false) if accepted.project == project.as_str() => {
                let job = VideoJob {
                    request: accepted.request.clone(),
                    project: project.clone(),
                    record_id: record_id.to_owned(),
                    media_id: None,
                    quote: Quote {
                        wire_key: accepted.wire_key.clone(),
                        credits: accepted.estimate,
                        tier: 0,
                    },
                    balance_before: pending.balance.unwrap_or_default(),
                    balance_after_submit: accepted.balance,
                };
                self.finish_video(&job, timeout).await.map(|s| s.record)
            }
            _ => self.wait_video(project, record_id, timeout).await,
        }
    }

    /// Download a finished clip's original mp4 into `dir` as `<record_id>.mp4`.
    ///
    /// # Errors
    ///
    /// [`GfError::Drift`] when Flow names no mp4; [`GfError::Download`] on a fetch failure.
    pub async fn download_video(
        &mut self,
        project: &ProjectId,
        record_id: &str,
        dir: &Path,
    ) -> Result<PathBuf> {
        let envelope = self.read(&rpc::read_media(record_id, project)).await?;
        let Some(url) = rpc::original_video_url(&envelope, record_id) else {
            self.record_incident("as29s", &envelope).await;
            return Err(GfError::Drift(WireError::Drift {
                rpcid: "as29s".into(),
                detail: format!(
                    "no original mp4 named for {record_id} (is the clip finished and in this \
                     project?)"
                ),
            }));
        };
        let size = record::stated_size(&envelope, record_id);
        let bytes =
            download::fetch(self.wire.http(), &url, size, download::MAX_VIDEO_BYTES).await?;
        download::save(dir, record_id, &bytes).await
    }

    /// Request the free 1080p export of a finished clip; the job polls the record it appears under
    /// (`<workflow>_upsampled`).
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] when the clip is not finished; submit errors.
    pub async fn upscale_1080p(
        &mut self,
        project: &ProjectId,
        workflow: &WorkflowId,
        aspect: VideoAspect,
    ) -> Result<VideoJob> {
        let PollState::Done(source) = self.poll_video(project, workflow.as_str()).await? else {
            return Err(GfError::Usage(format!(
                "{workflow} is not a finished clip in project {project}"
            )));
        };
        let media_id: MediaId = source
            .media_id
            .as_deref()
            .and_then(|m| m.parse().ok())
            .ok_or_else(|| GfError::Usage(format!("{workflow} carries no media id")))?;
        let request = UpscaleRequest {
            workflow_id: workflow.clone(),
            media_id,
            aspect,
            request_id: random_request_id()?,
            batch_id: random_request_id()?,
        };
        let credits = self.credits().await?;
        let quote = Quote {
            wire_key: UPSAMPLER_1080P.into(),
            credits: 0,
            tier: credits.tier.unwrap_or_default(),
        };
        let request_id = request.request_id.clone();
        self.ledgered(project, &quote, &request_id, credits.balance, |token| {
            Ok(request.build(project, token))
        })
        .await?;
        let record_id = request.result_record_id();
        let mut line = self.ledger_entry(LedgerEvent::Accepted, &request_id, project, &quote);
        line.record_id = Some(record_id.clone());
        self.note(line).await;
        Ok(VideoJob {
            request: request_id,
            project: project.clone(),
            record_id,
            media_id: None,
            quote,
            balance_before: credits.balance,
            balance_after_submit: Some(credits.balance),
        })
    }

    /// The ledger.
    #[must_use]
    pub const fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// Stop the browser, if one was started (Chrome then persists rotated cookies).
    pub async fn close(mut self) {
        if let Some(browser) = self.browser.take() {
            browser.shutdown().await;
        }
    }
}

/// `before - after` as a signed number of credits.
fn balance_delta(before: u64, after: u64) -> i64 {
    if before >= after {
        i64::try_from(before - after).unwrap_or(i64::MAX)
    } else {
        i64::try_from(after - before).map_or(i64::MIN, |gain| -gain)
    }
}

/// An upper-case UUID from the OS random source.
///
/// # Errors
///
/// [`GfError::Io`] when the OS has no random source (ids must never repeat: Flow could merge two
/// requests that share one).
pub fn random_request_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(no_entropy)?;
    Ok(rpc::new_request_id(bytes))
}

/// A random image seed in `1..2^31`.
///
/// # Errors
///
/// [`GfError::Io`] when the OS has no random source.
pub fn random_seed() -> Result<u32> {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).map_err(no_entropy)?;
    Ok((u32::from_le_bytes(bytes) & 0x7fff_ffff).max(1))
}

fn no_entropy(e: getrandom::Error) -> GfError {
    GfError::Io {
        context: "reading the OS random source".into(),
        source: std::io::Error::other(e.to_string()),
    }
}

/// Flow's own words for a failed generation.
fn failure_message(record: &GenerationRecord) -> String {
    match &record.status {
        rpc::GenerationStatus::Failed {
            message: Some(m),
            code,
            ..
        } => format!("{m} (code {code:?})"),
        other => format!("{other:?}"),
    }
}
