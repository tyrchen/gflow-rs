//! Deterministic prompt assembly and the manifest lint.
//!
//! Every prompt gf sends for a film is assembled here, in the order the Python project's live
//! production work settled on: style → setting and geometry → cast (wardrobe verbatim) → props →
//! action → camera → dialogue → avoid → frame lock. The same inputs always give the same prompt,
//! so a prompt's hash says whether a node must be redone.

use std::{fmt, str::FromStr};

use gflow_wire::rpc::{ImageModel, MEASURED_NANO2_REFERENCES, VideoAspect};
use serde::Serialize;

use super::manifest::{Film, Id, PlateSource, SetRef, Shot};

/// The image model every film image uses.
pub const FILM_IMAGE_MODEL: ImageModel = ImageModel::Nano2;
/// Assembled prompts longer than this have been answered with HTTP 400.
pub const MAX_PROMPT_CHARS: usize = 1400;
/// References per image request measured on the live service.
pub const MEASURED_REFERENCES: usize = MEASURED_NANO2_REFERENCES;
/// Spoken words per second a clip delivers without rushing (calibrated on 25 clips).
const MAX_WORDS_PER_SECOND: f32 = 2.5;
/// Images per day above which Flow's unusual-activity refusals become likely.
pub const DAILY_IMAGE_WARNING: usize = 90;

/// Words that draw sprocket borders, film-stock looks or letterbox bars.
const FILM_FORMAT_WORDS: &[&str] = &[
    "35mm",
    "16mm",
    "super 8",
    "imax",
    "film grain",
    "cinematic",
    "anamorphic",
    "vhs",
    "letterbox",
];
/// Age words: minors are refused outright, and age phrasing has failed runs of generations.
const AGE_WORDS: &[&str] = &[
    "young",
    "teen",
    "teens",
    "teenage",
    "teenager",
    "child",
    "children",
    "kid",
    "kids",
    "boy",
    "girl",
    "minor",
    "schoolboy",
    "schoolgirl",
    "baby",
    "toddler",
    "years old",
    "year-old",
    "elderly",
    "middle-aged",
    "old man",
    "old woman",
    "twenties",
    "thirties",
    "forties",
    "fifties",
    "sixties",
    "seventies",
    "eighties",
];
/// Things that carry lettering, which Flow invents and misspells.
const TEXT_BEARING_WORDS: &[&str] = &[
    "logo",
    "poster",
    "banner",
    "newspaper",
    "billboard",
    "t-shirt",
    "signage",
    "neon sign",
    "headline",
];
/// "Vanish" verbs make duplicates, not disappearances.
const VANISH_WORDS: &[&str] = &["disappears", "disappear", "vanishes", "vanish"];
/// A character sheet without one of these gets a gender chosen for it.
const GENDER_WORDS: &[&str] = &[
    "man",
    "woman",
    "male",
    "female",
    "he",
    "she",
    "gentleman",
    "lady",
];
/// A prop sheet without a scale anchor comes back giant.
const SCALE_WORDS: &[&str] = &["hand", "hands", "scale", "bench", "table", "desk", "palm"];

/// A node of the film's build graph.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Node {
    /// A character plate.
    Cast(Id),
    /// A set's anchor plate.
    Set(Id),
    /// A set's angle plate, made from its anchor.
    Angle(Id, Id),
    /// A prop plate.
    Prop(Id),
    /// A shot's keyframe candidates.
    Key(Id),
    /// A shot's clip.
    Clip(Id),
}

impl Node {
    /// The plate a shot's set reference names.
    #[must_use]
    pub fn of_set(set: &SetRef) -> Self {
        match &set.angle {
            Some(angle) => Self::Angle(set.set.clone(), angle.clone()),
            None => Self::Set(set.set.clone()),
        }
    }

    /// Whether this node is a plate.
    #[must_use]
    pub const fn is_plate(&self) -> bool {
        matches!(
            self,
            Self::Cast(_) | Self::Set(_) | Self::Angle(..) | Self::Prop(_)
        )
    }

    /// The name a plate goes by as an image reference (and in prompts).
    #[must_use]
    pub fn reference_name(&self) -> String {
        match self {
            // '.' never occurs in an id, so an angle's name cannot collide with another id.
            Self::Angle(set, angle) => format!("{set}.{angle}"),
            Self::Cast(id) | Self::Set(id) | Self::Prop(id) | Self::Key(id) | Self::Clip(id) => {
                id.to_string()
            }
        }
    }
}

