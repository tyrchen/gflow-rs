//! `review.html`: one page to judge a film by eye — plates, every shot's keyframe candidates with
//! the numbers `gf film pick` takes, the clips, the cut with its QA and contact sheet. Rendered
//! with maud, which escapes every value.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use maud::{DOCTYPE, Markup, PreEscaped, html};
use tokio::fs;

use super::{
    compose::{Node, clip_prompt, keyframe_prompt, plate_nodes, plate_prompt},
    graph::Status,
    manifest::Shot,
    run::Director,
    state::{ClipStage, FilmState},
};
use crate::{GfError, Result, qa::QaReport};

/// The page's file name in the work directory.
pub const REVIEW_FILE: &str = "review.html";
/// Where the cut's QA report is kept for the page, relative to the work directory.
pub const CUT_QA_FILE: &str = "qa/cut.json";

const STYLE: &str = "
body{font:14px/1.45 -apple-system,system-ui,sans-serif;margin:24px;background:#111;color:#ddd}
h1,h2{font-weight:600}h2{margin-top:32px;border-bottom:1px solid #333;padding-bottom:4px}
.grid{display:flex;flex-wrap:wrap;gap:12px}
figure{margin:0;background:#1b1b1b;padding:8px;border-radius:6px;border:2px solid transparent}
figure.picked{border-color:#4caf50}
figure img,figure video{display:block;max-width:360px;max-height:260px}
figcaption{margin-top:6px;font-size:12px;color:#aaa}
code{background:#222;padding:1px 4px;border-radius:3px}
.status{font-size:12px;padding:1px 6px;border-radius:8px;background:#333}
.ok{color:#81c784}.bad{color:#e57373}
details{margin:6px 0;color:#999;max-width:900px}
table{border-collapse:collapse}td,th{padding:3px 10px;border-bottom:1px solid \
                     #2a2a2a;text-align:left}
.sheet{max-width:100%}
";

/// Write the review page for the film's current state.
///
/// # Errors
///
/// I/O errors.
pub async fn write(director: &Director<'_>) -> Result<PathBuf> {
    let qa_file = director.dir().join(CUT_QA_FILE);
    let qa: Option<QaReport> = match fs::read(&qa_file).await {
        Ok(bytes) => serde_json::from_slice(&bytes).ok(),
        Err(_) => None,
    };
    let page = render(director, qa.as_ref());
    let path = director.dir().join(REVIEW_FILE);
    fs::write(&path, page.into_string())
        .await
        .map_err(GfError::io(format!("writing {}", path.display())))?;
    Ok(path)
}

/// A path relative to the work directory, as a link.
fn href(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn render(director: &Director<'_>, qa: Option<&QaReport>) -> Markup {
    let film = director.film();
    let state = director.state();
    let statuses: BTreeMap<String, Status> = director
        .status()
        .into_iter()
        .map(|s| (s.node, s.status))
        .collect();
    let project = state
        .project
        .as_ref()
        .map_or_else(|| "(not created yet)".into(), ToString::to_string);
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                title { (film.title) " — gf film review" }
                style { (PreEscaped(STYLE)) }
            }
            body {
                h1 { (film.title) }
                p {
                    "Project " code { (project) }
                    " · " (film.shots.len()) " shots · " (film.aspect.as_str())
                }
                (plates(director, &statuses))
                @for shot in &film.shots {
                    (shot_section(director, shot, &statuses))
                }
                (cut_section(state, qa))
            }
        }
    }
}

fn badge(statuses: &BTreeMap<String, Status>, node: &str) -> Markup {
    html! {
        @if let Some(status) = statuses.get(node) {
            span.status { (status) }
        }
    }
}

fn plates(director: &Director<'_>, statuses: &BTreeMap<String, Status>) -> Markup {
    let film = director.film();
    html! {
        h2 { "Plates" }
        div.grid {
            @for node in plate_nodes(film) {
                @let name = node.to_string();
                figure {
                    @if let Some(plate) = director.state().plates.get(&name) {
                        img src=(href(&plate.path)) alt=(name) loading="lazy";
                    }
                    figcaption {
                        code { (name) } " " (badge(statuses, &name))
                        @if let Some(prompt) = plate_prompt(film, &node) {
                            details { summary { "prompt" } (prompt) }
                        }
                    }
                }
            }
        }
    }
}

fn shot_section(
    director: &Director<'_>,
    shot: &Shot,
    statuses: &BTreeMap<String, Status>,
) -> Markup {
    let film = director.film();
    let state = director.state();
    let key = Node::Key(shot.id.clone()).to_string();
    let clip = Node::Clip(shot.id.clone()).to_string();
    html! {
        h2 { "Shot " (shot.id) " " (badge(statuses, &key)) " " (badge(statuses, &clip)) }
        p { (shot.action) }
        details { summary { "keyframe prompt" } (keyframe_prompt(film, shot)) }
        details { summary { "clip prompt · " (shot.spec.wire_key()) } (clip_prompt(film, shot)) }
        div.grid {
            @if let Some(keys) = state.keys.get(shot.id.as_str()) {
                @for (i, candidate) in keys.candidates.iter().enumerate() {
                    @let n = i + 1;
                    @let picked = keys.picked.map(usize::from) == Some(n);
                    figure.picked[picked] {
                        img src=(href(&candidate.path)) alt={ (shot.id) " candidate " (n) } loading="lazy";
                        figcaption {
                            @if picked { "✓ picked · " }
                            code { "gf film pick " (shot.id) " " (n) }
                        }
                    }
                }
            }
            @if let Some(entry) = state.clips.get(shot.id.as_str()) {
                (clip_figure(&entry.stage, &clip))
            }
        }
    }
}

fn clip_figure(stage: &ClipStage, clip: &str) -> Markup {
    html! {
        @match stage {
            ClipStage::Done { path, upscaled, credits, charged, .. } => {
                figure {
                    video src=(href(upscaled.as_ref().unwrap_or(path))) controls preload="metadata" {}
                    figcaption {
                        "clip · " (credits) " credits quoted"
                        @if let Some(c) = charged { " · charged " (c) }
                    }
                }
            }
            ClipStage::Submitted { job, .. } => {
                figure { figcaption { "rendering · record " code { (job.record_id) } } }
            }
            ClipStage::Failed { message, .. } => {
                figure { figcaption.bad { "Flow failed the clip: " (message) } }
            }
            ClipStage::Sending | ClipStage::Indeterminate { .. } => {
                figure { figcaption.bad { "submit outcome unknown: check the project before --redo " (clip) } }
            }
        }
    }
}

fn cut_section(state: &FilmState, qa: Option<&QaReport>) -> Markup {
    html! {
        @if let Some(cut) = &state.cut {
            h2 { "Cut" }
            video src=(href(&cut.path)) controls preload="metadata" style="max-width:100%" {}
            @if let Some(qa) = qa {
                h2 { "QA " span class=(if qa.pass { "ok" } else { "bad" }) { (if qa.pass { "pass" } else { "check" }) } }
                table {
                    tr { th { "check" } th { "value" } th { "expect" } }
                    @for check in &qa.checks {
                        tr {
                            td class=(if check.pass { "ok" } else { "bad" }) { (check.name) }
                            td { (check.value) }
                            td { (check.expect) }
                        }
                    }
                }
                p { "Read the contact sheet left to right, one frame a second: scale drift, objects from nowhere, identity swaps, wardrobe changes, axis jumps. No metric catches these." }
                @if let Some(name) = qa.contact_sheet.file_name() {
                    img.sheet src={ "qa/" (name.to_string_lossy()) } alt="contact sheet";
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::film::manifest::tests::{SAMPLE, film_from};

    #[tokio::test]
    async fn test_should_escape_manifest_text() {
        let film = film_from(&SAMPLE.replace(
            "Chen leans over the bench",
            "<script>alert(1)</script> leans",
        ));
        let director = Director::open_read(&film).await.expect("open");
        let page = render(&director, None).into_string();
        assert!(!page.contains("<script>alert"), "unescaped");
        assert!(page.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(page.contains("Shot s02"));
    }
}
