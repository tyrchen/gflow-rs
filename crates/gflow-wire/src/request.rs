//! One `batchexecute` request: rpc id, inner payload and the page it is sent from.

use std::fmt;

use serde_json::Value;

use crate::ShellTokens;

/// Flow's origin.
pub const ORIGIN: &str = "https://flow.google.com";
/// The single RPC endpoint every call is sent to.
pub const BATCHEXECUTE_URL: &str =
    "https://flow.google.com/_/AiSandboxAngularFrontend/data/batchexecute";

/// One RPC as Flow's frontend would send it. Its `Debug` form omits the payload, which can carry
/// a reCAPTCHA token.
#[derive(Clone, PartialEq)]
pub struct RpcCall {
    /// The rpc id (`nzlxg`, `ogiZ0b`, …).
    pub rpcid: &'static str,
    /// The inner payload, JSON-encoded into the `f.req` frame as a string.
    pub payload: Value,
    /// The page path the app would be on (`/`, `/project/<id>`); sent as `source-path`
    /// and in the `referer` header.
    pub source_path: String,
}

impl fmt::Debug for RpcCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RpcCall")
            .field("rpcid", &self.rpcid)
            .field("source_path", &self.source_path)
            .field("payload", &"<redacted>")
            .finish()
    }
}

impl RpcCall {
    /// A call sent from the projects page (`/`).
    #[must_use]
    pub fn from_root(rpcid: &'static str, payload: Value) -> Self {
        Self {
            rpcid,
            payload,
            source_path: "/".to_owned(),
        }
    }

    /// A call sent from a page under `path`.
    #[must_use]
    pub fn from_path(rpcid: &'static str, payload: Value, path: String) -> Self {
        Self {
            rpcid,
            payload,
            source_path: path,
        }
    }

    /// The request URL with its query (`rpcids`, `source-path`, `bl`, `f.sid`, `hl`,
    /// `_reqid`, `rt`).
    ///
    /// ```
    /// use gflow_wire::{RpcCall, ShellTokens};
    /// let tokens = ShellTokens { at: "a".into(), fsid: Some("-1".into()), bl: Some("boq_x".into()) };
    /// let url = RpcCall::from_root("nzlxg", serde_json::json!([])).url(&tokens, 1234);
    /// assert!(url.starts_with(gflow_wire::BATCHEXECUTE_URL));
    /// assert!(url.contains("rpcids=nzlxg") && url.contains("source-path=%2F") && url.contains("_reqid=1234"));
    /// ```
    #[must_use]
    pub fn url(&self, tokens: &ShellTokens, reqid: u32) -> String {
        let mut query = form_urlencoded::Serializer::new(String::new());
        query
            .append_pair("rpcids", self.rpcid)
            .append_pair("source-path", &self.source_path);
        if let Some(bl) = &tokens.bl {
            query.append_pair("bl", bl);
        }
        if let Some(fsid) = &tokens.fsid {
            query.append_pair("f.sid", fsid);
        }
        query
            .append_pair("hl", "en")
            .append_pair("_reqid", &reqid.to_string())
            .append_pair("rt", "c");
        format!("{BATCHEXECUTE_URL}?{}", query.finish())
    }

    /// The form-encoded body: `f.req=[[["<rpcid>","<payload json>",null,"generic"]]]&at=<at>`.
    ///
    /// ```
    /// let call = gflow_wire::RpcCall::from_root("nzlxg", serde_json::json!([]));
    /// assert_eq!(call.body("t"), "f.req=%5B%5B%5B%22nzlxg%22%2C%22%5B%5D%22%2Cnull%2C%22generic%22%5D%5D%5D&at=t");
    /// ```
    #[must_use]
    pub fn body(&self, at: &str) -> String {
        let inner = self.payload.to_string();
        let frame = Value::Array(vec![Value::Array(vec![Value::Array(vec![
            Value::String(self.rpcid.to_owned()),
            Value::String(inner),
            Value::Null,
            Value::String("generic".to_owned()),
        ])])]);
        form_urlencoded::Serializer::new(String::new())
            .append_pair("f.req", &frame.to_string())
            .append_pair("at", at)
            .finish()
    }

    /// The `referer` header value for this call.
    #[must_use]
    pub fn referer(&self) -> String {
        format!("{ORIGIN}{}", self.source_path)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn test_should_not_debug_print_the_payload() {
        let call = RpcCall::from_root("ogiZ0b", serde_json::json!(["secret-token"]));
        let shown = format!("{call:?}");
        assert!(!shown.contains("secret-token"), "{shown}");
        assert!(shown.contains("ogiZ0b"));
    }

    #[test]
    fn test_should_embed_payload_as_compact_json_string() {
        let call = RpcCall::from_root("jHPbke", json!(["projects/*", [null, ["t"]], [null, 22]]));
        let body = call.body("AT");
        let decoded: Vec<(String, String)> = form_urlencoded::parse(body.as_bytes())
            .into_owned()
            .collect();
        assert_eq!(decoded[1], ("at".to_owned(), "AT".to_owned()));
        let frame: Value = serde_json::from_str(&decoded[0].1).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(frame[0][0][0], "jHPbke");
        assert_eq!(frame[0][0][1], r#"["projects/*",[null,["t"]],[null,22]]"#);
        assert_eq!(frame[0][0][3], "generic");
    }

    #[test]
    fn test_should_omit_absent_optional_tokens_from_query() {
        let tokens = ShellTokens {
            at: "a".into(),
            fsid: None,
            bl: None,
        };
        let url = RpcCall::from_path("as29s", json!([]), "/project/x".into()).url(&tokens, 7);
        assert!(!url.contains("bl=") && !url.contains("f.sid="));
        assert!(url.contains("source-path=%2Fproject%2Fx"));
    }
}
