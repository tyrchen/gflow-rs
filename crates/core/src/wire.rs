//! HTTPS transport for `batchexecute`: reads, and the one-shot send of token-bearing writes.

use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use gflow_wire::{Envelope, ORIGIN, RpcCall, ShellTokens, WireError};
use reqwest::{Client, StatusCode, header};
use tracing::debug;

use crate::{GfError, Result, session::Session};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
/// Largest reply body read (the model catalog, the largest, is about 100 KB).
const MAX_REPLY_BYTES: usize = 32 * 1024 * 1024;

/// Why a read could not be answered.
#[derive(Debug)]
pub enum ReadFailure {
    /// The session is not accepted (401, a redirect to sign-in, a signed-out shell): refresh the
    /// cookies from the browser, then sign in again if that fails too.
    Auth(String),
    /// HTTP 400: usually stale page tokens (refresh and retry once); a 400 that survives a fresh
    /// session is a malformed request, not a sign-out.
    BadRequest(String),
    /// Anything else.
    Other(GfError),
}

impl From<GfError> for ReadFailure {
    fn from(e: GfError) -> Self {
        Self::Other(e)
    }
}

/// What happened to a token-bearing write.
#[derive(Debug)]
pub enum WriteReply {
    /// The connection never opened: no byte reached Flow. Safe to retry.
    NotSent(String),
    /// Flow replied.
    Replied {
        /// The HTTP status.
        status: u16,
        /// The body.
        body: String,
    },
    /// The request left the process and no complete reply came back: Flow may have billed it.
    LostAfterSend(String),
}

/// The HTTP client. No redirects, no cookie store, no proxy from the environment.
#[derive(Debug)]
pub struct WireClient {
    http: Client,
    reqid: AtomicU32,
}

impl WireClient {
    /// A client whose requests time out after `timeout`, connecting through `proxy` when given
    /// (never through a proxy from the environment).
    ///
    /// # Errors
    ///
    /// [`GfError::Network`] when the TLS backend cannot be initialised.
    pub fn new(timeout: Duration, proxy: Option<&str>) -> Result<Self> {
        let mut builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy();
        if let Some(proxy) = proxy {
            let proxy =
                reqwest::Proxy::all(proxy).map_err(|e| GfError::Usage(format!("proxy: {e}")))?;
            builder = builder.proxy(proxy);
        }
        let http = builder
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(timeout)
            .build()
            .map_err(|e| GfError::Network(format!("building the HTTP client: {e}")))?;
        let mut seed = [0u8; 2];
        // A fixed start is only cosmetic: the app's own counter starts at a random 4-digit value.
        let _ = getrandom::fill(&mut seed);
        let start = 1000 + u32::from(u16::from_le_bytes(seed)) % 9000;
        Ok(Self {
            http,
            reqid: AtomicU32::new(start),
        })
    }

    /// The underlying client, for media downloads (which carry no cookies).
    #[must_use]
    pub fn http(&self) -> &Client {
        &self.http
    }

    fn next_reqid(&self) -> u32 {
        self.reqid.fetch_add(100_000, Ordering::Relaxed)
    }