impl fmt::Display for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cast(id) => write!(f, "cast:{id}"),
            Self::Set(id) => write!(f, "set:{id}"),
            Self::Angle(set, angle) => write!(f, "angle:{set}/{angle}"),
            Self::Prop(id) => write!(f, "prop:{id}"),
            Self::Key(id) => write!(f, "key:{id}"),
            Self::Clip(id) => write!(f, "clip:{id}"),
        }
    }
}

impl FromStr for Node {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || {
            format!(
                "{s:?} is not a node (cast:ID, set:ID, angle:SET/ANGLE, prop:ID, key:SHOT, \
                 clip:SHOT)"
            )
        };
        let (kind, rest) = s.split_once(':').ok_or_else(bad)?;
        let id = |v: &str| Id::new(v).map_err(|e| e.to_string());
        match kind {
            "cast" => Ok(Self::Cast(id(rest)?)),
            "set" => Ok(Self::Set(id(rest)?)),
            "prop" => Ok(Self::Prop(id(rest)?)),
            "key" => Ok(Self::Key(id(rest)?)),
            "clip" => Ok(Self::Clip(id(rest)?)),
            "angle" => {
                let (set, angle) = rest.split_once('/').ok_or_else(bad)?;
                Ok(Self::Angle(id(set)?, id(angle)?))
            }
            _ => Err(bad()),
        }
    }
}

/// The frame-lock sentence for an aspect ratio.
#[must_use]
pub fn frame_lock(aspect: VideoAspect) -> String {
    format!(
        "full-frame {} image filling the entire frame edge to edge, no bars",
        aspect.as_str()
    )
}

/// Assembles a prompt from optional sentences.
#[derive(Default)]
struct Prompt(Vec<String>);

impl Prompt {
    fn add(&mut self, part: impl Into<String>) -> &mut Self {
        let part = part.into();
        let part = part.trim().trim_end_matches('.').trim();
        if !part.is_empty() {
            self.0.push(format!("{part}."));
        }
        self
    }

    fn add_opt(&mut self, label: &str, part: Option<&str>) -> &mut Self {
        if let Some(p) = part {
            self.add(format!("{label}{p}"));
        }
        self
    }

    fn finish(self) -> String {
        self.0.join(" ")
    }
}

/// The parts every prompt of a film starts and ends with.
fn style_head(film: &Film, p: &mut Prompt) {
    p.add_opt("", film.style.look.as_deref())
        .add_opt("Palette: ", film.style.palette.as_deref());
}

fn style_tail(film: &Film, p: &mut Prompt) {
    p.add_opt("Avoid: ", film.style.avoid.as_deref());
    if film.style.frame_lock {
        p.add(frame_lock(film.aspect));
    }
}

/// The prompt of a plate (`None` for a plate whose image the author provides, and for non-plates).
#[must_use]
pub fn plate_prompt(film: &Film, node: &Node) -> Option<String> {
    let mut p = Prompt::default();
    style_head(film, &mut p);
    match node {
        Node::Cast(id) => {
            let member = film.cast_member(id)?;
            let PlateSource::Prompt(sheet) = &member.source else {
                return None;
            };
            p.add(format!(
                "Character reference: a single full-length portrait of {sheet}, face and figure \
                 clearly visible, standing against a plain neutral backdrop in even soft light"
            ))
            .add_opt("Wearing ", member.wardrobe.as_deref());
        }
        Node::Set(id) => {
            let set = film.set(id)?;
            let PlateSource::Prompt(anchor) = &set.source else {
                return None;
            };
            p.add(anchor.as_str())
                .add_opt("Layout: ", set.geometry.as_deref())
                .add("No people in the frame");
        }
        Node::Angle(set_id, angle_id) => {
            let set = film.set(set_id)?;
            let (_, angle) = set.angles.iter().find(|(a, _)| a == angle_id)?;
            p.add(format!(
                "The same location as the reference image {set_id}, seen from another camera \
                 position: {angle}"
            ))
            .add(
                "Keep every fixture, material, colour and light source exactly as in the reference",
            )
            .add_opt("Layout: ", set.geometry.as_deref())
            .add("No people in the frame");
        }
        Node::Prop(id) => {
            let prop = film.props.iter().find(|p| &p.id == id)?;
            let PlateSource::Prompt(sheet) = &prop.source else {
                return None;
            };
            p.add(format!(
                "Object reference: {sheet}, on a plain neutral surface in even soft light"
            ));
        }
        Node::Key(_) | Node::Clip(_) => return None,
    }
    style_tail(film, &mut p);
    Some(p.finish())
}

