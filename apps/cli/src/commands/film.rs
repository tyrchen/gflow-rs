//! `gf film`, `gf qa`.

use std::{
    collections::{BTreeMap, HashSet},
    fmt::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

use gflow_core::{
    GfError, Result,
    chrome::Visibility,
    film::{
        compose::{Finding, Severity, lint},
        graph::Status,
        manifest::{Film, TEMPLATE},
        review,
        run::{Director, RunOptions, RunReport},
    },
    mediakit::MediaKit,
    qa::{QaReport, qa as check},
};
use serde_json::json;
use tokio::{fs, io::AsyncWriteExt};

use super::{Context, Exit, with_flow};
use crate::{
    cli::{FilmCommand, FilmRunArgs},
    output::{Output, table},
};

pub async fn run(ctx: &Context<'_>, cmd: FilmCommand) -> Result<(), Exit> {
    match cmd {
        FilmCommand::Init { file, force } => Ok(init(ctx.out, &file, force).await?),
        FilmCommand::Lint {
            film,
            allow_unmeasured,
        } => lint_command(ctx.out, &film.manifest, allow_unmeasured).await,
        FilmCommand::Plan { film, prompts } => Ok(plan(ctx, &film.manifest, prompts).await?),
        FilmCommand::Run(args) => run_film(ctx, args).await,
        FilmCommand::Pick { shot, n, film } => {
            let film = Film::load(&film.manifest).await?;
            let mut director = Director::open(&film).await?;
            let outcome = director.pick(&shot, n).await?;
            let review = review::write(&director).await?;
            ctx.out.ok(
                &json!({ "shot": shot, "picked": n, "invalidatesClip": outcome.invalidates_clip,
                         "review": review }),
                || {
                    let mut text = format!("key:{shot}: candidate {n} picked");
                    if outcome.invalidates_clip {
                        let _ = write!(
                            text,
                            "\nnote: clip:{shot} was made from the previous pick; the next \
                             --through clips --yes run makes it again (and spends its credits)"
                        );
                    }
                    text
                },
            );
            Ok(())
        }
        FilmCommand::Cut { film, force } => {
            let film = Film::load(&film.manifest).await?;
            let kit = MediaKit::locate(&ctx.config).await?;
            let mut director = Director::open(&film).await?;
            let out = ctx.out;
            let cut = director.cut(&kit, force, &|line| out.note(line)).await?;
            ctx.out.ok(&cut, || {
                format!("{}\n\n{}", cut.path.display(), qa_text(&cut.qa))
            });
            Ok(())
        }
        FilmCommand::Status { film } => {
            let film = Film::load(&film.manifest).await?;
            let director = Director::open_read(&film).await?;
            let status = director.status();
            ctx.out.ok(
                &json!({ "project": director.state().project, "nodes": status,
                         "workDir": director.dir() }),
                || {
                    let rows: Vec<Vec<String>> = status
                        .iter()
                        .map(|s| vec![s.node.clone(), s.status.to_string()])
                        .collect();
                    format!(
                        "{}\n\nwork directory: {}",
                        table(&["node", "status"], &rows),
                        director.dir().display()
                    )
                },
            );
            Ok(())
        }
    }
}

async fn init(out: &Output, file: &Path, force: bool) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true);
    if force {
        options.create(true).truncate(true);
    } else {
        options.create_new(true);
    }
    let mut handle = match options.open(file).await {
        Ok(handle) => handle,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(GfError::Usage(format!(
                "{} exists (--force replaces it)",
                file.display()
            )));
        }
        Err(e) => return Err(GfError::io(format!("writing {}", file.display()))(e)),
    };
    handle
        .write_all(TEMPLATE.as_bytes())
        .await
        .map_err(GfError::io(format!("writing {}", file.display())))?;
    let arg = if file == Path::new("film.yaml") {
        String::new()
    } else {
        format!(" {}", file.display())
    };
    out.ok(&json!({ "manifest": file }), || {
        format!(
            "wrote {}; next: gf film lint{arg} && gf film plan{arg}",
            file.display()
        )
    });
    Ok(())
}

