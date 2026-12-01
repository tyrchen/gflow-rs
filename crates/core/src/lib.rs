//! The engine behind `gf`: drive Google Flow with your own account to spend credits on video.
//!
//! The architecture follows one measured fact: Flow's `batchexecute` RPCs need only cookies and
//! three page tokens, **except** that every token-bearing write carries a single-use reCAPTCHA
//! Enterprise token that only Google's own script on a real `flow.google.com` page can mint.
//! So:
//!
//! - [`chrome`] launches the system Google Chrome on the profile directory and speaks a minimal
//!   Chrome DevTools Protocol subset to it. The [`chrome::BrowserHandle`] actor owns that process
//!   and answers two questions: "mint a token for this action" and "what are the cookies".
//! - [`wire::WireClient`] sends every RPC over plain HTTPS (rustls), with no redirects and no
//!   cookie store of its own.
//! - [`flow::Flow`] combines the two into the operations the CLI offers, and applies the
//!   billing-safety rules in [`submit`]: a write is sent once; only an explicit "unusual activity"
//!   refusal with no generation record is retried, once, from a fresh browser.

#![forbid(unsafe_code)]

pub mod chrome;
pub mod config;
pub mod download;
pub mod error;
pub mod film;
pub mod flow;
pub mod ledger;
pub mod lyria;
pub mod media;
pub mod mediakit;
pub mod paths;
pub mod profile;
pub mod qa;
pub mod session;
pub mod submit;
pub mod video;
pub mod wire;
pub mod writes;

pub use error::{Charged, GfError, NextAction, Result};