/// The plates a shot's keyframe is composed from, in reference order: characters, the set
/// (angle), props.
#[must_use]
pub fn shot_references(shot: &Shot) -> Vec<Node> {
    shot.cast
        .iter()
        .map(|c| Node::Cast(c.clone()))
        .chain(std::iter::once(Node::of_set(&shot.set)))
        .chain(shot.props.iter().map(|p| Node::Prop(p.clone())))
        .collect()
}

fn cast_sentence(film: &Film, shot: &Shot, from_reference: bool) -> Vec<String> {
    shot.cast
        .iter()
        .map(|id| {
            let wardrobe = film
                .cast_member(id)
                .and_then(|m| m.wardrobe.as_deref())
                .map_or_else(String::new, |w| format!(", wearing {w}"));
            if from_reference {
                format!("{id}: the person from reference image {id}{wardrobe}")
            } else {
                format!("{id}{wardrobe}")
            }
        })
        .collect()
}

fn geometry(film: &Film, shot: &Shot) -> Option<String> {
    film.set(&shot.set.set).and_then(|s| s.geometry.clone())
}

/// The keyframe prompt: the shot's first frame, composed from its references.
#[must_use]
pub fn keyframe_prompt(film: &Film, shot: &Shot) -> String {
    let mut p = Prompt::default();
    style_head(film, &mut p);
    p.add(format!(
        "Setting: the location from reference image {}",
        Node::of_set(&shot.set).reference_name()
    ))
    .add_opt("Layout: ", geometry(film, shot).as_deref());
    for line in cast_sentence(film, shot, true) {
        p.add(line);
    }
    for prop in &shot.props {
        p.add(format!("The {prop} from reference image {prop}"));
    }
    p.add(format!("The opening moment of the shot: {}", shot.action))
        .add_opt("Framing: ", shot.camera.as_deref());
    style_tail(film, &mut p);
    p.finish()
}

/// The clip prompt (image-to-video from the picked keyframe).
#[must_use]
pub fn clip_prompt(film: &Film, shot: &Shot) -> String {
    let mut p = Prompt::default();
    style_head(film, &mut p);
    p.add_opt("Layout: ", geometry(film, shot).as_deref());
    for line in cast_sentence(film, shot, false) {
        p.add(line);
    }
    p.add(shot.action.as_str())
        .add_opt("Camera: ", shot.camera.as_deref());
    for line in &shot.dialogue {
        p.add(format!("{} says: \"{}\"", line.who, line.line));
    }
    style_tail(film, &mut p);
    p.finish()
}

/// How serious a lint finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Severity {
    /// Likely to waste quota or credits, or to be refused; worth a look.
    Warning,
    /// The run will not start.
    Error,
}

/// One lint finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    /// How serious.
    pub severity: Severity,
    /// Where (a node, or `film`).
    pub at: String,
    /// What and why.
    pub message: String,
}

struct Lint(Vec<Finding>);

impl Lint {
    fn push(&mut self, severity: Severity, at: impl fmt::Display, message: impl Into<String>) {
        self.0.push(Finding {
            severity,
            at: at.to_string(),
            message: message.into(),
        });
    }

    fn words(&mut self, at: &Node, field: &str, text: &str) {
        let found = |list: &[&str]| -> Vec<String> {
            list.iter()
                .filter(|w| contains_word(text, w))
                .map(|w| (*w).to_owned())
                .collect()
        };
        let format_words = found(FILM_FORMAT_WORDS);
        if !format_words.is_empty() {
            self.push(
                Severity::Warning,
                at,
                format!(
                    "{field}: {} can add film borders or letterbox bars; describe the light and \
                     lens instead",
                    format_words.join(", ")
                ),
            );
        }
        let age_words = found(AGE_WORDS);
        if !age_words.is_empty() {
            self.push(
                Severity::Warning,
                at,
                format!(
                    "{field}: {} — age phrasing gets generations refused (minors always); use a \
                     role noun",
                    age_words.join(", ")
                ),
            );
        }
        let text_words = found(TEXT_BEARING_WORDS);
        if !text_words.is_empty() {
            self.push(
                Severity::Warning,
                at,
                format!(
                    "{field}: {} carries lettering Flow invents and misspells; make it plain",
                    text_words.join(", ")
                ),
            );
        }
        let vanish = found(VANISH_WORDS);
        if !vanish.is_empty() {
            self.push(
                Severity::Warning,
                at,
                format!(
                    "{field}: {} makes duplicates, not disappearances; hide the object instead \
                     (into a drawer that closes)",
                    vanish.join(", ")
                ),
            );
        }
    }