    /// Read the shell tokens with one navigation-style `GET https://flow.google.com/`.
    ///
    /// # Errors
    ///
    /// [`ReadFailure::Auth`] for a signed-out session; [`ReadFailure::Other`] otherwise.
    pub async fn shell_tokens(&self, session: &Session) -> Result<ShellTokens, ReadFailure> {
        let response = self
            .http
            .get(format!("{ORIGIN}/"))
            .header(header::COOKIE, session.cookie_header())
            .header(header::USER_AGENT, &session.user_agent)
            .header(header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
            .header(
                header::ACCEPT,
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            )
            .header(header::UPGRADE_INSECURE_REQUESTS, "1")
            .header("sec-fetch-dest", "document")
            .header("sec-fetch-mode", "navigate")
            .header("sec-fetch-site", "none")
            .header("sec-fetch-user", "?1")
            .send()
            .await
            .map_err(|e| {
                GfError::Network(format!("loading the Flow shell: {}", without_url(&e)))
            })?;
        check_status(response.status(), response.headers(), "the Flow shell")?;
        let html = capped_text(response)
            .await
            .map_err(|e| GfError::Network(format!("reading the Flow shell: {e}")))?;
        ShellTokens::from_html(&html).map_err(|e| match e {
            WireError::SignedOut => {
                ReadFailure::Auth("the Flow shell is the signed-out page".into())
            }
            other => ReadFailure::Other(other.into()),
        })
    }

    fn request(
        &self,
        session: &Session,
        tokens: &ShellTokens,
        call: &RpcCall,
    ) -> reqwest::RequestBuilder {
        self.http
            .post(call.url(tokens, self.next_reqid()))
            .header(header::COOKIE, session.cookie_header())
            .header(header::USER_AGENT, &session.user_agent)
            .header(header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
            .header(
                header::CONTENT_TYPE,
                "application/x-www-form-urlencoded;charset=UTF-8",
            )
            .header(header::ORIGIN, ORIGIN)
            .header(header::REFERER, call.referer())
            .header("x-same-domain", "1")
            .header("sec-fetch-site", "same-origin")
            .header("sec-fetch-mode", "cors")
            .header("sec-fetch-dest", "empty")
            .body(call.body(&tokens.at))
    }

    /// Send a read and decode its envelope. Only for calls that bill nothing.
    ///
    /// # Errors
    ///
    /// [`ReadFailure::Auth`] when the session or `at` is rejected; [`ReadFailure::Other`]
    /// otherwise.
    pub async fn read(
        &self,
        session: &Session,
        tokens: &ShellTokens,
        call: &RpcCall,
    ) -> Result<Envelope, ReadFailure> {
        let response = self
            .request(session, tokens, call)
            .send()
            .await
            .map_err(|e| GfError::Network(format!("{}: {}", call.rpcid, without_url(&e))))?;
        check_status(response.status(), response.headers(), call.rpcid)?;
        let body = capped_text(response)
            .await
            .map_err(|e| GfError::Network(format!("{}: {e}", call.rpcid)))?;
        debug!(rpcid = call.rpcid, bytes = body.len(), "read");
        Ok(Envelope::parse(&body))
    }

    /// Send a token-bearing write **once**. The caller classifies the reply; nothing here retries
    /// after a byte may have left the process.
    pub async fn send_write(
        &self,
        session: &Session,
        tokens: &ShellTokens,
        call: &RpcCall,
    ) -> WriteReply {
        match self.request(session, tokens, call).send().await {
            Ok(response) => {
                let status = response.status().as_u16();
                match capped_text(response).await {
                    Ok(body) => WriteReply::Replied { status, body },
                    Err(e) => WriteReply::LostAfterSend(format!("reading the reply: {e}")),
                }
            }
            Err(e) if e.is_connect() => WriteReply::NotSent(without_url(&e)),
            Err(e) if e.is_timeout() => {
                WriteReply::LostAfterSend("timed out waiting for the reply".into())
            }
            Err(e) => WriteReply::LostAfterSend(without_url(&e)),
        }
    }
}

fn check_status(
    status: StatusCode,
    headers: &header::HeaderMap,
    what: &str,
) -> Result<(), ReadFailure> {
    match status.as_u16() {
        200 => Ok(()),
        401 | 300..=399 => Err(ReadFailure::Auth(format!(
            "{what} answered HTTP {}",
            status.as_u16()
        ))),
        400 => Err(ReadFailure::BadRequest(format!("{what} answered HTTP 400"))),
        429 | 503 => {
            let retry_after = headers
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map_or(MAX_RETRY_AFTER, |s| {
                    Duration::from_secs(s).min(MAX_RETRY_AFTER)
                });
            Err(ReadFailure::Other(GfError::RateLimited { retry_after }))
        }
        other => Err(ReadFailure::Other(GfError::Network(format!(
            "{what} answered HTTP {other}"
        )))),
    }
}

/// A reply body as text, refusing more than [`MAX_REPLY_BYTES`].
async fn capped_text(mut response: reqwest::Response) -> std::result::Result<String, String> {
    if response
        .content_length()
        .is_some_and(|n| n > MAX_REPLY_BYTES as u64)
    {
        return Err(format!("the reply is larger than {MAX_REPLY_BYTES} bytes"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| without_url(&e))? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_REPLY_BYTES {
            return Err(format!("the reply is larger than {MAX_REPLY_BYTES} bytes"));
        }
    }
    String::from_utf8(body).map_err(|_| "the reply is not UTF-8".to_owned())
}

/// A reqwest error's text without its URL (URLs carry session values).
fn without_url(e: &reqwest::Error) -> String {
    let mut text = e.to_string();
    if let Some(url) = e.url() {
        text = text.replace(url.as_str(), "<url>");
    }
    text
}
