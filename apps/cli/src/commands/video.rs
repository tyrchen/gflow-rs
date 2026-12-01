//! `gf video`.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use gflow_core::{GfError, Result, chrome::Visibility, flow::Flow, video::VideoSpec};
use gflow_wire::{
    CropBox, MediaId, ProjectId,
    rpc::{PollState, VideoAspect, VideoStart},
};
use serde_json::json;

use super::{Context, resolve_project, with_flow};
use crate::{
    cli::{RecordArgs, VideoCommand, VideoGenArgs},
    output::Output,
};

pub async fn run(ctx: &Context<'_>, cmd: VideoCommand) -> Result<()> {
    match cmd {
        VideoCommand::Gen(args) => generate(ctx, args).await,
        VideoCommand::Status(record) => status(ctx, record).await,
        VideoCommand::Wait { record, timeout } => wait(ctx, record, timeout).await,
        VideoCommand::Download { record, out } => download(ctx, record, out).await,
        VideoCommand::Upscale {
            workflow,
            aspect,
            out,
            headed,
            project,
        } => {
            let dir = out.unwrap_or_else(|| ctx.config.output_dir.join("videos"));
            let timeout = ctx.config.video_timeout();
            let printer = ctx.out;
            let flow = ctx.flow().await?.with_visibility(visibility(headed));
            let (project, record_id, path) = with_flow(flow, async |flow| {
                let project = resolve_project(flow, project.project, printer).await?;
                printer.note("requesting the 1080p export (0 credits)…");
                let job = flow.upscale_1080p(&project, &workflow, aspect).await?;
                flow.finish_video(&job, timeout).await?;
                let path = flow.download_video(&project, &job.record_id, &dir).await?;
                Ok((project, job.record_id, path))
            })
            .await?;
            ctx.out.ok(
                &json!({ "project": project, "recordId": record_id, "path": path }),
                || path.display().to_string(),
            );
            Ok(())
        }
    }
}

const fn visibility(headed: bool) -> Visibility {
    if headed {
        Visibility::Headed
    } else {
        Visibility::Headless
    }
}

async fn generate(ctx: &Context<'_>, args: VideoGenArgs) -> Result<()> {
    let spec = VideoSpec {
        model: args.model,
        aspect: args.aspect,
        duration_s: args.duration,
        resolution: args.resolution,
        image_to_video: args.frame.is_some(),
    };
    spec.validate()?;
    if !spec.is_measured() && !args.allow_unmeasured && !args.dry_run {
        return Err(GfError::Unmeasured(format!(
            "{} ({})",
            spec.wire_key(),
            if spec.image_to_video {
                "image-to-video"
            } else {
                "text-to-video"
            }
        )));
    }
    let max_credits = args.max_credits.unwrap_or(ctx.config.max_credits);
    let timeout = args
        .timeout
        .map_or_else(|| ctx.config.video_timeout(), Duration::from_secs);
    let dir = args
        .out
        .clone()
        .unwrap_or_else(|| ctx.config.output_dir.join("videos"));
    let out = ctx.out;
    let flow = ctx.flow().await?.with_visibility(visibility(args.headed));
    with_flow(flow, async |flow| {
        if args.dry_run {
            let (quote, credits) = flow.quote_video(&spec).await?;
            out.ok(&json!({ "quote": quote, "balance": credits.balance, "measured": spec.is_measured() }), || {
                format!("{} would cost {} credits (tier {}); balance {}", quote.wire_key, quote.credits, quote.tier, credits.balance)
            });
            return Ok(());
        }
        let project = resolve_project(flow, args.project.project.clone(), out).await?;
        let start = match &args.frame {
            Some(frame) => Some(start_frame(flow, &project, frame, spec.aspect, *out).await?),
            None => None,
        };
        let job = flow.submit_video(&project, &args.prompt, &spec, start, max_credits).await?;
        out.note(&format!("accepted: {} ({} credits), record {}", job.quote.wire_key, job.quote.credits, job.record_id));
        if args.no_wait {
            return Err(GfError::StillRunning { record_id: job.record_id, project: project.to_string() });
        }
        out.note("rendering…");
        let settled = flow.finish_video(&job, timeout).await?;
        let path = flow.download_video(&project, &job.record_id, &dir).await?;
        out.ok(
            &json!({ "project": project, "recordId": job.record_id, "mediaId": job.media_id, "quote": job.quote,
                     "charged": settled.charged, "balance": settled.balance_after, "path": path }),
            || format!("{}  ({} credits, balance {})", path.display(), settled.charged, settled.balance_after),
        );
        Ok(())
    })
    .await
}

/// A local file is uploaded and cropped to the video aspect; a media id is used whole.
async fn start_frame(
    flow: &mut Flow,
    project: &ProjectId,
    frame: &str,
    aspect: VideoAspect,
    out: Output,
) -> Result<VideoStart> {
    if let Ok(media_id) = frame.parse::<MediaId>() {
        return Ok(VideoStart {
            media_id,
            crop: CropBox([0.0, 0.0, 1.0, 1.0]),
        });
    }
    out.note(&format!("uploading the start frame {frame}…"));
    flow.upload_frame(project, Path::new(frame), aspect).await
}

async fn status(ctx: &Context<'_>, args: RecordArgs) -> Result<()> {
    let out = ctx.out;
    let (project, state) = with_flow(ctx.flow().await?, async |flow| {
        let project = resolve_project(flow, args.project.project, out).await?;
        let state = flow.poll_video(&project, &args.record).await?;
        Ok((project, state))
    })
    .await?;
    let (label, record, meaning) = match &state {
        PollState::Missing => ("missing", None, "not in this project"),
        PollState::Pending => ("pending", None, "accepted; Flow holds no media for it yet"),
        PollState::Running(r) => ("running", Some(r), "rendering"),
        PollState::Done(r) => ("done", Some(r), "finished"),
        PollState::Failed(r) => ("failed", Some(r), "Flow failed it"),
        _ => ("unknown", None, "an unknown state"),
    };
    ctx.out.ok(
        &json!({ "project": project, "recordId": args.record, "state": label, "record": record }),
        || format!("{}: {label} ({meaning})", args.record),
    );
    Ok(())
}

async fn wait(ctx: &Context<'_>, args: RecordArgs, timeout: Option<u64>) -> Result<()> {
    let timeout = timeout.map_or_else(|| ctx.config.video_timeout(), Duration::from_secs);
    let out = ctx.out;
    let (project, record) = with_flow(ctx.flow().await?, async |flow| {
        let project = resolve_project(flow, args.project.project, out).await?;
        let record = flow.finish_record(&project, &args.record, timeout).await?;
        Ok((project, record))
    })
    .await?;
    ctx.out.ok(
        &json!({ "project": project, "recordId": args.record, "record": record }),
        || format!("{}: done", args.record),
    );
    Ok(())
}

async fn download(ctx: &Context<'_>, args: RecordArgs, out_dir: Option<PathBuf>) -> Result<()> {
    let dir = out_dir.unwrap_or_else(|| ctx.config.output_dir.join("videos"));
    let out = ctx.out;
    let (project, path) = with_flow(ctx.flow().await?, async |flow| {
        let project = resolve_project(flow, args.project.project, out).await?;
        let path = flow.download_video(&project, &args.record, &dir).await?;
        Ok((project, path))
    })
    .await?;
    ctx.out.ok(
        &json!({ "project": project, "recordId": args.record, "path": path }),
        || path.display().to_string(),
    );
    Ok(())
}