    fn length(&mut self, at: &Node, prompt: &str) {
        let chars = prompt.chars().count();
        if chars > MAX_PROMPT_CHARS {
            self.push(
                Severity::Error,
                at,
                format!(
                    "the assembled prompt is {chars} characters (at most {MAX_PROMPT_CHARS}; \
                     longer prompts have been refused)"
                ),
            );
        }
    }
}

/// Whether `needle` occurs in `text` as whole words (case-insensitive).
fn contains_word(text: &str, needle: &str) -> bool {
    let hay = text.to_lowercase();
    let is_word = |c: char| c.is_alphanumeric();
    hay.match_indices(needle).any(|(i, _)| {
        let before = hay.get(..i).and_then(|s| s.chars().next_back());
        let after = hay.get(i + needle.len()..).and_then(|s| s.chars().next());
        !before.is_some_and(is_word) && !after.is_some_and(is_word)
    })
}

/// Spoken words in a line: Latin-script words, plus CJK characters at 1.6 characters a word
/// (about 4 characters a second at 2.5 words a second).
fn spoken_words(line: &str) -> f32 {
    let cjk = line
        .chars()
        .filter(|c| matches!(*c as u32, 0x3040..=0x30ff | 0x3400..=0x9fff | 0xac00..=0xd7af))
        .count();
    let latin = line
        .split(|c: char| !c.is_alphanumeric() || (c as u32) >= 0x3040)
        .filter(|w| !w.is_empty())
        .count();
    #[allow(
        clippy::cast_precision_loss,
        reason = "word counts of a 2 KB line are far below f32's exact range"
    )]
    let words = latin as f32 + cjk as f32 / 1.6;
    words
}

/// Check a film. `measured` says whether a video request shape was measured live (shapes that
/// were not are errors unless `allow_unmeasured`).
#[must_use]
pub fn lint(film: &Film, allow_unmeasured: bool) -> Vec<Finding> {
    let mut lint = Lint(Vec::new());
    let unmeasured = if allow_unmeasured {
        Severity::Warning
    } else {
        Severity::Error
    };
    for member in &film.cast {
        let node = Node::Cast(member.id.clone());
        if let PlateSource::Prompt(sheet) = &member.source {
            lint.words(&node, "sheet", sheet);
            if !GENDER_WORDS.iter().any(|w| contains_word(sheet, w)) {
                lint.push(
                    Severity::Warning,
                    &node,
                    "sheet: name a gender (man, woman, …) or one is chosen for you",
                );
            }
        }
        if let Some(w) = &member.wardrobe {
            lint.words(&node, "wardrobe", w);
        }
    }
    for set in &film.sets {
        let node = Node::Set(set.id.clone());
        if let PlateSource::Prompt(anchor) = &set.source {
            lint.words(&node, "anchor", anchor);
        }
        for (angle, prompt) in &set.angles {
            lint.words(&Node::Angle(set.id.clone(), angle.clone()), "angle", prompt);
        }
    }
    for prop in &film.props {
        let node = Node::Prop(prop.id.clone());
        if let PlateSource::Prompt(sheet) = &prop.source {
            lint.words(&node, "sheet", sheet);
            if !SCALE_WORDS.iter().any(|w| contains_word(sheet, w)) {
                lint.push(
                    Severity::Warning,
                    &node,
                    "sheet: give a scale anchor (a hand, the bench edge) or the object comes back \
                     giant",
                );
            }
        }
    }
    for node in plate_nodes(film) {
        if let Some(prompt) = plate_prompt(film, &node) {
            lint.length(&node, &prompt);
        }
    }
    for shot in &film.shots {
        lint_shot(&mut lint, film, shot, unmeasured);
    }
    let images = image_count(film);
    if images > DAILY_IMAGE_WARNING {
        lint.push(
            Severity::Warning,
            "film",
            format!(
                "a full run generates {images} images; above about {DAILY_IMAGE_WARNING} a day \
                 Flow starts refusing as unusual activity: run it over two days"
            ),
        );
    }
    lint.0.sort_by_key(|f| std::cmp::Reverse(f.severity));
    lint.0
}

