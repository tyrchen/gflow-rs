//! `gf dev`: measurement tools.

use std::{fmt::Write as _, path::PathBuf, time::Instant};

use gflow_core::{
    GfError, Result,
    chrome::{Visibility, capture, find_chrome},
    flow::random_seed,
    writes::{WriteLog, WriteOutcome, WriteRecord, WriteSummary, summarize},
};
use gflow_wire::rpc::{self, ImageAspect, ImageModel, ImageRequest};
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
        DevCommand::Writes { hours, limit } => writes(ctx, hours, limit).await,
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
    project: Option<gflow_wire::ProjectId>,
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

async fn writes(ctx: &Context<'_>, hours: u16, limit: u16) -> Result<()> {
    let log = WriteLog::new(ctx.layout.writes_file());
    let now = WriteRecord::now();
    let records = log
        .since(now.saturating_sub(u64::from(hours) * 3600))
        .await?;
    let summary = summarize(&records, now);
    let start = records.len().saturating_sub(usize::from(limit));
    let shown = records.get(start..).unwrap_or_default();
    ctx.out.ok(
        &json!({ "file": log.path(), "hours": hours, "summary": summary, "writes": shown }),
        || render_writes(hours, &summary, shown, now),
    );
    Ok(())
}

fn render_writes(hours: u16, s: &WriteSummary, shown: &[WriteRecord], now: u64) -> String {
    let mut text = format!(
        "last {hours} h: {} attempt(s), {} accepted, {} refused as unusual activity\nlast hour: \
         {} attempt(s), {} refused; refusals in a row now: {}\n",
        s.attempts, s.accepted, s.refused, s.last_hour, s.refused_last_hour, s.refusal_streak,
    );
    if let Some(n) = s.accepted_before_first_refusal {
        let _ = writeln!(text, "first refusal came after {n} accepted attempt(s)");
    }
    if let Some(ago) = s.since_last_accepted_s {
        let _ = writeln!(text, "last accepted: {} ago", ago_text(ago));
    }
    if let (Some(ok), Some(bad)) = (s.mint_ms_accepted, s.mint_ms_refused) {
        let _ = writeln!(
            text,
            "median mint time: {ok} ms accepted, {bad} ms refused ({} refusal(s) on a reused page)",
            s.refused_on_reused_page
        );
    }
    if shown.is_empty() {
        text.push_str("no token-bearing writes recorded in this window");
        return text;
    }
    let _ = writeln!(
        text,
        "\n{:<9} {:<7} {:<17} {:<3} {:<13} {:>7} {:>7} {:>7} {:<5} {:>6}",
        "ago", "rpc", "action", "try", "outcome", "page ms", "warm ms", "mint ms", "page", "idle s"
    );
    for r in shown {
        let (page_ms, warm_ms, mint_ms, page, idle) = r.mint.map_or_else(
            || {
                (
                    "-".to_owned(),
                    "-".to_owned(),
                    "-".to_owned(),
                    "-",
                    "-".to_owned(),
                )
            },
            |m| {
                (
                    m.page_ms.to_string(),
                    m.warmup_ms.to_string(),
                    m.mint_ms.to_string(),
                    if m.fresh_page { "new" } else { "reuse" },
                    m.idle_s.map_or_else(|| "-".to_owned(), |s| s.to_string()),
                )
            },
        );
        let _ = writeln!(
            text,
            "{:<9} {:<7} {:<17} {:<3} {:<13} {page_ms:>7} {warm_ms:>7} {mint_ms:>7} {page:<5} \
             {idle:>6}",
            ago_text(now.saturating_sub(r.at)),
            r.rpcid,
            r.action,
            r.attempt,
            outcome_text(r.outcome),
        );
    }
    text.trim_end().to_owned()
}

const fn outcome_text(o: WriteOutcome) -> &'static str {
    match o {
        WriteOutcome::Accepted => "accepted",
        WriteOutcome::Refused => "refused",
        WriteOutcome::Rejected => "rejected",
        WriteOutcome::ContentPolicy => "policy",
        WriteOutcome::Indeterminate => "indeterminate",
        WriteOutcome::NotSent => "not sent",
        WriteOutcome::MintFailed => "mint failed",
    }
}

fn ago_text(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        _ => format!("{}h{:02}m", secs / 3600, secs % 3600 / 60),
    }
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
    project: Option<gflow_wire::ProjectId>,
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
