//! A minimal Chrome DevTools Protocol client: one WebSocket, owned by one task.
//!
//! The connection task owns the socket and the table of pending calls; callers talk to it over a
//! channel and get their reply on a oneshot. Events are fanned out on a broadcast channel.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{
    sync::{broadcast, mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use tracing::debug;

use crate::{GfError, Result};

const CALL_TIMEOUT: Duration = Duration::from_secs(60);

/// A DevTools event (`Network.requestWillBeSent`, …).
#[derive(Debug, Clone)]
pub struct CdpEvent {
    /// The method name.
    pub method: String,
    /// Its parameters.
    pub params: Value,
    /// The flattened session it belongs to, if any.
    pub session_id: Option<String>,
}

type Reply = oneshot::Sender<Result<Value>>;

struct Call {
    id: u64,
    message: String,
    reply: Reply,
}

/// A connected DevTools client. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Cdp {
    calls: mpsc::Sender<Call>,
    events: broadcast::Sender<CdpEvent>,
    next_id: Arc<AtomicU64>,
    task: Arc<JoinHandle<()>>,
}

impl Cdp {
    /// Connect to a browser's DevTools WebSocket.
    ///
    /// # Errors
    ///
    /// [`GfError::Cdp`] when the connection fails.
    pub async fn connect(ws_url: &str) -> Result<Self> {
        let (socket, _) = timeout(Duration::from_secs(10), connect_async(ws_url))
            .await
            .map_err(|_| GfError::Cdp("connecting to DevTools timed out".into()))?
            .map_err(|e| GfError::Cdp(format!("connecting to DevTools: {e}")))?;
        let (calls, rx) = mpsc::channel(64);
        let (events, _) = broadcast::channel(1024);
        let task = tokio::spawn(run(socket, rx, events.clone()));
        Ok(Self {
            calls,
            events,
            next_id: Arc::new(AtomicU64::new(1)),
            task: Arc::new(task),
        })
    }

    /// Call `method` (on the browser, or on the flattened `session`) and return its result.
    ///
    /// # Errors
    ///
    /// [`GfError::Cdp`] for a protocol error reply, a closed connection or a timeout.
    pub async fn call(&self, method: &str, params: Value, session: Option<&str>) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let (Some(session), Some(obj)) = (session, message.as_object_mut()) {
            obj.insert("sessionId".into(), Value::String(session.to_owned()));
        }
        let (reply, rx) = oneshot::channel();
        self.calls
            .send(Call {
                id,
                message: message.to_string(),
                reply,
            })
            .await
            .map_err(|_| GfError::Cdp("the DevTools connection is closed".into()))?;
        timeout(CALL_TIMEOUT, rx)
            .await
            .map_err(|_| GfError::Cdp(format!("{method} timed out")))?
            .map_err(|_| GfError::Cdp("the DevTools connection closed mid-call".into()))?
    }

    /// Subscribe to events.
    #[must_use]
    pub fn events(&self) -> broadcast::Receiver<CdpEvent> {
        self.events.subscribe()
    }

    /// Whether the connection task has ended.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.task.is_finished()
    }
}

async fn run<S>(socket: S, mut calls: mpsc::Receiver<Call>, events: broadcast::Sender<CdpEvent>)
where
    S: futures_util::Stream<
            Item = std::result::Result<Message, tokio_tungstenite::tungstenite::Error>,
        > + futures_util::Sink<Message>
        + Unpin,
{
    let (mut sink, mut stream) = socket.split();
    let mut pending: HashMap<u64, Reply> = HashMap::new();
    loop {
        tokio::select! {
            call = calls.recv() => {
                let Some(call) = call else { break };
                if sink.send(Message::text(call.message)).await.is_err() {
                    let _ = call.reply.send(Err(GfError::Cdp("sending to DevTools failed".into())));
                    break;
                }
                pending.insert(call.id, call.reply);
            }
            frame = stream.next() => {
                let Some(Ok(frame)) = frame else { break };
                let Ok(text) = frame.into_text() else { continue };
                let Ok(message) = serde_json::from_str::<Value>(text.as_str()) else { continue };
                dispatch(&message, &mut pending, &events);
            }
        }
    }
    debug!(pending = pending.len(), "devtools connection closed");
    for (_, reply) in pending {
        let _ = reply.send(Err(GfError::Cdp("the DevTools connection closed".into())));
    }
}

fn dispatch(
    message: &Value,
    pending: &mut HashMap<u64, Reply>,
    events: &broadcast::Sender<CdpEvent>,
) {
    if let Some(id) = message.get("id").and_then(Value::as_u64) {
        let Some(reply) = pending.remove(&id) else {
            return;
        };
        let result = match message.get("error") {
            Some(error) => Err(GfError::Cdp(
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown DevTools error")
                    .to_owned(),
            )),
            None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
        };
        let _ = reply.send(result);
    } else if let Some(method) = message.get("method").and_then(Value::as_str) {
        let event = CdpEvent {
            method: method.to_owned(),
            params: message.get("params").cloned().unwrap_or(Value::Null),
            session_id: message
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_owned),
        };
        // Having no subscriber is normal: events are only read by the capture tool.
        let _ = events.send(event);
    }
}