fn lint_shot(lint: &mut Lint, film: &Film, shot: &Shot, unmeasured: Severity) {
    let key = Node::Key(shot.id.clone());
    let clip = Node::Clip(shot.id.clone());
    lint.words(&key, "action", &shot.action);
    if let Some(camera) = &shot.camera {
        lint.words(&key, "camera", camera);
    }
    let references = shot_references(shot).len();
    if references > FILM_IMAGE_MODEL.max_references() {
        lint.push(
            Severity::Error,
            &key,
            format!(
                "{references} reference images; {} accepts at most {}: split the shot",
                FILM_IMAGE_MODEL,
                FILM_IMAGE_MODEL.max_references()
            ),
        );
    } else if references > MEASURED_REFERENCES {
        lint.push(
            unmeasured,
            &key,
            format!(
                "{references} reference images; requests with more than {MEASURED_REFERENCES} \
                 were not measured on the live service (--allow-unmeasured)"
            ),
        );
    }
    if shot.cast.len() > 1 {
        lint.push(
            Severity::Warning,
            &key,
            "two face-bearing references in one request have been refused with HTTP 400: prefer \
             one character per shot",
        );
    }
    lint.length(&key, &keyframe_prompt(film, shot));
    lint.length(&clip, &clip_prompt(film, shot));
    if !shot.spec.is_measured() {
        lint.push(
            unmeasured,
            &clip,
            format!(
                "{} was not measured on the live service (--allow-unmeasured)",
                shot.spec.wire_key()
            ),
        );
    }
    if !shot.dialogue.is_empty() {
        let words: f32 = shot.dialogue.iter().map(|l| spoken_words(&l.line)).sum();
        let budget = MAX_WORDS_PER_SECOND * f32::from(shot.spec.duration_s);
        if words > budget {
            lint.push(
                Severity::Warning,
                &clip,
                format!(
                    "about {words:.0} spoken words in {} s (at most {budget:.0}); the delivery \
                     rushes and the last line is cut: split the speech across shots",
                    shot.spec.duration_s
                ),
            );
        }
        let mut speakers: Vec<&Id> = shot.dialogue.iter().map(|l| &l.who).collect();
        speakers.dedup();
        speakers.sort();
        speakers.dedup();
        if speakers.len() > 2 {
            lint.push(
                Severity::Warning,
                &clip,
                "more than two speakers in one clip breaks lip sync",
            );
        }
        lint.push(
            Severity::Warning,
            &clip,
            "generated voices drift between clips; narration over picture is steadier",
        );
    }
}

/// Every plate node, in build order: cast, sets, their angles, props.
#[must_use]
pub fn plate_nodes(film: &Film) -> Vec<Node> {
    let cast = film.cast.iter().map(|c| Node::Cast(c.id.clone()));
    let sets = film.sets.iter().map(|s| Node::Set(s.id.clone()));
    let angles = film.sets.iter().flat_map(|s| {
        s.angles
            .iter()
            .map(|(a, _)| Node::Angle(s.id.clone(), a.clone()))
    });
    let props = film.props.iter().map(|p| Node::Prop(p.id.clone()));
    cast.chain(sets).chain(angles).chain(props).collect()
}