async fn lint_command(out: &Output, manifest: &Path, allow_unmeasured: bool) -> Result<(), Exit> {
    let film = Film::load(manifest).await?;
    let findings = lint(&film, allow_unmeasured);
    if let Some(error) = lint_error(&findings) {
        out.fail_with(&error, "findings", &findings, || findings_table(&findings));
        return Err(Exit::Reported(error));
    }
    out.ok(&json!({ "findings": findings }), || {
        if findings.is_empty() {
            "no findings".into()
        } else {
            findings_table(&findings)
        }
    });
    Ok(())
}

/// The usage error for a manifest with lint errors.
fn lint_error(findings: &[Finding]) -> Option<GfError> {
    let errors: Vec<String> = findings
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .map(|f| format!("{}: {}", f.at, f.message))
        .collect();
    (!errors.is_empty()).then(|| {
        GfError::Usage(format!(
            "the manifest has {} error(s):\n  {}",
            errors.len(),
            errors.join("\n  ")
        ))
    })
}

fn findings_table(findings: &[Finding]) -> String {
    let rows: Vec<Vec<String>> = findings
        .iter()
        .map(|f| {
            vec![
                match f.severity {
                    Severity::Error => "error".into(),
                    Severity::Warning => "warning".into(),
                },
                f.at.clone(),
                f.message.clone(),
            ]
        })
        .collect();
    table(&["", "where", "finding"], &rows)
}

async fn plan(ctx: &Context<'_>, manifest: &Path, prompts: bool) -> Result<()> {
    let film = Film::load(manifest).await?;
    let findings = lint(&film, false);
    let director = Director::open_read(&film).await?;
    let prices: BTreeMap<String, u64> =
        with_flow(ctx.flow().await?, async |flow| director.prices(flow).await).await?;
    let items = director.plan(&prices);
    let to_make = |s: Status| {
        matches!(
            s,
            Status::Missing | Status::Stale | Status::Blocked | Status::Unpicked
        )
    };
    let images: u32 = items
        .iter()
        .filter(|i| {
            i.wire_key.is_none()
                && matches!(i.status, Status::Missing | Status::Stale | Status::Blocked)
        })
        .map(|i| u32::from(i.images))
        .sum();
    let pending: u64 = items
        .iter()
        .filter(|i| to_make(i.status) && i.wire_key.is_some())
        .filter_map(|i| i.credits)
        .sum();
    let total: u64 = items.iter().filter_map(|i| i.credits).sum();
    ctx.out.ok(
        &json!({ "nodes": items, "findings": findings, "imagesToMake": images,
                 "creditsToSpend": pending, "creditsForAllClips": total }),
        || {
            let rows: Vec<Vec<String>> = items
                .iter()
                .map(|i| {
                    vec![
                        i.node.clone(),
                        i.status.to_string(),
                        if i.images > 0 {
                            i.images.to_string()
                        } else {
                            String::new()
                        },
                        i.wire_key.clone().unwrap_or_default(),
                        i.credits.map_or_else(String::new, |c| c.to_string()),
                    ]
                })
                .collect();
            let mut text = table(&["node", "status", "images", "wire key", "credits"], &rows);
            if prompts {
                for i in &items {
                    if let Some(p) = &i.prompt {
                        let _ = write!(text, "\n\n{}:\n  {p}", i.node);
                    }
                }
            }
            let _ = write!(
                text,
                "\n\nto make: {images} image(s) (daily quota), {pending} credits of clips \
                 ({total} for every clip)"
            );
            if !findings.is_empty() {
                text.push_str("\n\n");
                text.push_str(&findings_table(&findings));
            }
            text
        },
    );
    Ok(())
}

