//! Billing-safety classification of a submit reply.
//!
//! The rule (measured by gflow-cli, spike 2026-09-27): once the bytes of a billed request have
//! left the process, Flow may have accepted and billed it. Only one reply shape proves it did
//! not: HTTP 200 carrying exactly one error frame for the rpc id, naming
//! `PUBLIC_ERROR_UNUSUAL_ACTIVITY`, and no generation record anywhere in the body.

use crate::{Envelope, rpc::record};

/// Flow's anti-abuse refusal reason. On a submit it means nothing was billed.
pub const UNUSUAL_ACTIVITY_REASON: &str = "PUBLIC_ERROR_UNUSUAL_ACTIVITY";

/// The gRPC status of a malformed request.
const INVALID_ARGUMENT: i64 = 3;

/// Flow's content-safety refusal reasons. Final: never resent.
pub const CONTENT_SAFETY_REASONS: [&str; 4] = [
    "PUBLIC_ERROR_UNSAFE_GENERATION",
    "PUBLIC_ERROR_UNSAFE_CONTENT",
    "PUBLIC_ERROR_UNSAFE_FACE",
    "PUBLIC_ERROR_UNSAFE_IDENTITY",
];

/// What a submit reply proves about billing.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SubmitOutcome {
    /// HTTP 200 with a payload frame for the rpc id: Flow accepted the request.
    Accepted(Envelope),
    /// Flow refused the request as unusual activity and nothing was billed.
    RefusedNotBilled,
    /// Flow rejected the request itself as malformed (a single `INVALID_ARGUMENT` error frame and
    /// no generation record). Not billed: measured three times on 2026-12-01 (`ogiZ0b` and
    /// `eb1hJf`, balance unchanged). The request shape is wrong; resending it would fail the same
    /// way.
    Rejected,
    /// Flow refused the content. Final; not billed.
    ContentPolicy {
        /// The safety reason Flow named.
        reason: String,
    },
    /// Anything else after the send: Flow may have billed, so the request must never be resent.
    Indeterminate {
        /// Why the outcome is unknown.
        cause: String,
        /// The HTTP status, when a reply arrived.
        status: Option<u16>,
        /// The `ErrorInfo` reasons of the rpc id's error frames.
        reasons: Vec<String>,
        /// The gRPC code of the first error frame.
        code: Option<i64>,
    },
}

/// Classify the reply to a billed `rpcid`. `status` is `None` when the request timed out
/// after it was sent.
///
/// ```
/// use flow_wire::{classify_reply, SubmitOutcome};
/// let refused = r#")]}'
/// [["wrb.fr","ogiZ0b",null,null,null,[7,null,[["type.googleapis.com/google.rpc.ErrorInfo",["PUBLIC_ERROR_UNUSUAL_ACTIVITY"]]]],"generic"]]"#;
/// assert_eq!(classify_reply("ogiZ0b", Some(200), refused), SubmitOutcome::RefusedNotBilled);
/// assert!(matches!(classify_reply("ogiZ0b", None, ""), SubmitOutcome::Indeterminate { .. }));
/// ```
#[must_use]
pub fn classify_reply(rpcid: &str, status: Option<u16>, body: &str) -> SubmitOutcome {
    let Some(status) = status else {
        return indeterminate("timeout after send", None, &[], None);
    };
    let envelope = Envelope::parse(body);
    let errors: Vec<_> = envelope.errors_for(rpcid).collect();
    // A "nothing was billed" verdict needs a reply that holds nothing else: no generation record
    // and no payload frame for the call.
    let bare = !has_generation_record(&envelope) && envelope.payload(rpcid).is_none();
    if let Some(reason) = errors
        .iter()
        .flat_map(|e| e.reasons.iter())
        .find(|r| CONTENT_SAFETY_REASONS.contains(&r.as_str()))
        .filter(|_| bare)
    {
        return SubmitOutcome::ContentPolicy {
            reason: reason.clone(),
        };
    }
    if status != 200 {
        return indeterminate(&format!("HTTP {status}"), Some(status), &[], None);
    }
    if let Some(first) = errors.first() {
        let unusual = first.reasons.iter().any(|r| r == UNUSUAL_ACTIVITY_REASON);
        if errors.len() == 1 && bare {
            if unusual {
                return SubmitOutcome::RefusedNotBilled;
            }
            if first.code == Some(INVALID_ARGUMENT) && first.reasons.is_empty() {
                return SubmitOutcome::Rejected;
            }
        }
        let reasons: Vec<String> = errors.iter().flat_map(|e| e.reasons.clone()).collect();
        let cause = if unusual {
            "refusal frame accompanied by a generation record".to_owned()
        } else {
            format!("rpc error {:?} (gRPC {:?})", reasons, first.code)
        };
        return indeterminate(&cause, Some(200), &reasons, first.code);
    }
    if envelope.payload(rpcid).is_none() {
        return indeterminate(
            "unparseable reply or missing rpc frame",
            Some(200),
            &[],
            None,
        );
    }
    SubmitOutcome::Accepted(envelope)
}

