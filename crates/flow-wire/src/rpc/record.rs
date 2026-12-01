//! Flow's generation record, shared by the video submit, the status poll and the result read.
//!
//! The record is `[workflow_id, project_id, media_id, _, _, DETAILS, _, MEDIA_INFO]` and is
//! located **by that shape** (three UUIDs, then a list at slot 5), never by position:
//! `YhhmEf` wraps it as `[null, balance, [[media…]], [[record]]]`, `jwpduf` as
//! `[null, n, [[record]]]`, `as29s` returns it bare.
//!
//! `DETAILS[8]` is the status cell: `[6]` submitted, `[2]` running, `[3]` done; a failure
//! carries `[status, [code, text], [text…]]`. `DETAILS[13]` is the mp4 byte size,
//! `MEDIA_INFO[0][8]` the clip URL (never an `/asb/` poster URL).

use serde::Serialize;
use serde_json::Value;

use crate::{Envelope, WireError, is_uuid, jspb};

const STATUS_RUNNING: i64 = 2;
const STATUS_DONE: i64 = 3;
const STATUS_STUB: i64 = 4;
const STATUS_SUBMITTED: i64 = 6;

/// Where a generation stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "state")]
#[non_exhaustive]
pub enum GenerationStatus {
    /// Accepted, not started.
    Submitted,
    /// Rendering.
    Running,
    /// Finished; the media can be read.
    Done,
    /// Flow failed it.
    Failed {
        /// The raw status Flow reported.
        status: Option<i64>,
        /// Flow's error code, when it named one.
        code: Option<i64>,
        /// Flow's error text, when it named one.
        message: Option<String>,
    },
}

/// One generation as Flow reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationRecord {
    /// The record id (a workflow id, or a derived id such as `<workflow>_upsampled`).
    pub record_id: String,
    /// The project it belongs to.
    pub project_id: Option<String>,
    /// The media id; absent on a stub.
    pub media_id: Option<String>,
    /// Its status.
    pub status: GenerationStatus,
    /// The mp4 size in bytes, once known.
    pub size_bytes: Option<u64>,
    /// The signed clip URL, when this reply carries it. A bearer credential: never log it.
    #[serde(skip)]
    pub video_url: Option<String>,
}

/// What a `jwpduf` poll says about one record id.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PollState {
    /// No record with that id in the reply.
    Missing,
    /// A stub: Flow knows the id but has no media yet.
    Pending,
    /// Submitted or rendering.
    Running(GenerationRecord),
    /// Finished.
    Done(GenerationRecord),
    /// Failed; final.
    Failed(GenerationRecord),
}

/// The first record-shaped list under `node`, depth first; with `workflow`, the first whose
/// slot 0 is that id (a project-wide reply can list another clip first).
pub(crate) fn find_record<'a>(node: &'a Value, workflow: Option<&str>) -> Option<&'a Vec<Value>> {
    let items = node.as_array()?;
    if is_record(items) && workflow.is_none_or(|w| items.first().and_then(Value::as_str) == Some(w))
    {
        return Some(items);
    }
    items.iter().find_map(|child| find_record(child, workflow))
}

fn is_record(items: &[Value]) -> bool {
    items.len() >= 6
        && items.get(5).is_some_and(Value::is_array)
        && (0..3).all(|i| items.get(i).and_then(Value::as_str).is_some_and(is_uuid))
}

/// The first list whose slot 0 is exactly `record_id` and slot 5 a list (derived ids such as
/// `<uuid>_upsampled` are not UUIDs, so [`find_record`] cannot see them).
fn find_exact_record<'a>(node: &'a Value, record_id: &str) -> Option<&'a Vec<Value>> {
    let items = node.as_array()?;
    if items.first().and_then(Value::as_str) == Some(record_id)
        && items.get(5).is_some_and(Value::is_array)
    {
        return Some(items);
    }
    items
        .iter()
        .find_map(|child| find_exact_record(child, record_id))
}