async fn run_film(ctx: &Context<'_>, args: FilmRunArgs) -> Result<(), Exit> {
    let out = ctx.out;
    let film = Film::load(&args.film.manifest).await?;
    let findings = lint(&film, args.allow_unmeasured);
    if let Some(error) = lint_error(&findings) {
        out.fail_with(&error, "findings", &findings, || findings_table(&findings));
        return Err(Exit::Reported(error));
    }
    let mut director = Director::open(&film).await?;
    // A warning about a node already made from its current inputs has been answered by the
    // node itself (a two-face keyframe that went through); repeating it every run is noise.
    let made: HashSet<String> = director
        .status()
        .into_iter()
        .filter(|s| s.status.is_made())
        .map(|s| s.node)
        .collect();
    for warning in findings.iter().filter(|f| !made.contains(&f.at)) {
        out.note(&format!("warning: {}: {}", warning.at, warning.message));
    }
    let opts = RunOptions {
        through: args.through,
        yes: args.yes,
        max_credits: args.max_credits.unwrap_or(ctx.config.max_credits),
        auto_pick: args.auto_pick,
        allow_unmeasured: args.allow_unmeasured,
        timeout: args
            .timeout
            .map_or_else(|| ctx.config.video_timeout(), Duration::from_secs),
        shots: args.shots,
        redo: args.redo,
    };
    let visibility = if args.headed {
        Visibility::Headed
    } else {
        Visibility::Headless
    };
    let flow = ctx.flow().await?.with_visibility(visibility);
    let (report, outcome) = with_flow(flow, async |flow| {
        Ok(director.run(flow, &opts, &|line| out.note(line)).await)
    })
    .await?;
    match outcome {
        Ok(()) => {
            out.ok(&report, || report_text(&report));
            Ok(())
        }
        Err(error) => {
            out.fail_with(&error, "report", &report, || spent_text(&report));
            Err(Exit::Reported(error))
        }
    }
}

/// What a run spent, for the lines before an error.
fn spent_text(report: &RunReport) -> String {
    if report.submitted.is_empty() && report.charged == 0 {
        return String::new();
    }
    let quoted: u64 = report.submitted.iter().map(|q| q.credits).sum();
    format!(
        "note: this run submitted {} clip(s) ({quoted} credits quoted) and collected clips \
         costing {} credits; gf film status shows where each stands",
        report.submitted.len(),
        report.charged
    )
}

fn report_text(report: &RunReport) -> String {
    let mut text = format!(
        "stopped {}\nreview: {}",
        report.stopped,
        report.review.display()
    );
    if !report.submitted.is_empty() || report.charged != 0 {
        let quoted: u64 = report.submitted.iter().map(|q| q.credits).sum();
        let _ = write!(
            text,
            "\nclips submitted: {} ({quoted} credits quoted); clips collected cost {} credits",
            report.submitted.len(),
            report.charged
        );
    }
    if let Some(cut) = &report.cut {
        let _ = write!(
            text,
            "\ncut: {}\n\n{}",
            cut.path.display(),
            qa_text(&cut.qa)
        );
    }
    text
}

pub async fn qa(ctx: &Context<'_>, path: &Path, out: Option<PathBuf>) -> Result<()> {
    let kit = MediaKit::locate(&ctx.config).await?;
    let dir = out.unwrap_or_else(|| ctx.config.output_dir.join("qa"));
    let report = check(&kit, path, &dir).await?;
    ctx.out.ok(&report, || qa_text(&report));
    Ok(())
}

fn qa_text(report: &QaReport) -> String {
    let rows: Vec<Vec<String>> = report
        .checks
        .iter()
        .map(|c| {
            vec![
                if c.pass { "ok".into() } else { "CHECK".into() },
                c.name.clone(),
                c.value.clone(),
                c.expect.clone(),
            ]
        })
        .collect();
    format!(
        "{}\ncontact sheet: {} (review it by eye: scale drift, objects from nowhere, identity \
         swaps, wardrobe changes, axis jumps)",
        table(&["", "check", "value", "expect"], &rows),
        report.contact_sheet.display()
    )
}
