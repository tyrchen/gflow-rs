//! The billing-safety decision after a token-bearing write.
//!
//! - accepted: done;
//! - an explicit "unusual activity" refusal with no generation record: nothing was billed; retry
//!   **once**, with a token from a fresh browser process;
//! - a content refusal: final;
//! - anything else after the send: the outcome is unknown and the request is never resent.

use gflow_wire::{Envelope, SubmitOutcome, classify_reply};

use crate::{GfError, wire::WriteReply};

/// What to do after one attempt.
#[derive(Debug)]
pub enum Decision {
    /// Flow accepted the request.
    Accepted(Envelope),
    /// Flow refused without billing: retry once from a fresh browser.
    RetryFresh,
    /// Stop with this error.
    Fail(GfError),
}

/// Decide after attempt `attempt` (0-based) of `rpcid` in `project`.
#[must_use]
pub fn decide(rpcid: &str, project: &str, reply: WriteReply, attempt: u8) -> Decision {
    let outcome = match reply {
        WriteReply::NotSent(cause) => {
            return Decision::Fail(GfError::Network(format!("{rpcid} was not sent: {cause}")));
        }
        WriteReply::LostAfterSend(cause) => {
            return Decision::Fail(indeterminate(rpcid, project, cause));
        }
        WriteReply::Replied { status, body } => classify_reply(rpcid, Some(status), &body),
    };
    match outcome {
        SubmitOutcome::Accepted(envelope) => Decision::Accepted(envelope),
        SubmitOutcome::RefusedNotBilled if attempt == 0 => Decision::RetryFresh,
        SubmitOutcome::RefusedNotBilled => Decision::Fail(GfError::Refused),
        SubmitOutcome::Rejected => Decision::Fail(GfError::Rejected {
            rpcid: rpcid.to_owned(),
        }),
        SubmitOutcome::ContentPolicy { reason } => {
            Decision::Fail(GfError::ContentPolicy { reason })
        }
        SubmitOutcome::Indeterminate { cause, .. } => {
            Decision::Fail(indeterminate(rpcid, project, cause))
        }
        other => Decision::Fail(indeterminate(
            rpcid,
            project,
            format!("unrecognised outcome {other:?}"),
        )),
    }
}

fn indeterminate(rpcid: &str, project: &str, cause: String) -> GfError {
    GfError::Indeterminate {
        rpcid: rpcid.to_owned(),
        cause,
        project: project.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused() -> WriteReply {
        let body = r#")]}'
[["wrb.fr","YhhmEf",null,null,null,[7,null,[["type.googleapis.com/google.rpc.ErrorInfo",["PUBLIC_ERROR_UNUSUAL_ACTIVITY"]]]],"generic"]]"#;
        WriteReply::Replied {
            status: 200,
            body: body.into(),
        }
    }

    #[test]
    fn test_should_retry_a_refusal_exactly_once() {
        assert!(matches!(
            decide("YhhmEf", "p", refused(), 0),
            Decision::RetryFresh
        ));
        assert!(matches!(
            decide("YhhmEf", "p", refused(), 1),
            Decision::Fail(GfError::Refused)
        ));
    }

    #[test]
    fn test_should_never_retry_after_a_lost_reply() {
        let d = decide(
            "YhhmEf",
            "p",
            WriteReply::LostAfterSend("timeout".into()),
            0,
        );
        assert!(matches!(d, Decision::Fail(GfError::Indeterminate { .. })));
        let d = decide(
            "YhhmEf",
            "p",
            WriteReply::Replied {
                status: 502,
                body: String::new(),
            },
            0,
        );
        assert!(matches!(d, Decision::Fail(GfError::Indeterminate { .. })));
    }

    #[test]
    fn test_should_report_unsent_request_as_safe_network_error() {
        let d = decide("YhhmEf", "p", WriteReply::NotSent("refused".into()), 0);
        let Decision::Fail(e) = d else { panic!("fail") };
        assert_eq!(e.charged(), crate::Charged::No);
    }
}