fn decode(rec: &[Value]) -> GenerationRecord {
    let cell = jspb::at_in(rec, &[5, 8]).and_then(Value::as_array);
    let status = cell.and_then(|c| c.first()).and_then(Value::as_i64);
    let error = cell
        .and_then(|c| c.get(1))
        .and_then(Value::as_array)
        .and_then(|pair| Some((pair.first()?.as_i64()?, pair.get(1)?.as_str()?.to_owned())));
    let status = match (status, error) {
        (Some(STATUS_DONE), None) => GenerationStatus::Done,
        (Some(STATUS_RUNNING), None) => GenerationStatus::Running,
        (Some(STATUS_SUBMITTED) | None, None) => GenerationStatus::Submitted,
        (status, error) => GenerationStatus::Failed {
            status,
            code: error.as_ref().map(|(c, _)| *c),
            message: error.map(|(_, m)| m),
        },
    };
    let text = |i: usize| {
        rec.get(i)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    GenerationRecord {
        record_id: text(0).unwrap_or_default(),
        project_id: text(1),
        media_id: text(2),
        status,
        size_bytes: jspb::at_in(rec, &[5, 13]).and_then(Value::as_u64),
        video_url: jspb::at_in(rec, &[7, 0, 8])
            .and_then(Value::as_str)
            .filter(|u| is_clip_url(u))
            .map(str::to_owned),
    }
}

/// The record a submit reply (`YhhmEf` / `eb1hJf`) carries.
///
/// # Errors
///
/// [`WireError::Drift`] when no record-shaped list is in the frame. The submit was accepted at
/// that point, so the caller must reconcile, never resend.
pub fn submitted_record(envelope: &Envelope, rpcid: &str) -> Result<GenerationRecord, WireError> {
    envelope
        .payload(rpcid)
        .and_then(|p| find_record(p, None))
        .map(|rec| decode(rec))
        .ok_or_else(|| {
            WireError::drift(
                rpcid,
                "no generation record ([uuid, uuid, uuid, _, _, [details…]]) in the reply",
            )
        })
}

/// What a `jwpduf` reply says about `record_id`.
#[must_use]
pub fn poll_state(envelope: &Envelope, record_id: &str) -> PollState {
    let records: Vec<_> = envelope
        .payloads("jwpduf")
        .filter_map(|p| find_exact_record(p, record_id))
        .collect();
    if records.is_empty() {
        return PollState::Missing;
    }
    for rec in &records {
        let record = decode(rec);
        let has_media = record.media_id.is_some();
        match &record.status {
            GenerationStatus::Done if has_media => return PollState::Done(record),
            GenerationStatus::Failed { status, code, .. }
                if has_media || code.is_some() || *status != Some(STATUS_STUB) =>
            {
                return PollState::Failed(record);
            }
            GenerationStatus::Running | GenerationStatus::Submitted if has_media => {
                return PollState::Running(record);
            }
            _ => {}
        }
    }
    PollState::Pending
}

/// The original mp4 URL in an `as29s` reply: an https URL whose path is `/video/<record_id>`.
/// The host is not checked here; the download allowlist decides.
#[must_use]
pub fn original_video_url(envelope: &Envelope, record_id: &str) -> Option<String> {
    let want = format!("/video/{record_id}");
    envelope
        .payloads("as29s")
        .filter_map(|p| find_exact_record(p, record_id))
        .flat_map(|rec| rec.iter().flat_map(jspb::strings).collect::<Vec<_>>())
        .find(|s| https_path(s) == Some(want.as_str()))
        .map(str::to_owned)
}

/// The size an `as29s` reply states for `record_id`.
#[must_use]
pub fn stated_size(envelope: &Envelope, record_id: &str) -> Option<u64> {
    envelope
        .payloads("as29s")
        .filter_map(|p| find_exact_record(p, record_id))
        .find_map(|rec| decode(rec).size_bytes)
}

/// The path of an `https://` URL (without query or fragment).
fn https_path(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let path = &rest[rest.find('/')?..];
    Some(path.split(['?', '#']).next().unwrap_or(path))
}

fn is_clip_url(url: &str) -> bool {
    https_path(url).is_some_and(|p| !p.starts_with("/asb/"))
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::envelope::tests::envelope;

    pub(crate) const WF: &str = "11111111-1111-4111-8111-111111111111";
    const PROJ: &str = "22222222-2222-4222-8222-222222222222";
    const MEDIA: &str = "33333333-3333-4333-8333-333333333333";
    const VIDEO_URL: &str = "https://flow-content.google/video/11111111-1111-4111-8111-111111111111?Expires=1&Signature=s";

    /// The record shared by `YhhmEf` / `jwpduf` / `as29s`, as gflow-cli captured it.
    pub(crate) fn record(
        status: i64,
        size: Option<u64>,
        error: Option<(i64, &str)>,
        url: bool,
    ) -> Value {
        let cell = match error {
            None => json!([status]),
            Some((code, text)) => json!([status, [code, text], [text]]),
        };
        let mut details = vec![
            json!([1_788_563_121, 855_319_000]),
            json!("prompt"),
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            json!([null, [["abra_t2v_8s", 1]]]),
            Value::Null,
            cell,
            json!(1),
        ];
        if let Some(size) = size {
            details.extend([
                json!("https://flow-content.google/p/x.jpg"),
                json!([]),
                Value::Null,
                json!(size),
            ]);
        }
        let media_info = json!([
            [
                null,
                926_545,
                null,
                null,
                null,
                null,
                null,
                "prompt",
                if url { json!(VIDEO_URL) } else { Value::Null },
                null,
                null,
                null,
                "abra_t2v_8s"
            ],
            [null, null, [8]],
            [WF]
        ]);
        json!([WF, PROJ, MEDIA, null, null, details, null, media_info])
    }

    #[test]
    fn test_should_find_submitted_record_inside_wrapper() {
        let payload = json!([
            null,
            881,
            [[MEDIA, null, null, ["t"], PROJ]],
            [[record(6, None, None, false)]]
        ]);
        let rec = submitted_record(
            &Envelope::parse(&envelope(&[("YhhmEf", payload)])),
            "YhhmEf",
        )
        .expect("record");
        assert_eq!(rec.record_id, WF);
        assert_eq!(rec.media_id.as_deref(), Some(MEDIA));
        assert_eq!(rec.status, GenerationStatus::Submitted);
    }

    #[test]
    fn test_should_fail_loudly_when_submit_reply_has_no_record() {
        let env = Envelope::parse(&envelope(&[("YhhmEf", json!([null, 881]))]));
        assert!(matches!(
            submitted_record(&env, "YhhmEf"),
            Err(WireError::Drift { .. })
        ));
    }

    #[test]
    fn test_should_track_poll_states() {
        let poll = |rec: Value| {
            poll_state(
                &Envelope::parse(&envelope(&[("jwpduf", json!([null, 881, [[rec]]]))])),
                WF,
            )
        };
        assert!(matches!(
            poll(record(2, None, None, false)),
            PollState::Running(_)
        ));
        let PollState::Done(done) = poll(record(3, Some(2_213_107), None, false)) else {
            panic!("done")
        };
        assert_eq!(done.size_bytes, Some(2_213_107));
        let PollState::Failed(failed) = poll(record(4, None, Some((13, "FAILED")), false)) else {
            panic!("failed")
        };
        assert!(matches!(
            failed.status,
            GenerationStatus::Failed { code: Some(13), .. }
        ));
        assert!(matches!(
            poll(record(7, None, None, false)),
            PollState::Failed(_)
        ));
    }

    #[test]
    fn test_should_treat_stub_without_media_as_pending() {
        let stub = json!([
            WF,
            "",
            "",
            null,
            null,
            [null, null, null, null, null, null, null, null, [4]]
        ]);
        let env = Envelope::parse(&envelope(&[("jwpduf", json!([null, null, [[stub]]]))]));
        assert_eq!(poll_state(&env, WF), PollState::Pending);
        assert_eq!(poll_state(&env, "other"), PollState::Missing);
    }

    #[test]
    fn test_should_find_derived_upsampled_record() {
        let id = format!("{WF}_upsampled");
        let mut rec = record(3, Some(9), None, false);
        rec[0] = json!(id);
        let env = Envelope::parse(&envelope(&[("jwpduf", json!([null, 1, [[rec]]]))]));
        assert!(matches!(poll_state(&env, &id), PollState::Done(_)));
    }

    #[test]
    fn test_should_read_original_video_url_and_reject_posters() {
        let env = Envelope::parse(&envelope(&[("as29s", record(3, Some(5), None, true))]));
        assert_eq!(original_video_url(&env, WF).as_deref(), Some(VIDEO_URL));
        assert_eq!(stated_size(&env, WF), Some(5));
        assert!(!is_clip_url(
            "https://lh3.googleusercontent.com/asb/abc=s100"
        ));
    }
}