fn indeterminate(
    cause: &str,
    status: Option<u16>,
    reasons: &[String],
    code: Option<i64>,
) -> SubmitOutcome {
    SubmitOutcome::Indeterminate {
        cause: cause.to_owned(),
        status,
        reasons: reasons.to_vec(),
        code,
    }
}

fn has_generation_record(envelope: &Envelope) -> bool {
    envelope
        .frames
        .iter()
        .filter_map(|f| f.payload.as_ref())
        .any(|p| {
            record::find_record(p, None).is_some()
                || !crate::rpc::image::image_records(p).is_empty()
        })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::envelope::tests::{envelope, error_envelope};

    #[test]
    fn test_should_accept_reply_with_payload_frame() {
        let body = envelope(&[("YhhmEf", json!([null, 10]))]);
        assert!(matches!(
            classify_reply("YhhmEf", Some(200), &body),
            SubmitOutcome::Accepted(_)
        ));
    }

    #[test]
    fn test_should_mark_unusual_activity_as_refused_not_billed() {
        let body = error_envelope("YhhmEf", 7, UNUSUAL_ACTIVITY_REASON);
        assert_eq!(
            classify_reply("YhhmEf", Some(200), &body),
            SubmitOutcome::RefusedNotBilled
        );
    }

    #[test]
    fn test_should_not_trust_a_refusal_next_to_a_payload_frame() {
        let refusal = error_envelope("YhhmEf", 7, UNUSUAL_ACTIVITY_REASON);
        let payload = envelope(&[("YhhmEf", json!([null, 10]))]);
        let both = format!("{refusal}\n{}", payload.trim_start_matches(")]}'"));
        assert!(matches!(
            classify_reply("YhhmEf", Some(200), &both),
            SubmitOutcome::Indeterminate { .. }
        ));
    }

    #[test]
    fn test_should_mark_bare_invalid_argument_as_rejected() {
        let body = r#")]}'
[["wrb.fr","eb1hJf",null,null,null,[3],"generic"]]"#;
        assert_eq!(
            classify_reply("eb1hJf", Some(200), body),
            SubmitOutcome::Rejected
        );
    }

    #[test]
    fn test_should_mark_content_refusal_regardless_of_status() {
        let body = error_envelope("ogiZ0b", 3, "PUBLIC_ERROR_UNSAFE_FACE");
        assert_eq!(
            classify_reply("ogiZ0b", Some(400), &body),
            SubmitOutcome::ContentPolicy {
                reason: "PUBLIC_ERROR_UNSAFE_FACE".into()
            }
        );
    }

    #[test]
    fn test_should_never_call_ambiguous_replies_refused() {
        for (status, body) in [
            (Some(500), String::new()),
            (Some(200), String::new()),
            (
                Some(200),
                error_envelope("YhhmEf", 3, "PUBLIC_ERROR_SOMETHING_ELSE"),
            ),
            (Some(200), envelope(&[("other", json!([]))])),
            (None, String::new()),
        ] {
            let outcome = classify_reply("YhhmEf", status, &body);
            assert!(
                matches!(outcome, SubmitOutcome::Indeterminate { .. }),
                "{status:?} {body}"
            );
        }
    }

    #[test]
    fn test_should_not_trust_refusal_next_to_a_generation_record() {
        let record = json!([
            "11111111-1111-4111-8111-111111111111",
            "22222222-2222-4222-8222-222222222222",
            "33333333-3333-4333-8333-333333333333",
            null,
            null,
            [null, "p", null, null, null, null, null, null, [6]]
        ]);
        let mut body = error_envelope("YhhmEf", 7, UNUSUAL_ACTIVITY_REASON);
        body.push_str(&envelope(&[("jwpduf", json!([null, 1, [[record]]]))]));
        assert!(matches!(
            classify_reply("YhhmEf", Some(200), &body),
            SubmitOutcome::Indeterminate { .. }
        ));
    }
}
