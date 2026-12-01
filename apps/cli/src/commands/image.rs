//! `gf image`, `gf upload`.

use std::path::{Path, PathBuf};

use gflow_core::{
    GfError, Result,
    chrome::Visibility,
    flow::{Flow, random_seed},
};
use gflow_wire::{
    MediaId, ProjectId,
    rpc::{ImageReference, ImageRequest},
};
use serde::Serialize;
use serde_json::json;

use super::{Context, resolve_project, with_flow};
use crate::{
    cli::{ImageCommand, ImageGenArgs, UploadArgs},
    output::Output,
};

pub async fn run(ctx: &Context<'_>, cmd: ImageCommand) -> Result<()> {
    match cmd {
        ImageCommand::Gen(args) => generate(ctx, args).await,
    }
}

pub async fn upload(ctx: &Context<'_>, args: UploadArgs) -> Result<()> {
    let out = ctx.out;
    let (project, media) = with_flow(ctx.flow().await?, async |flow| {
        let project = resolve_project(flow, args.project.project, out).await?;
        let media = flow.upload_image(&project, &args.file).await?;
        Ok((project, media))
    })
    .await?;
    out.ok(&json!({ "project": project, "mediaId": media }), || {
        media.to_string()
    });
    Ok(())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SavedImage {
    media_id: String,
    workflow_id: String,
    seed: i64,
    width: i64,
    height: i64,
    path: PathBuf,
}

async fn generate(ctx: &Context<'_>, args: ImageGenArgs) -> Result<()> {
    let out_dir = args
        .out
        .clone()
        .unwrap_or_else(|| ctx.config.output_dir.join("images"));
    let visibility = if args.headed {
        Visibility::Headed
    } else {
        Visibility::Headless
    };
    let out = ctx.out;
    let flow = ctx.flow().await?.with_visibility(visibility);
    let (project, saved) = with_flow(flow, async |flow| {
        let project = resolve_project(flow, args.project.project.clone(), out).await?;
        let references = references(flow, &project, &args.refs, out).await?;
        let request = ImageRequest {
            prompt: args.prompt.clone(),
            model: args.model,
            aspect: args.aspect,
            seeds: (0..args.count)
                .map(|_| random_seed())
                .collect::<Result<Vec<_>>>()?,
            references,
        };
        if !request.is_measured() && !args.allow_unmeasured {
            return Err(GfError::Unmeasured(format!(
                "{} with {} image(s) at {} and {} reference(s)",
                request.model,
                request.seeds.len(),
                request.aspect.as_str(),
                request.references.len()
            )));
        }
        out.note(&format!(
            "generating {} image(s) with {}…",
            request.seeds.len(),
            request.model
        ));
        let images = flow.generate_images(&project, &request).await?;
        let mut saved = Vec::with_capacity(images.len());
        for image in &images {
            let path = flow.save_image(image, &out_dir).await?;
            saved.push(SavedImage {
                media_id: image.media_id.clone(),
                workflow_id: image.workflow_id.clone(),
                seed: image.seed,
                width: image.dimensions.0,
                height: image.dimensions.1,
                path,
            });
        }
        Ok((project, saved))
    })
    .await?;
    out.ok(&json!({ "project": project, "images": saved }), || {
        saved
            .iter()
            .map(|s| {
                format!(
                    "{}  {}x{}  {}",
                    s.media_id,
                    s.width,
                    s.height,
                    s.path.display()
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    });
    Ok(())
}

/// Resolve `--ref` values: `MEDIA_ID=NAME` as given, anything else is a local file to upload.
async fn references(
    flow: &mut Flow,
    project: &ProjectId,
    refs: &[String],
    out: &Output,
) -> Result<Vec<ImageReference>> {
    let mut resolved = Vec::with_capacity(refs.len());
    for value in refs {
        if let Some((id, name)) = value.split_once('=')
            && let Ok(media_id) = id.parse::<MediaId>()
        {
            if name.trim().is_empty() || name.len() > 128 {
                return Err(GfError::Usage(format!(
                    "--ref {value}: the name after '=' must be 1-128 bytes"
                )));
            }
            resolved.push(ImageReference {
                media_id,
                display_name: name.trim().to_owned(),
            });
            continue;
        }
        let path = Path::new(value);
        let display_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("reference")
            .to_owned();
        out.note(&format!("uploading {}…", path.display()));
        let media_id = flow.upload_image(project, path).await?;
        resolved.push(ImageReference {
            media_id,
            display_name,
        });
    }
    Ok(resolved)
}