/// How many images a full run generates (plates from prompts, angles, keyframe candidates).
#[must_use]
pub fn image_count(film: &Film) -> usize {
    let generated = |s: &PlateSource| usize::from(matches!(s, PlateSource::Prompt(_)));
    let plates: usize = film
        .cast
        .iter()
        .map(|c| generated(&c.source))
        .sum::<usize>()
        + film
            .sets
            .iter()
            .map(|s| generated(&s.source) + s.angles.len())
            .sum::<usize>()
        + film
            .props
            .iter()
            .map(|p| generated(&p.source))
            .sum::<usize>();
    plates
        + film
            .shots
            .iter()
            .map(|s| usize::from(s.candidates))
            .sum::<usize>()
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::film::manifest::tests::{SAMPLE, sample};

    #[test]
    fn test_should_assemble_prompts_in_order() {
        let film = sample();
        let s2 = film.shot("s02").expect("s02");
        let key = keyframe_prompt(&film, s2);
        let order = [
            "warm tungsten interior",
            "reference image shop.bench",
            "Layout: workbench screen-left",
            "chen: the person from reference image chen, wearing plain dark-green wool cardigan",
            "The watch from reference image watch",
            "The opening moment of the shot: tweezers lift a gear",
            "Avoid: text, watermark",
            "full-frame 16:9 image",
        ];
        let positions: Vec<usize> = order
            .iter()
            .map(|part| {
                key.find(part)
                    .unwrap_or_else(|| panic!("{part} missing in {key}"))
            })
            .collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "{key}");
        let clip = clip_prompt(&film, s2);
        assert!(clip.contains("chen says: \"Almost there.\""), "{clip}");
        assert!(!clip.contains("reference image"), "{clip}");
        assert_eq!(
            shot_references(s2),
            vec![
                Node::Cast(Id::new("chen").expect("id")),
                Node::Angle(Id::new("shop").expect("id"), Id::new("bench").expect("id")),
                Node::Prop(Id::new("watch").expect("id")),
            ]
        );
    }

    #[test]
    fn test_should_build_plate_prompts() {
        let film = sample();
        let angle = plate_prompt(&film, &"angle:shop/bench".parse().expect("node")).expect("p");
        assert!(angle.contains("reference image shop"), "{angle}");
        assert!(angle.contains("close view over the workbench"), "{angle}");
        assert!(plate_prompt(&film, &"key:s01".parse().expect("node")).is_none());
    }

    #[rstest]
    #[case("cast:chen")]
    #[case("set:shop")]
    #[case("angle:shop/bench")]
    #[case("prop:watch")]
    #[case("key:s01")]
    #[case("clip:s01")]
    fn test_should_round_trip_node_names(#[case] name: &str) {
        let node: Node = name.parse().expect("node");
        assert_eq!(node.to_string(), name);
    }

    #[test]
    fn test_should_reject_bad_node_names() {
        for bad in ["chen", "shot:s01", "angle:shop", "cast:A"] {
            assert!(bad.parse::<Node>().is_err(), "{bad}");
        }
    }

    #[test]
    fn test_should_match_whole_words_only() {
        assert!(contains_word("A Cinematic look", "cinematic"));
        assert!(!contains_word("kidney beans", "kid"));
        assert!(contains_word("a man in his sixties", "sixties"));
        assert!(contains_word("shot on 35mm.", "35mm"));
        assert!(!contains_word("boyish charm", "boy"));
    }

    #[test]
    fn test_should_lint_risky_words_pace_and_references() {
        let film = sample();
        let findings = lint(&film, false);
        let has = |at: &str, needle: &str| {
            findings
                .iter()
                .any(|f| f.at == at && f.message.contains(needle))
        };
        // s02 uses three references (cast, angle, prop): measured, so no finding about them.
        assert!(
            !findings
                .iter()
                .any(|f| f.message.contains("reference images")),
            "{findings:?}"
        );
        let crowded = crate::film::manifest::tests::film_from(
            &SAMPLE
                .replace(
                    "props:\n  - id: watch",
                    "props:\n  - id: lens\n    sheet: \"a loupe in a hand\"\n  - id: watch",
                )
                .replace("props: [watch]", "props: [watch, lens]"),
        );
        assert!(
            lint(&crowded, false)
                .iter()
                .any(|f| f.at == "key:s02" && f.severity == Severity::Error),
            "four references are unmeasured"
        );
        assert!(has("clip:s02", "voices drift"));
        assert!(has("prop:watch", "scale anchor"));
        let risky = crate::film::manifest::tests::film_from(&SAMPLE.replace(
            "Chen leans over the bench",
            "a cinematic shot of a young boy",
        ));
        let findings = lint(&risky, true);
        assert!(findings.iter().any(|f| f.message.contains("cinematic")));
        assert!(findings.iter().any(|f| f.message.contains("young, boy")));
        assert!(findings.iter().all(|f| f.severity == Severity::Warning));
        let chatty = crate::film::manifest::tests::film_from(&SAMPLE.replace(
            "Almost there.",
            "one two three four five six seven eight nine ten eleven twelve thirteen fourteen \
             fifteen sixteen",
        ));
        assert!(
            lint(&chatty, true)
                .iter()
                .any(|f| f.message.contains("spoken words"))
        );
    }

    #[test]
    fn test_should_count_spoken_words() {
        assert!((spoken_words("Almost there, my friend.") - 4.0).abs() < f32::EPSILON);
        assert!((spoken_words("快好了快好了快好") - 5.0).abs() < 0.01);
    }

    #[test]
    fn test_should_count_images() {
        // chen, shop, shop/bench, watch, plus 2 candidates for each of 2 shots.
        assert_eq!(image_count(&sample()), 8);
    }
}
