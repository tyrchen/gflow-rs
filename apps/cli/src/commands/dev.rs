//! `gf dev`: measurement tools.

use std::{path::PathBuf, time::Instant};

use flow_wire::rpc::{self, ImageAspect, ImageModel, ImageRequest};
use gf_core::{
    GfError, Result,
    chrome::{Visibility, capture, find_chrome},
    flow::random_seed,
};
use serde::Serialize;
use serde_json::json;

use super::{Context, resolve_project, with_flow};
use crate::cli::{DevCommand, RawRead};

const PROBE_PROMPT: &str =
    "a small white ceramic cup on a wooden table, soft morning daylight, plain background";

pub async fn run(ctx: &Context<'_>, cmd: DevCommand) -> Result<()> {
    match cmd {
        DevCommand::Capture { out } => {
            let profile = ctx.profile().await?;
            let chrome = find_chrome(ctx.config.chrome_path.as_deref()).await?;
            ctx.out.note(&format!(
                "Recording Flow's batchexecute traffic to {}. Use Flow in the window, then quit \
                 Chrome.",
                out.display()
            ));
            let written = capture::run(
                &chrome,
                &profile.chrome_dir(),
                ctx.config.proxy.as_deref(),
                &out,
            )
            .await?;
            ctx.out.ok(&json!({ "file": out, "records": written }), || {
                format!("{written} records written to {}", out.display())
            });
            Ok(())
        }
        DevCommand::Read { what, out, project } => read(ctx, what, out, project.project).await,
        DevCommand::MintProbe {
            runs,
            headed,
            project,
        } => mint_probe(ctx, runs, headed, project.project).await,
    }
}

async fn read(
    ctx: &Context<'_>,
    what: RawRead,
    out: Option<PathBuf>,
    project: Option<flow_wire::ProjectId>,
) -> Result<()> {
    let printer = ctx.out;
    let raw = with_flow(ctx.flow().await?, async |flow| {
        let call = match what {
            RawRead::Credits => rpc::credits(),
            RawRead::Catalog => rpc::model_catalog(),
            RawRead::Projects => rpc::list_projects(),
            RawRead::Contents => {
                rpc::project_contents(&resolve_project(flow, project, printer).await?)
            }
        };
        flow.read_raw(&call).await
    })
    .await?;
    let text =
        serde_json::to_string_pretty(&raw).map_err(|e| GfError::Usage(format!("encoding: {e}")))?;
    match out {
        Some(path) => {
            tokio::fs::write(&path, text)
                .await
                .map_err(GfError::io(format!("writing {}", path.display())))?;
            printer.ok(&json!({ "file": path }), || {
                format!("saved to {}", path.display())
            });
        }
        None => printer.ok(&json!({ "payload": raw }), || text),
    }
    Ok(())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProbeRun {
    run: u8,
    accepted: bool,
    seconds: f64,
    error: Option<String>,
}

async fn mint_probe(
    ctx: &Context<'_>,
    runs: u8,
    headed: bool,
    project: Option<flow_wire::ProjectId>,
) -> Result<()> {
    let visibility = if headed {
        Visibility::Headed
    } else {
        Visibility::Headless
    };
    let out = ctx.out;
    let flow = ctx.flow().await?.with_visibility(visibility);
    let (results, refused) = with_flow(flow, async |flow| {
        let project = resolve_project(flow, project, out).await?;
        let mut results = Vec::with_capacity(usize::from(runs));
        for run in 1..=runs {
            let request = ImageRequest {
                prompt: PROBE_PROMPT.into(),
                model: ImageModel::Nano2,
                aspect: ImageAspect::Portrait,
                seeds: vec![random_seed()?],
                references: Vec::new(),
            };
            let started = Instant::now();
            let outcome = flow.generate_images(&project, &request).await;
            let seconds = started.elapsed().as_secs_f64();
            out.note(&format!(
                "run {run}/{runs}: {} in {seconds:.1} s",
                if outcome.is_ok() {
                    "accepted"
                } else {
                    "failed"
                }
            ));
            let stop = matches!(
                outcome,
                Err(GfError::Indeterminate { .. } | GfError::SignedOut { .. })
            );
            results.push(ProbeRun {
                run,
                accepted: outcome.is_ok(),
                seconds,
                error: outcome.err().map(|e| e.to_string()),
            });
            if stop {
                break;
            }
        }
        Ok((results, flow.stats().refused))
    })
    .await?;
    let accepted = results.iter().filter(|r| r.accepted).count();
    let mode = if headed { "headed" } else { "headless" };
    ctx.out.ok(&json!({ "mode": mode, "runs": results, "accepted": accepted, "refusedNotBilled": refused }), || {
        format!("{mode}: {accepted}/{} accepted, {refused} unusual-activity refusal(s) (not billed)", results.len())
    });
    Ok(())
}
