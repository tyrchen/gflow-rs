//! The `batchexecute` reply envelope.
//!
//! A reply starts with the anti-XSSI prefix `)]}'`, then chunk-length lines interleaved with JSON
//! arrays. Each `["wrb.fr", "<rpcid>", "<payload json string>", …]` row carries one RPC reply.
//! A row whose payload is `null` is an error frame; its slot 5 holds the gRPC status and the
//! `google.rpc.ErrorInfo` reasons.

use serde_json::{Deserializer, Value};

use crate::jspb;

const XSSI_PREFIX: &str = ")]}'";
const ERROR_TYPE_PREFIX: &str = "type.googleapis.com/";

/// One reply frame: the rpc id and its decoded payload.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// The rpc id the frame answers.
    pub rpcid: String,
    /// The decoded payload; `None` when the payload string was not valid JSON.
    pub payload: Option<Value>,
}

/// One error frame: the RPC failed, and Flow said how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    /// The rpc id that failed.
    pub rpcid: String,
    /// The gRPC status code (3 invalid argument, 5 not found, 7 permission denied, …).
    pub code: Option<i64>,
    /// The `ErrorInfo` reasons, e.g. `PUBLIC_ERROR_UNUSUAL_ACTIVITY`.
    pub reasons: Vec<String>,
}

/// A decoded reply: its payload frames and its error frames, in order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Envelope {
    /// Frames that carried a payload string.
    pub frames: Vec<Frame>,
    /// Frames with a null payload and a status at slot 5.
    pub errors: Vec<RpcError>,
}

impl Envelope {
    /// Decode a reply body. Lenient by design: chunk-length lines are skipped, each line that
    /// starts a JSON array is decoded on its own, and a body that is not an envelope (a login page,
    /// an HTML error) yields an empty envelope rather than an error.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let body = text.trim_start();
        let body = body.strip_prefix(XSSI_PREFIX).unwrap_or(body);
        let mut envelope = Self::default();
        for line in body.lines().map(str::trim).filter(|l| l.starts_with('[')) {
            let Some(Ok(decoded)) = Deserializer::from_str(line).into_iter::<Value>().next() else {
                continue;
            };
            for row in decoded.as_array().into_iter().flatten() {
                envelope.push_row(row);
            }
        }
        envelope
    }

    fn push_row(&mut self, row: &Value) {
        let Some(items) = row.as_array() else { return };
        if items.len() < 3 || items.first().and_then(Value::as_str) != Some("wrb.fr") {
            return;
        }
        let Some(rpcid) = items.get(1).and_then(Value::as_str) else {
            return;
        };
        match items.get(2) {
            Some(Value::String(raw)) => self.frames.push(Frame {
                rpcid: rpcid.to_owned(),
                payload: serde_json::from_str(raw).ok(),
            }),
            Some(Value::Null) => {
                if let Some(status) = items
                    .get(5)
                    .and_then(Value::as_array)
                    .filter(|s| !s.is_empty())
                {
                    let reasons = status
                        .get(2)
                        .map_or_else(Vec::new, jspb::strings)
                        .into_iter()
                        .filter(|s| !s.starts_with(ERROR_TYPE_PREFIX))
                        .map(str::to_owned)
                        .collect();
                    self.errors.push(RpcError {
                        rpcid: rpcid.to_owned(),
                        code: status.first().and_then(Value::as_i64),
                        reasons,
                    });
                }
            }
            _ => {}
        }
    }

    /// The first decoded payload for `rpcid`.
    #[must_use]
    pub fn payload(&self, rpcid: &str) -> Option<&Value> {
        self.frames
            .iter()
            .filter(|f| f.rpcid == rpcid)
            .find_map(|f| f.payload.as_ref())
    }

    /// Every decoded payload for `rpcid`, in order.
    pub fn payloads<'a>(&'a self, rpcid: &'a str) -> impl Iterator<Item = &'a Value> + 'a {
        self.frames
            .iter()
            .filter(move |f| f.rpcid == rpcid)
            .filter_map(|f| f.payload.as_ref())
    }

    /// The error frames for `rpcid`.
    pub fn errors_for<'a>(&'a self, rpcid: &'a str) -> impl Iterator<Item = &'a RpcError> + 'a {
        self.errors.iter().filter(move |e| e.rpcid == rpcid)
    }

    /// Whether any error frame for `rpcid` names `reason`.
    #[must_use]
    pub fn has_reason(&self, rpcid: &str, reason: &str) -> bool {
        self.errors_for(rpcid)
            .any(|e| e.reasons.iter().any(|r| r == reason))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fmt::Write;

    use serde_json::{Value, json};

    use super::*;

    /// `)]}'` + chunk-length lines + `wrb.fr` frames, as the wire sends it.
    pub(crate) fn envelope(frames: &[(&str, Value)]) -> String {
        let mut out = String::from(")]}'\n\n");
        for (rpcid, payload) in frames {
            let row = json!([
                [
                    "wrb.fr",
                    rpcid,
                    payload.to_string(),
                    null,
                    null,
                    null,
                    "generic"
                ],
                ["di", 42]
            ]);
            let body = row.to_string();
            let _ = write!(out, "{}\n{body}\n", body.len() + 1);
        }
        let tail = json!([["e", 4, null, null, 1042]]).to_string();
        let _ = write!(out, "{}\n{tail}\n", tail.len() + 1);
        out
    }

    pub(crate) fn error_envelope(rpcid: &str, code: i64, reason: &str) -> String {
        let row = json!([[
            "wrb.fr",
            rpcid,
            null,
            null,
            null,
            [
                code,
                null,
                [["type.googleapis.com/google.rpc.ErrorInfo", [reason]]]
            ],
            "generic"
        ]]);
        format!(")]}}'\n\n{}\n{row}\n", row.to_string().len() + 1)
    }

    #[test]
    fn test_should_decode_frames_and_skip_length_lines() {
        let text = envelope(&[("jwpduf", json!([null, 1])), ("WuwhI", json!([]))]);
        let env = Envelope::parse(&text);
        let ids: Vec<_> = env.frames.iter().map(|f| f.rpcid.as_str()).collect();
        assert_eq!(ids, ["jwpduf", "WuwhI"]);
        assert_eq!(env.payload("jwpduf"), Some(&json!([null, 1])));
        assert_eq!(env.errors, vec![]);
    }

    #[test]
    fn test_should_yield_empty_envelope_for_non_envelope_text() {
        assert_eq!(Envelope::parse(""), Envelope::default());
        assert_eq!(Envelope::parse("<html>login</html>"), Envelope::default());
    }

    #[test]
    fn test_should_decode_error_frame_reasons_and_code() {
        let env = Envelope::parse(&error_envelope(
            "ogiZ0b",
            7,
            "PUBLIC_ERROR_UNUSUAL_ACTIVITY",
        ));
        assert_eq!(env.frames, vec![]);
        assert_eq!(
            env.errors,
            vec![RpcError {
                rpcid: "ogiZ0b".into(),
                code: Some(7),
                reasons: vec!["PUBLIC_ERROR_UNUSUAL_ACTIVITY".into()],
            }]
        );
        assert!(env.has_reason("ogiZ0b", "PUBLIC_ERROR_UNUSUAL_ACTIVITY"));
    }

    #[test]
    fn test_should_read_bare_status_error_without_reasons() {
        let row = r#"[["wrb.fr","YhhmEf",null,null,null,[5],"generic"]]"#;
        let env = Envelope::parse(row);
        assert_eq!(env.errors[0].code, Some(5));
        assert_eq!(env.errors[0].reasons, Vec::<String>::new());
    }
}
