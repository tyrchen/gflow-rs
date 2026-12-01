//! `gf project`.

use gflow_core::{GfError, Result};
use serde_json::json;

use super::{Context, with_flow};
use crate::{cli::ProjectCommand, output::table};

pub async fn run(ctx: &Context<'_>, cmd: ProjectCommand) -> Result<()> {
    if let ProjectCommand::Rm { id, yes: false } = &cmd {
        return Err(GfError::Usage(format!(
            "this deletes project {id} and its media; pass --yes to confirm"
        )));
    }
    let flow = ctx.flow().await?;
    match cmd {
        ProjectCommand::List => {
            let projects = with_flow(flow, async |flow| flow.list_projects().await).await?;
            let rows: Vec<Vec<String>> = projects
                .iter()
                .map(|p| vec![p.id.to_string(), p.title.clone()])
                .collect();
            ctx.out.ok(&json!({ "projects": projects }), || {
                table(&["ID", "TITLE"], &rows)
            });
        }
        ProjectCommand::Create { title } => {
            let project = with_flow(flow, async |flow| flow.create_project(&title).await).await?;
            ctx.out
                .ok(&project, || format!("{}  {}", project.id, project.title));
        }
        ProjectCommand::Rename { id, title } => {
            with_flow(flow, async |flow| flow.rename_project(&id, &title).await).await?;
            ctx.out.ok(&json!({ "id": id, "title": title }), || {
                format!("renamed {id} to {title:?}")
            });
        }
        ProjectCommand::Rm { id, .. } => {
            with_flow(flow, async |flow| flow.delete_project(&id).await).await?;
            ctx.out
                .ok(&json!({ "deleted": id }), || format!("deleted {id}"));
        }
    }
    Ok(())
}
