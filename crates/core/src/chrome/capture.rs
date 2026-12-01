//! Record the `batchexecute` traffic of a real Flow session, for measuring request shapes.
//!
//! The capture opens a headed Chrome on the profile with DevTools attached, enables the Network
//! domain on every page, and writes one JSON line per `batchexecute` request and reply: the rpc
//! ids, the decoded `f.req` payloads and the reply body. Token-like strings (reCAPTCHA tokens,
//! signed URL signatures) are redacted before anything is written.

use std::{collections::HashMap, path::Path};

use gflow_wire::{Envelope, redact_tokens};
use serde_json::{Value, json};
use tokio::{fs::File, io::AsyncWriteExt, sync::broadcast::error::RecvError};
use tracing::{info, warn};

use super::{Cdp, CdpEvent, launch::Visibility, launch_with_devtools};
use crate::{GfError, Result};

/// Run a capture until the user closes the browser; returns the number of records written.
///
/// # Errors
///
/// [`GfError::Chrome`] / [`GfError::Cdp`] when Chrome cannot be driven; [`GfError::Io`] when the
/// output cannot be written.
pub async fn run(
    chrome: &Path,
    user_data_dir: &Path,
    proxy: Option<&str>,
    out: &Path,
) -> Result<usize> {
    let mut process =
        launch_with_devtools(chrome, user_data_dir, Visibility::Headed, proxy).await?;
    let cdp = Cdp::connect(&process.ws_url).await?;
    let mut events = cdp.events();
    cdp.call(
        "Target.setAutoAttach",
        json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
        None,
    )
    .await?;
    cdp.call(
        "Target.setDiscoverTargets",
        json!({ "discover": true }),
        None,
    )
    .await?;
    let page = cdp
        .call(
            "Target.createTarget",
            json!({ "url": format!("{}/", gflow_wire::ORIGIN) }),
            None,
        )
        .await?;
    info!(target = ?page.get("targetId"), "capture started: use Flow in the window, quit Chrome to finish");
    let mut file = File::create(out)
        .await
        .map_err(GfError::io(format!("creating {}", out.display())))?;
    let mut requests: HashMap<String, Value> = HashMap::new();
    let mut written = 0usize;
    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            Err(RecvError::Lagged(n)) => {
                warn!(skipped = n, "capture fell behind; some events were dropped");
                continue;
            }
            Err(RecvError::Closed) => break,
        };
        if let Some(record) = handle(&cdp, &event, &mut requests).await {
            let line = redact_tokens(&record.to_string());
            file.write_all(line.as_bytes())
                .await
                .map_err(GfError::io("writing capture"))?;
            file.write_all(b"\n")
                .await
                .map_err(GfError::io("writing capture"))?;
            file.flush().await.map_err(GfError::io("writing capture"))?;
            written += 1;
        }
        if cdp.is_closed() {
            break;
        }
    }
    let _ = process.child.wait().await;
    Ok(written)
}

async fn handle(
    cdp: &Cdp,
    event: &CdpEvent,
    requests: &mut HashMap<String, Value>,
) -> Option<Value> {
    let session = event.session_id.as_deref();
    match event.method.as_str() {
        "Target.attachedToTarget" => {
            let child = event.params.get("sessionId").and_then(Value::as_str)?;
            let _ = cdp
                .call(
                    "Network.enable",
                    json!({ "maxPostDataSize": 4_194_304 }),
                    Some(child),
                )
                .await;
            let _ = cdp
                .call("Runtime.runIfWaitingForDebugger", json!({}), Some(child))
                .await;
            None
        }
        "Network.requestWillBeSent" => {
            let request = event.params.get("request")?;
            let url = request.get("url").and_then(Value::as_str)?;
            if !url.contains("/data/batchexecute") {
                return None;
            }
            let id = event
                .params
                .get("requestId")
                .and_then(Value::as_str)?
                .to_owned();
            let body = request
                .get("postData")
                .and_then(Value::as_str)
                .unwrap_or_default();
            requests.insert(
                id,
                json!({ "url": strip_query_tokens(url), "calls": decode_f_req(body) }),
            );
            None
        }
        "Network.loadingFinished" => {
            let id = event.params.get("requestId").and_then(Value::as_str)?;
            let mut record = requests.remove(id)?;
            let body = cdp
                .call(
                    "Network.getResponseBody",
                    json!({ "requestId": id }),
                    session,
                )
                .await
                .ok();
            let text = body
                .as_ref()
                .and_then(|b| b.get("body"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let envelope = Envelope::parse(text);
            let frames: Vec<Value> = envelope
                .frames
                .iter()
                .map(|f| json!({ "rpcid": f.rpcid, "payload": f.payload }))
                .collect();
            let errors: Vec<Value> = envelope
                .errors
                .iter()
                .map(|e| json!({ "rpcid": e.rpcid, "code": e.code, "reasons": e.reasons }))
                .collect();
            if let Some(obj) = record.as_object_mut() {
                obj.insert(
                    "reply".into(),
                    json!({ "frames": frames, "errors": errors }),
                );
            }
            Some(record)
        }
        _ => None,
    }
}

/// The `f.req` calls of a request body: `[{rpcid, payload}]`.
fn decode_f_req(body: &str) -> Vec<Value> {
    let f_req = form_value(body, "f.req").and_then(|v| serde_json::from_str::<Value>(&v).ok());
    f_req
        .as_ref()
        .and_then(|v| v.pointer("/0"))
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |calls| {
            calls
                .iter()
                .filter_map(|call| {
                    let rpcid = call.get(0)?.as_str()?;
                    let inner = call.get(1)?.as_str()?;
                    Some(json!({ "rpcid": rpcid, "payload": serde_json::from_str::<Value>(inner).unwrap_or(Value::Null) }))
                })
                .collect()
        })
}

fn form_value(body: &str, key: &str) -> Option<String> {
    form_urlencoded::parse(body.as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

/// The URL without its session query values (`f.sid`, `at`).
fn strip_query_tokens(url: &str) -> String {
    let Some((base, query)) = url.split_once('?') else {
        return url.to_owned();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|p| !p.starts_with("f.sid=") && !p.starts_with("at="))
        .collect();
    format!("{base}?{}", kept.join("&"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_decode_f_req_calls() {
        let body = gflow_wire::RpcCall::from_root("jHPbke", json!(["projects/*", [null, ["t"]]]))
            .body("secret-at");
        let calls = decode_f_req(&body);
        assert_eq!(
            calls,
            vec![json!({ "rpcid": "jHPbke", "payload": ["projects/*", [null, ["t"]]] })]
        );
    }

    #[test]
    fn test_should_strip_session_values_from_url() {
        let url = "https://flow.google.com/_/x/data/batchexecute?rpcids=a&f.sid=-123&bl=boq_x&rt=c";
        assert_eq!(
            strip_query_tokens(url),
            "https://flow.google.com/_/x/data/batchexecute?rpcids=a&bl=boq_x&rt=c"
        );
    }
}
