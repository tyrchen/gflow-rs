//! Errors raised while decoding Flow replies.

use thiserror::Error;

/// A reply that does not carry what the protocol says it must.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WireError {
    /// The app shell carried no `at` token: the cookies are signed out.
    #[error("the Flow app shell carries no session token: the profile is signed out")]
    SignedOut,
    /// A reply's shape differs from the measured one; Flow's frontend probably changed.
    #[error("batchexecute {rpcid}: {detail}")]
    Drift {
        /// The rpc id whose reply was unreadable.
        rpcid: String,
        /// What was expected and not found (never carries tokens or signed URLs).
        detail: String,
    },
    /// The caller asked for a request shape that was never measured on the live service.
    #[error("unmeasured request shape: {0}")]
    Unmeasured(String),
}

impl WireError {
    pub(crate) fn drift(rpcid: &str, detail: impl Into<String>) -> Self {
        Self::Drift {
            rpcid: rpcid.to_owned(),
            detail: detail.into(),
        }
    }
}
