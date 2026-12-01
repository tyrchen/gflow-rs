//! Reads about generated media.

use serde_json::json;

use crate::{ProjectId, RpcCall};

/// `jwpduf`: the status of one generation, by record id (a workflow id, or a derived id such as
/// `<workflow>_upsampled`).
#[must_use]
pub fn poll_status(record_id: &str, project: &ProjectId) -> RpcCall {
    RpcCall::from_path(
        "jwpduf",
        json!([null, null, [[record_id]]]),
        format!("/project/{project}"),
    )
}

/// `as29s` in its **bare** form `[record_id]`: the reply names the original mp4 at
/// `flow-content.google/video/<record_id>` (the app's own form names only the poster).
#[must_use]
pub fn read_media(record_id: &str, project: &ProjectId) -> RpcCall {
    RpcCall::from_path("as29s", json!([record_id]), format!("/project/{project}"))
}

/// `Zzl0ze`: every record in a project, queued ones included.
#[must_use]
pub fn project_contents(project: &ProjectId) -> RpcCall {
    RpcCall::from_path(
        "Zzl0ze",
        json!([format!("projects/{project}"), null, null, null, [1]]),
        format!("/project/{project}"),
    )
}
