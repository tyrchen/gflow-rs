//! Project reads and writes. None of them needs a reCAPTCHA token (spike 2026-11-10).

use serde::Serialize;
use serde_json::{Value, json};

use crate::{Envelope, ProjectId, RpcCall, WireError, is_uuid, jspb};

/// The projects page size Flow's own listing asks for.
pub const PROJECT_PAGE_SIZE: u32 = 21;

/// `UpteDb`: the account's projects, newest first.
#[must_use]
pub fn list_projects() -> RpcCall {
    RpcCall::from_root(
        "UpteDb",
        json!(["projects/*", PROJECT_PAGE_SIZE, null, null, null, null, [1]]),
    )
}

/// `ngNC2`: one project's title.
#[must_use]
pub fn get_project(project: &ProjectId) -> RpcCall {
    RpcCall::from_path(
        "ngNC2",
        json!([format!("tools/PINHOLE/projects/{project}")]),
        format!("/project/{project}"),
    )
}

/// `jHPbke`: create a project titled `title`.
#[must_use]
pub fn create_project(title: &str) -> RpcCall {
    RpcCall::from_root("jHPbke", json!(["projects/*", [null, [title]], [null, 22]]))
}

/// `o8DA4`: rename a project.
#[must_use]
pub fn rename_project(project: &ProjectId, title: &str) -> RpcCall {
    RpcCall::from_root(
        "o8DA4",
        json!([
            format!("projects/{project}"),
            [title],
            [["project_title"]],
            [null, 22]
        ]),
    )
}

/// `QI2zvc`: delete a project.
#[must_use]
pub fn delete_project(project: &ProjectId) -> RpcCall {
    RpcCall::from_root("QI2zvc", json!([format!("projects/{project}")]))
}

/// A project as the listing shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSummary {
    /// The project id.
    pub id: ProjectId,
    /// Its title.
    pub title: String,
    /// Last update, Unix seconds, when the listing carries it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<i64>,
}

/// The projects in an `UpteDb` (or `ngNC2`) reply: every `[<uuid>, [<title>, …]]` pair.
///
/// # Errors
///
/// [`WireError::Drift`] when the reply has no frame for `rpcid`.
pub fn parse_project_list(
    envelope: &Envelope,
    rpcid: &str,
) -> Result<Vec<ProjectSummary>, WireError> {
    let payload = envelope
        .payload(rpcid)
        .ok_or_else(|| WireError::drift(rpcid, "no reply frame"))?;
    let mut seen = std::collections::HashSet::new();
    Ok(jspb::lists(payload)
        .into_iter()
        .filter_map(|node| project(node))
        .filter(|p| seen.insert(p.id.clone()))
        .collect())
}

fn project(node: &[Value]) -> Option<ProjectSummary> {
    let id = node
        .first()?
        .as_str()
        .filter(|s| is_uuid(s))?
        .parse()
        .ok()?;
    let meta = node.get(1)?;
    let title = jspb::str_at(meta, &[0])?;
    Some(ProjectSummary {
        id,
        title: title.to_owned(),
        updated_at: jspb::i64_at(meta, &[2, 0]),
    })
}

/// The project a `jHPbke` reply created: `[<project id>, [<title>]]`.
///
/// # Errors
///
/// [`WireError::Drift`] when the reply does not carry that shape.
pub fn parse_created_project(envelope: &Envelope) -> Result<ProjectSummary, WireError> {
    let payload = envelope
        .payload("jHPbke")
        .ok_or_else(|| WireError::drift("jHPbke", "no reply frame"))?;
    payload
        .as_array()
        .and_then(|items| project(items))
        .ok_or_else(|| WireError::drift("jHPbke", "expected [project_id, [title]]"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::envelope::tests::envelope;

    const P1: &str = "58ec10b9-87f6-4c72-9243-8581bdfc93e5";
    const P2: &str = "ba1309c9-0000-4000-8000-000000000000";

    #[test]
    fn test_should_parse_project_listing() {
        let payload = json!([
            [
                [P1, ["Rainy night", null, [1_764_000_000]]],
                [P2, ["Second"]]
            ],
            "next"
        ]);
        let list = parse_project_list(
            &Envelope::parse(&envelope(&[("UpteDb", payload)])),
            "UpteDb",
        )
        .expect("parse");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].title, "Rainy night");
        assert_eq!(list[0].updated_at, Some(1_764_000_000));
        assert_eq!(list[1].id.as_str(), P2);
    }

    #[test]
    fn test_should_parse_created_project() {
        let env = Envelope::parse(&envelope(&[("jHPbke", json!([P1, ["gf"]]))]));
        assert_eq!(parse_created_project(&env).expect("parse").title, "gf");
    }

    #[test]
    fn test_should_build_measured_project_frames() {
        let id: ProjectId = P1.parse().expect("id");
        assert_eq!(
            create_project("t").payload,
            json!(["projects/*", [null, ["t"]], [null, 22]])
        );
        assert_eq!(get_project(&id).source_path, format!("/project/{P1}"));
        assert_eq!(
            delete_project(&id).payload,
            json!([format!("projects/{P1}")])
        );
    }
}
