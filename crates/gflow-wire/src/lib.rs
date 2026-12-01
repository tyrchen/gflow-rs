//! Pure codec for Google Flow's `batchexecute` protocol.
//!
//! Flow (`flow.google.com`) talks to its backend through one endpoint,
//! `POST /_/AiSandboxAngularFrontend/data/batchexecute?rpcids=<id>`, authenticated by the
//! session cookies plus three tokens scraped from the app shell. This crate owns everything about
//! that protocol that needs no I/O:
//!
//! - [`ShellTokens`]: the `at` / `f.sid` / `bl` tokens read from the app shell HTML;
//! - [`RpcCall`]: one request (rpc id, inner payload, source path) and its URL and form body;
//! - [`Envelope`]: the anti-XSSI reply, split into payload frames and error frames;
//! - [`rpc`]: builders for every RPC gf sends, and parsers for their replies;
//! - [`classify_reply`]: the billing-safety classification of a submit reply.
//!
//! Every shape here was measured against the live service by the Python `gflow-cli` project
//! (its `docs/FLOW_WIRE_RPCS.md` and spike notes). Payloads are positional JSPB arrays, so the
//! parsers locate records **by shape**, not by fixed index, and fail loudly with
//! [`WireError::Drift`] instead of guessing.
//!
//! ```
//! use gflow_wire::{Envelope, rpc};
//!
//! let body = ")]}'\n\n[[\"wrb.fr\",\"nzlxg\",\"[50,3,8,1,null,50,[1764000000]]\",null,null,null,\"generic\"]]\n";
//! let envelope = Envelope::parse(body);
//! let credits = rpc::Credits::from_envelope(&envelope)?;
//! assert_eq!(credits.balance, 50);
//! # Ok::<(), gflow_wire::WireError>(())
//! ```

#![forbid(unsafe_code)]

mod crop;
mod envelope;
mod error;
mod ids;
mod jspb;
mod outcome;
mod redact;
mod request;
pub mod rpc;
mod shell;

pub use crop::{CropBox, centred_crop};
pub use envelope::{Envelope, Frame, RpcError};
pub use error::WireError;
pub use ids::{IdError, MediaId, ProjectId, WorkflowId, is_uuid};
pub use outcome::{CONTENT_SAFETY_REASONS, SubmitOutcome, UNUSUAL_ACTIVITY_REASON, classify_reply};
pub use redact::redact_tokens;
pub use request::{BATCHEXECUTE_URL, ORIGIN, RpcCall};
pub use shell::ShellTokens;
