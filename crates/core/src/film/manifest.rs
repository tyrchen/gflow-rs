//! The film manifest (`film.yaml`): what a film is made of, validated at the boundary.
//!
//! The file is parsed into the raw, serde-shaped [`ManifestFile`] (unknown keys are rejected), then
//! checked once into a [`Film`]: every id well-formed and unique, every reference resolved, every
//! text field bounded, every file path inside the manifest's directory. Nothing downstream
//! re-checks.

use std::{
    collections::{BTreeMap, HashSet},
    fmt,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

use gflow_wire::{ProjectId, rpc::VideoAspect};
use serde::{Deserialize, Serialize};
use tokio::fs;

use crate::{
    GfError, Result,
    lyria::MusicModel,
    video::{Resolution, VideoModel, VideoSpec},
};

/// A starter manifest (`gf film init`).
pub const TEMPLATE: &str = include_str!("template.yaml");

/// The manifest schema version gf reads.
pub const SCHEMA: u32 = 1;
/// Largest manifest file read.
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
/// Most shots in one film.
pub const MAX_SHOTS: usize = 200;
/// Most cast members, sets or props.
const MAX_ENTITIES: usize = 50;
/// Most angles per set.
const MAX_ANGLES: usize = 16;
/// Most dialogue lines per shot.
const MAX_LINES: usize = 8;
/// Longest free-text field, in bytes.
pub const MAX_FIELD_BYTES: usize = 2048;
/// Longest title, in bytes.
const MAX_TITLE_BYTES: usize = 200;
/// Longest caption, in bytes.
const MAX_CAPTION_BYTES: usize = 200;
/// Longest music style or cue, in bytes (Lyria prompts stay short).
const MAX_CUE_BYTES: usize = 400;
/// Longest hold of the last frame, in seconds.
const MAX_HOLD_SECS: f64 = 10.0;

/// The manifest as written (camelCase keys, unknown keys rejected).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManifestFile {
    schema: u32,
    title: String,
    #[serde(default)]
    project: Option<ProjectId>,
    #[serde(default)]
    output: OutputFile,
    #[serde(default)]
    defaults: DefaultsFile,
    #[serde(default)]
    style: Style,
    #[serde(default)]
    cast: Vec<CastFile>,
    #[serde(default)]
    sets: Vec<SetFile>,
    #[serde(default)]
    props: Vec<PlateFile>,
    shots: Vec<ShotFile>,
    #[serde(default)]
    audio: AudioFile,
    #[serde(default)]
    captions: CaptionsFile,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OutputFile {
    #[serde(default = "landscape")]
    aspect: VideoAspect,
    #[serde(default)]
    upscale: bool,
    #[serde(default)]
    hold: f64,
}

impl Default for OutputFile {
    fn default() -> Self {
        Self {
            aspect: VideoAspect::Landscape,
            upscale: false,
            hold: 0.0,
        }
    }
}

const fn landscape() -> VideoAspect {
    VideoAspect::Landscape
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DefaultsFile {
    model: Option<VideoModel>,
    resolution: Option<Resolution>,
    duration: Option<u8>,
    candidates: Option<u8>,
}

/// The film's look, applied to every prompt.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Style {
    /// The look ("warm tungsten interior, shallow depth of field").
    #[serde(default)]
    pub look: Option<String>,
    /// The palette.
    #[serde(default)]
    pub palette: Option<String>,
    /// What every image and clip must avoid.
    #[serde(default)]
    pub avoid: Option<String>,
    /// Append the full-frame instruction that keeps Flow from adding bars.
    #[serde(default = "yes")]
    pub frame_lock: bool,
}

const fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CastFile {
    id: String,
    #[serde(default)]
    sheet: Option<String>,
    #[serde(default)]
    image: Option<String>,
    #[serde(default)]
    wardrobe: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetFile {
    id: String,
    #[serde(default)]
    anchor: Option<String>,
    #[serde(default)]
    image: Option<String>,
    #[serde(default)]
    geometry: Option<String>,
    #[serde(default)]
    angles: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlateFile {
    id: String,
    #[serde(default)]
    sheet: Option<String>,
    #[serde(default)]
    image: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ShotFile {
    id: String,
    set: String,
    #[serde(default)]
    cast: Vec<String>,
    #[serde(default)]
    props: Vec<String>,
    action: String,
    #[serde(default)]
    camera: Option<String>,
    #[serde(default)]
    dialogue: Vec<LineFile>,
    #[serde(default)]
    caption: Option<String>,
    #[serde(default)]
    duration: Option<u8>,
    #[serde(default)]
    model: Option<VideoModel>,
    #[serde(default)]
    resolution: Option<Resolution>,
    #[serde(default)]
    candidates: Option<u8>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LineFile {
    who: String,
    line: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AudioFile {
    #[serde(default = "yes")]
    clip_audio: bool,
    #[serde(default)]
    voiceover: Option<String>,
    #[serde(default)]
    music: Option<String>,
    #[serde(default = "default_music_volume")]
    music_volume: f32,
    #[serde(default = "yes")]
    duck: bool,
    #[serde(default)]
    score: Option<ScoreFile>,
}

impl Default for AudioFile {
    fn default() -> Self {
        Self {
            clip_audio: true,
            voiceover: None,
            music: None,
            music_volume: default_music_volume(),
            duck: true,
            score: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScoreFile {
    #[serde(default)]
    model: MusicModel,
    style: String,
    #[serde(default)]
    cues: BTreeMap<String, String>,
    #[serde(default)]
    take: u32,
}

const fn default_music_volume() -> f32 {
    0.3
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CaptionsFile {
    #[serde(default)]
    burn: bool,
    #[serde(default)]
    file: Option<String>,
}

/// An id of a cast member, set, angle, prop or shot: `[a-z0-9][a-z0-9_-]{0,31}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct Id(String);

impl Id {
    /// Check `s`.
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] when it is not a valid id.
    pub fn new(s: &str) -> Result<Self> {
        let mut bytes = s.bytes();
        let first_ok = bytes
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        let rest_ok =
            bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if first_ok && rest_ok && s.len() <= 32 {
            Ok(Self(s.to_owned()))
        } else {
            Err(GfError::Usage(format!(
                "{s:?} is not a valid id (lower-case letters, digits, '_' and '-', at most 32, \
                 starting with a letter or digit)"
            )))
        }
    }

    /// The id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where a plate comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlateSource {
    /// Generated from this prompt.
    Prompt(String),
    /// An image the author provides (absolute: the manifest's directory joined with the
    /// manifest's relative path).
    Image(PathBuf),
}

impl PlateSource {
    /// The provided image, when there is one.
    #[must_use]
    pub const fn image(&self) -> Option<&PathBuf> {
        match self {
            Self::Image(path) => Some(path),
            Self::Prompt(_) => None,
        }
    }
}

/// A character.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CastMember {
    /// Its id.
    pub id: Id,
    /// Its plate (character sheet).
    pub source: PlateSource,
    /// Wardrobe, injected verbatim into every shot it appears in.
    pub wardrobe: Option<String>,
}

/// A location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Set {
    /// Its id.
    pub id: Id,
    /// Its anchor plate.
    pub source: PlateSource,
    /// The screen geometry every shot in it keeps.
    pub geometry: Option<String>,
    /// Further camera angles, each made from the anchor plate.
    pub angles: Vec<(Id, String)>,
}

/// An object that recurs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prop {
    /// Its id.
    pub id: Id,
    /// Its plate.
    pub source: PlateSource,
}

/// Where a shot takes place: a set's anchor or one of its angles.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SetRef {
    /// The set.
    pub set: Id,
    /// The angle, when not the anchor view.
    pub angle: Option<Id>,
}

impl fmt::Display for SetRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.angle {
            Some(angle) => write!(f, "{}/{angle}", self.set),
            None => write!(f, "{}", self.set),
        }
    }
}

/// One spoken line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Line {
    /// The speaker (a cast id).
    pub who: Id,
    /// What they say.
    pub line: String,
}

/// One shot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shot {
    /// Its id.
    pub id: Id,
    /// Where it takes place.
    pub set: SetRef,
    /// Who is in it.
    pub cast: Vec<Id>,
    /// Which props are in it.
    pub props: Vec<Id>,
    /// What happens.
    pub action: String,
    /// The camera.
    pub camera: Option<String>,
    /// What is said.
    pub dialogue: Vec<Line>,
    /// An on-screen caption.
    pub caption: Option<String>,
    /// The clip request (always image-to-video from the picked keyframe).
    pub spec: VideoSpec,
    /// Keyframe candidates to generate (1–4).
    pub candidates: u8,
}

/// The cut's sound.
#[derive(Debug, Clone, PartialEq)]
pub struct Audio {
    /// Keep the clips' own sound.
    pub clip_audio: bool,
    /// External narration.
    pub voiceover: Option<PathBuf>,
    /// A music bed.
    pub music: Option<PathBuf>,
    /// The music level (0–1).
    pub music_volume: f32,
    /// Duck the music under the voiceover.
    pub duck: bool,
    /// Music composed for the cut (instead of a `music` file).
    pub score: Option<Score>,
}

/// Music composed for the cut by Lyria, timed to the measured shot timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Score {
    /// The model.
    pub model: MusicModel,
    /// The whole track's character (instruments, mood, tempo).
    pub style: String,
    /// What the music does from a shot on, in shot order.
    pub cues: Vec<(Id, String)>,
    /// Bump to compose a new take of an unchanged prompt.
    pub take: u32,
}

/// Captions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captions {
    /// Burn them into the picture (needs an ffmpeg with libass); otherwise they become a subtitle
    /// track.
    pub burn: bool,
    /// An SRT file replacing the per-shot captions.
    pub file: Option<PathBuf>,
}

/// A validated film.
#[derive(Debug, Clone, PartialEq)]
pub struct Film {
    /// The manifest file.
    pub manifest: PathBuf,
    /// Its directory: every path in the manifest is inside it.
    pub root: PathBuf,
    /// The title.
    pub title: String,
    /// The Flow project, when the manifest names one.
    pub project: Option<ProjectId>,
    /// The aspect ratio of every image and clip.
    pub aspect: VideoAspect,
    /// Export every clip at 1080p before the cut.
    pub upscale: bool,
    /// Seconds the last frame is held after the last shot (the music plays on).
    pub hold: f64,
    /// The look.
    pub style: Style,
    /// Characters.
    pub cast: Vec<CastMember>,
    /// Locations.
    pub sets: Vec<Set>,
    /// Props.
    pub props: Vec<Prop>,
    /// Shots, in cut order.
    pub shots: Vec<Shot>,
    /// Sound.
    pub audio: Audio,
    /// Captions.
    pub captions: Captions,
}

impl Film {
    /// Read and validate a manifest.
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] for an unreadable, malformed or invalid manifest; the message names the
    /// first problem.
    pub async fn load(path: &Path) -> Result<Self> {
        let meta = match fs::metadata(path).await {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err(GfError::Usage(format!(
                    "{} does not exist (gf film init writes a starter manifest)",
                    path.display()
                )));
            }
            Err(e) => return Err(GfError::io(format!("reading {}", path.display()))(e)),
        };
        if meta.len() > MAX_MANIFEST_BYTES {
            return Err(GfError::Usage(format!(
                "{} is larger than 1 MiB",
                path.display()
            )));
        }
        let text = fs::read_to_string(path)
            .await
            .map_err(GfError::io(format!("reading {}", path.display())))?;
        let parsed: ManifestFile = serde_saphyr::from_str(&text)
            .map_err(|e| GfError::Usage(format!("{}: {e}", path.display())))?;
        let manifest = fs::canonicalize(path)
            .await
            .map_err(GfError::io(format!("resolving {}", path.display())))?;
        let root = manifest
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| GfError::Usage(format!("{} has no directory", path.display())))?;
        let film = Self::from_file(parsed, manifest, root)?;
        film.check_files().await?;
        Ok(film)
    }

    /// Validate a parsed manifest (paths are checked lexically; [`Self::load`] also checks they
    /// exist inside the root).
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] naming the first problem.
    pub fn from_file(file: ManifestFile, manifest: PathBuf, root: PathBuf) -> Result<Self> {
        if file.schema != SCHEMA {
            return Err(GfError::Usage(format!(
                "schema {} is not supported (this gf reads schema {SCHEMA})",
                file.schema
            )));
        }
        let title = text(&file.title, MAX_TITLE_BYTES, "title")?;
        let aspect = file.output.aspect;
        if file.output.upscale && aspect != VideoAspect::Landscape {
            return Err(GfError::Usage(
                "output.upscale: the 1080p export is measured for 16:9 only".into(),
            ));
        }
        let style = Style {
            look: optional_text(file.style.look.as_deref(), "style.look")?,
            palette: optional_text(file.style.palette.as_deref(), "style.palette")?,
            avoid: optional_text(file.style.avoid.as_deref(), "style.avoid")?,
            frame_lock: file.style.frame_lock,
        };
        let mut ids = Ids::default();
        let cast = cast_members(file.cast, &mut ids, &root)?;
        let sets = sets(file.sets, &mut ids, &root)?;
        let props = props(file.props, &mut ids, &root)?;
        if file.shots.is_empty() || file.shots.len() > MAX_SHOTS {
            return Err(GfError::Usage(format!(
                "a film has 1-{MAX_SHOTS} shots, not {}",
                file.shots.len()
            )));
        }
        let known = Known {
            sets: &sets,
            cast: cast.iter().map(|c| &c.id).collect(),
            props: props.iter().map(|p| &p.id).collect(),
        };
        let mut shot_ids = HashSet::new();
        let shots = file
            .shots
            .iter()
            .map(|s| {
                let parsed = shot(s, &file.defaults, aspect, &known)?;
                if shot_ids.insert(parsed.id.clone()) {
                    Ok(parsed)
                } else {
                    Err(GfError::Usage(format!(
                        "shot id {} is used twice",
                        parsed.id
                    )))
                }
            })
            .collect::<Result<Vec<_>>>()?;
        let audio = audio(&file.audio, &root, &shots)?;
        Ok(Self {
            manifest,
            title,
            project: file.project,
            aspect,
            upscale: file.output.upscale,
            hold: hold(file.output.hold)?,
            style,
            cast,
            sets,
            props,
            shots,
            audio,
            captions: Captions {
                burn: file.captions.burn,
                file: file
                    .captions
                    .file
                    .as_deref()
                    .map(|p| inside(&root, p, "captions.file"))
                    .transpose()?,
            },
            root,
        })
    }

    /// Every file the manifest names must exist inside the root (after resolving symlinks).
    async fn check_files(&self) -> Result<()> {
        let root = fs::canonicalize(&self.root)
            .await
            .map_err(GfError::io(format!("resolving {}", self.root.display())))?;
        for path in self.files() {
            let real = fs::canonicalize(path)
                .await
                .map_err(GfError::io(format!("reading {}", path.display())))?;
            if !real.starts_with(&root) {
                return Err(GfError::Usage(format!(
                    "{} resolves outside the manifest's directory",
                    path.display()
                )));
            }
        }
        Ok(())
    }

    fn files(&self) -> impl Iterator<Item = &PathBuf> {
        let plates = self
            .cast
            .iter()
            .map(|c| &c.source)
            .chain(self.sets.iter().map(|s| &s.source))
            .chain(self.props.iter().map(|p| &p.source))
            .filter_map(PlateSource::image);
        plates
            .chain(self.audio.voiceover.iter())
            .chain(self.audio.music.iter())
            .chain(self.captions.file.iter())
    }

    /// The directory the film's artifacts and state live in: `<root>/<manifest stem>.film`
    /// (`film.yaml` → `film.film/`). It follows the file, not the title, so editing the title
    /// never orphans a film's state.
    #[must_use]
    pub fn work_dir(&self) -> PathBuf {
        let stem = self
            .manifest
            .file_stem()
            .and_then(|s| s.to_str())
            .map(slugify)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "film".into());
        self.root.join(format!("{stem}.film"))
    }

    /// A file-name-safe form of the title, for the cut's file name (`film` when the title has no
    /// ASCII letters or digits).
    #[must_use]
    pub fn slug(&self) -> String {
        let slug = slugify(&self.title);
        if slug.is_empty() { "film".into() } else { slug }
    }

    /// A cast member by id.
    #[must_use]
    pub fn cast_member(&self, id: &Id) -> Option<&CastMember> {
        self.cast.iter().find(|c| &c.id == id)
    }

    /// A set by id.
    #[must_use]
    pub fn set(&self, id: &Id) -> Option<&Set> {
        self.sets.iter().find(|s| &s.id == id)
    }

    /// A shot by id.
    #[must_use]
    pub fn shot(&self, id: &str) -> Option<&Shot> {
        self.shots.iter().find(|s| s.id.as_str() == id)
    }
}

/// Lower-case ASCII letters and digits, other runs collapsed to '-', at most 48 bytes.
fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let mut out: String = out.trim_end_matches('-').chars().take(48).collect();
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// Ids are unique across cast, sets and props (a shot names them in one namespace).
#[derive(Default)]
struct Ids(HashSet<Id>);

impl Ids {
    fn claim(&mut self, raw: &str, what: &str) -> Result<Id> {
        let id = Id::new(raw)?;
        if self.0.insert(id.clone()) {
            Ok(id)
        } else {
            Err(GfError::Usage(format!(
                "{what} id {id} is already used by another cast member, set or prop"
            )))
        }
    }
}

fn bounded<T>(items: Vec<T>, what: &str) -> Result<Vec<T>> {
    if items.len() > MAX_ENTITIES {
        return Err(GfError::Usage(format!(
            "{what}: at most {MAX_ENTITIES} entries"
        )));
    }
    Ok(items)
}

/// What shots may name.
struct Known<'a> {
    sets: &'a [Set],
    cast: HashSet<&'a Id>,
    props: HashSet<&'a Id>,
}

fn cast_members(items: Vec<CastFile>, ids: &mut Ids, root: &Path) -> Result<Vec<CastMember>> {
    bounded(items, "cast")?
        .into_iter()
        .map(|c| {
            let id = ids.claim(&c.id, "cast")?;
            let what = format!("cast {id}");
            Ok(CastMember {
                source: source(root, c.sheet, c.image, &what, "sheet")?,
                wardrobe: optional_text(c.wardrobe.as_deref(), &format!("{what}.wardrobe"))?,
                id,
            })
        })
        .collect()
}

fn sets(items: Vec<SetFile>, ids: &mut Ids, root: &Path) -> Result<Vec<Set>> {
    bounded(items, "sets")?
        .into_iter()
        .map(|s| {
            let id = ids.claim(&s.id, "set")?;
            let what = format!("set {id}");
            if s.angles.len() > MAX_ANGLES {
                return Err(GfError::Usage(format!(
                    "{what}: at most {MAX_ANGLES} angles"
                )));
            }
            let angles = s
                .angles
                .iter()
                .map(|(name, prompt)| {
                    Ok((
                        Id::new(name)?,
                        text(prompt, MAX_FIELD_BYTES, &format!("{what}.angles.{name}"))?,
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(Set {
                source: source(root, s.anchor, s.image, &what, "anchor")?,
                geometry: optional_text(s.geometry.as_deref(), &format!("{what}.geometry"))?,
                angles,
                id,
            })
        })
        .collect()
}

fn props(items: Vec<PlateFile>, ids: &mut Ids, root: &Path) -> Result<Vec<Prop>> {
    bounded(items, "props")?
        .into_iter()
        .map(|p| {
            let id = ids.claim(&p.id, "prop")?;
            let what = format!("prop {id}");
            Ok(Prop {
                source: source(root, p.sheet, p.image, &what, "sheet")?,
                id,
            })
        })
        .collect()
}

fn hold(seconds: f64) -> Result<f64> {
    if (0.0..=MAX_HOLD_SECS).contains(&seconds) {
        Ok(seconds)
    } else {
        Err(GfError::Usage(format!(
            "output.hold must be in 0..={MAX_HOLD_SECS} seconds"
        )))
    }
}

fn score(file: &ScoreFile, shots: &[Shot]) -> Result<Score> {
    let bounded = |text: &str, what: &str| -> Result<String> {
        let text = text.trim();
        if text.is_empty() || text.len() > MAX_CUE_BYTES || text.chars().any(char::is_control) {
            return Err(GfError::Usage(format!(
                "{what}: 1-{MAX_CUE_BYTES} bytes of text on one line"
            )));
        }
        Ok(text.to_owned())
    };
    let style = bounded(&file.style, "audio.score.style")?;
    let mut cues = Vec::with_capacity(file.cues.len());
    for shot in shots {
        if let Some(cue) = file.cues.get(shot.id.as_str()) {
            cues.push((
                shot.id.clone(),
                bounded(cue, &format!("audio.score.cues.{}", shot.id))?,
            ));
        }
    }
    if let Some(unknown) = file
        .cues
        .keys()
        .find(|k| !shots.iter().any(|s| s.id.as_str() == k.as_str()))
    {
        return Err(GfError::Usage(format!(
            "audio.score.cues: no shot named {unknown}"
        )));
    }
    Ok(Score {
        model: file.model,
        style,
        cues,
        take: file.take,
    })
}

fn audio(file: &AudioFile, root: &Path, shots: &[Shot]) -> Result<Audio> {
    if !(0.0..=1.0).contains(&file.music_volume) {
        return Err(GfError::Usage("audio.musicVolume must be in 0..=1".into()));
    }
    if file.music.is_some() && file.score.is_some() {
        return Err(GfError::Usage(
            "audio: set either music (a file) or score (composed by Lyria), not both".into(),
        ));
    }
    Ok(Audio {
        clip_audio: file.clip_audio,
        voiceover: file
            .voiceover
            .as_deref()
            .map(|p| inside(root, p, "audio.voiceover"))
            .transpose()?,
        music: file
            .music
            .as_deref()
            .map(|p| inside(root, p, "audio.music"))
            .transpose()?,
        music_volume: file.music_volume,
        duck: file.duck,
        score: file.score.as_ref().map(|s| score(s, shots)).transpose()?,
    })
}

fn shot(
    s: &ShotFile,
    defaults: &DefaultsFile,
    aspect: VideoAspect,
    known: &Known<'_>,
) -> Result<Shot> {
    let id = Id::new(&s.id)?;
    let what = format!("shot {id}");
    let set = set_ref(&s.set, known.sets).map_err(|e| GfError::Usage(format!("{what}: {e}")))?;
    let resolve = |ids: &[String], known: &HashSet<&Id>, kind: &str| -> Result<Vec<Id>> {
        let mut out: Vec<Id> = Vec::with_capacity(ids.len());
        for raw in ids {
            let id = Id::new(raw)?;
            if !known.contains(&id) {
                return Err(GfError::Usage(format!("{what}: no {kind} named {id}")));
            }
            if out.contains(&id) {
                return Err(GfError::Usage(format!(
                    "{what}: {kind} {id} is listed twice"
                )));
            }
            out.push(id);
        }
        Ok(out)
    };
    let shot_cast = resolve(&s.cast, &known.cast, "cast member")?;
    let shot_props = resolve(&s.props, &known.props, "prop")?;
    if s.dialogue.len() > MAX_LINES {
        return Err(GfError::Usage(format!(
            "{what}: at most {MAX_LINES} dialogue lines"
        )));
    }
    let dialogue = s
        .dialogue
        .iter()
        .map(|l| {
            let who = Id::new(&l.who)?;
            if !shot_cast.contains(&who) {
                return Err(GfError::Usage(format!(
                    "{what}: {who} speaks but is not in the shot's cast"
                )));
            }
            Ok(Line {
                who,
                line: text(&l.line, MAX_FIELD_BYTES, &format!("{what}.dialogue"))?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let caption = s
        .caption
        .as_deref()
        .map(|c| caption(c, &format!("{what}.caption")))
        .transpose()?;
    let spec = VideoSpec {
        model: s.model.or(defaults.model).unwrap_or(VideoModel::Omni12),
        aspect,
        duration_s: s.duration.or(defaults.duration).unwrap_or(6),
        resolution: s
            .resolution
            .or(defaults.resolution)
            .unwrap_or(Resolution::P720),
        image_to_video: true,
    };
    spec.validate()
        .map_err(|e| GfError::Usage(format!("{what}: {e}")))?;
    let candidates = s.candidates.or(defaults.candidates).unwrap_or(2);
    if !(1..=4).contains(&candidates) {
        return Err(GfError::Usage(format!(
            "{what}: candidates must be 1-4, not {candidates}"
        )));
    }
    Ok(Shot {
        action: text(&s.action, MAX_FIELD_BYTES, &format!("{what}.action"))?,
        camera: optional_text(s.camera.as_deref(), &format!("{what}.camera"))?,
        id,
        set,
        cast: shot_cast,
        props: shot_props,
        dialogue,
        caption,
        spec,
        candidates,
    })
}

fn set_ref(raw: &str, sets: &[Set]) -> Result<SetRef> {
    let (set, angle) = match raw.split_once('/') {
        Some((set, angle)) => (Id::new(set)?, Some(Id::new(angle)?)),
        None => (Id::new(raw)?, None),
    };
    let found = sets
        .iter()
        .find(|s| s.id == set)
        .ok_or_else(|| GfError::Usage(format!("no set named {set}")))?;
    if let Some(angle) = &angle
        && !found.angles.iter().any(|(a, _)| a == angle)
    {
        return Err(GfError::Usage(format!("set {set} has no angle {angle}")));
    }
    Ok(SetRef { set, angle })
}

fn source(
    root: &Path,
    prompt: Option<String>,
    image: Option<String>,
    what: &str,
    prompt_key: &str,
) -> Result<PlateSource> {
    match (prompt, image) {
        (Some(p), None) => Ok(PlateSource::Prompt(text(
            &p,
            MAX_FIELD_BYTES,
            &format!("{what}.{prompt_key}"),
        )?)),
        (None, Some(path)) => Ok(PlateSource::Image(inside(
            root,
            &path,
            &format!("{what}.image"),
        )?)),
        _ => Err(GfError::Usage(format!(
            "{what}: give exactly one of {prompt_key} or image"
        ))),
    }
}

/// A relative path inside the root (lexically: no absolute paths, no '..').
fn relative<'a>(raw: &'a str, what: &str) -> Result<&'a str> {
    let path = Path::new(raw);
    let lexically_inside = !raw.is_empty()
        && raw.len() <= 512
        && !raw.contains('\0')
        && path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if lexically_inside {
        Ok(raw)
    } else {
        Err(GfError::Usage(format!(
            "{what}: {raw:?} must be a relative path inside the manifest's directory"
        )))
    }
}

fn inside(root: &Path, raw: &str, what: &str) -> Result<PathBuf> {
    relative(raw, what).map(|p| root.join(p))
}

/// Non-empty, bounded, no control characters except newlines.
fn text(raw: &str, max: usize, what: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(GfError::Usage(format!("{what} is empty")));
    }
    if trimmed.len() > max {
        return Err(GfError::Usage(format!("{what} is longer than {max} bytes")));
    }
    if trimmed.chars().any(|c| c.is_control() && c != '\n') {
        return Err(GfError::Usage(format!(
            "{what} contains control characters"
        )));
    }
    Ok(trimmed.to_owned())
}

fn optional_text(raw: Option<&str>, what: &str) -> Result<Option<String>> {
    raw.map(|r| text(r, MAX_FIELD_BYTES, what)).transpose()
}

/// One line of caption text: no newlines and none of the characters subtitle renderers read as
/// markup.
fn caption(raw: &str, what: &str) -> Result<String> {
    let t = text(raw, MAX_CAPTION_BYTES, what)?;
    if t.contains(['\n', '{', '}', '<', '>', '\\']) {
        return Err(GfError::Usage(format!(
            "{what}: one line, without {{ }} < > or backslashes"
        )));
    }
    Ok(t)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const SAMPLE: &str = r#"
schema: 1
title: "The Watchmaker"
output: { aspect: "16:9" }
defaults: { model: omni-1.2, resolution: 360p, duration: 4, candidates: 2 }
style:
  look: "warm tungsten interior"
  avoid: "text, watermark"
cast:
  - id: chen
    sheet: "a man with a short grey beard, round wire glasses"
    wardrobe: "plain dark-green wool cardigan"
sets:
  - id: shop
    anchor: "a tiny watch repair shop at night"
    geometry: "workbench screen-left, window screen-right"
    angles:
      bench: "close view over the workbench"
props:
  - id: watch
    sheet: "an antique brass pocket watch"
shots:
  - id: s01
    set: shop
    cast: [chen]
    action: "Chen leans over the bench"
    camera: "slow push-in"
    caption: "Shanghai, 1987"
  - id: s02
    set: shop/bench
    cast: [chen]
    props: [watch]
    action: "tweezers lift a gear"
    dialogue: [{ who: chen, line: "Almost there." }]
    duration: 6
    resolution: 720p
"#;

    pub(crate) fn sample() -> Film {
        film(SAMPLE).expect("sample film")
    }

    pub(crate) fn film_from(yaml: &str) -> Film {
        film(yaml).expect("film")
    }

    fn film(yaml: &str) -> Result<Film> {
        let file: ManifestFile =
            serde_saphyr::from_str(yaml).map_err(|e| GfError::Usage(e.to_string()))?;
        Film::from_file(file, "/f/film.yaml".into(), "/f".into())
    }

    #[test]
    fn test_should_load_a_valid_manifest() {
        let f = sample();
        assert_eq!(f.slug(), "the-watchmaker");
        assert_eq!(f.work_dir(), PathBuf::from("/f/film.film"));
        let s2 = f.shot("s02").expect("s02");
        assert_eq!(s2.set.to_string(), "shop/bench");
        assert_eq!(s2.spec.duration_s, 6);
        assert_eq!(s2.spec.resolution, Resolution::P720);
        assert_eq!(
            f.shots.first().map(|s| s.spec.resolution),
            Some(Resolution::P360)
        );
        assert!(f.style.frame_lock);
    }

    #[test]
    fn test_should_reject_unknown_keys_and_bad_references() {
        assert!(film(&SAMPLE.replace("camera:", "kamera:")).is_err());
        assert!(film(&SAMPLE.replace("set: shop/bench", "set: shop/door")).is_err());
        assert!(film(&SAMPLE.replace("props: [watch]", "props: [clock]")).is_err());
        assert!(film(&SAMPLE.replace("who: chen", "who: li")).is_err());
        assert!(film(&SAMPLE.replace("id: watch", "id: chen")).is_err());
        assert!(film(&SAMPLE.replace("duration: 6", "duration: 20")).is_err());
        assert!(film(&SAMPLE.replace("id: s02", "id: s01")).is_err());
        assert!(film(&SAMPLE.replace("schema: 1", "schema: 2")).is_err());
    }

    #[test]
    fn test_should_take_a_score_timed_by_shot() {
        let scored = format!(
            "{SAMPLE}audio:\n  score:\n    style: \"guofeng, pipa and drums\"\n    cues:\n      \
             s02: \"drums stop\"\n      s01: \"drum roll\"\n    take: 2\n"
        );
        let f = film(&scored).expect("scored film");
        let score = f.audio.score.expect("score");
        assert_eq!(
            score
                .cues
                .iter()
                .map(|(s, _)| s.as_str())
                .collect::<Vec<_>>(),
            ["s01", "s02"],
            "cues follow the shot order"
        );
        assert_eq!(score.take, 2);
        assert!(film(&scored.replace("s02: \"drums stop\"", "s99: \"drums stop\"")).is_err());
        let both = scored.replace("audio:\n", "audio:\n  music: bed.mp3\n");
        assert!(film(&both).is_err(), "music and score are exclusive");
        let held = scored.replace(
            r#"output: { aspect: "16:9" }"#,
            r#"output: { aspect: "16:9", hold: 2.5 }"#,
        );
        assert!((film(&held).expect("held").hold - 2.5).abs() < f64::EPSILON);
        assert!(film(&held.replace("hold: 2.5", "hold: 30")).is_err());
    }

    #[test]
    fn test_should_keep_paths_inside_the_root() {
        let with_image = SAMPLE.replace(
            r#"sheet: "an antique brass pocket watch""#,
            "image: ../secret.png",
        );
        assert!(film(&with_image).is_err());
        let absolute = SAMPLE.replace(
            r#"sheet: "an antique brass pocket watch""#,
            "image: /etc/passwd",
        );
        assert!(film(&absolute).is_err());
        let ok = SAMPLE.replace(
            r#"sheet: "an antique brass pocket watch""#,
            "image: assets/watch.png",
        );
        let f = film(&ok).expect("film");
        assert_eq!(
            f.props.first().map(|p| &p.source),
            Some(&PlateSource::Image("/f/assets/watch.png".into()))
        );
    }

    #[test]
    fn test_should_reject_markup_in_captions() {
        assert!(film(&SAMPLE.replace("Shanghai, 1987", "{\\\\b1}bold")).is_err());
    }

    #[test]
    fn test_should_slug_titles() {
        assert_eq!(slugify("The Watch--maker!"), "the-watch-maker");
        assert_eq!(slugify("雨夜修表匠"), "");
        let f = film(&SAMPLE.replace("The Watchmaker", "雨夜修表匠")).expect("film");
        assert_eq!(f.slug(), "film");
        assert_eq!(
            f.work_dir(),
            PathBuf::from("/f/film.film"),
            "the title does not move state"
        );
    }

    #[test]
    fn test_should_ship_a_clean_template() {
        let f = film(TEMPLATE).expect("template");
        assert_eq!(f.shots.len(), 3);
        let findings = crate::film::compose::lint(&f, false);
        assert!(
            findings.iter().all(|f| f.message.contains("voices drift")),
            "{findings:?}"
        );
    }

    #[tokio::test]
    async fn test_should_load_provided_images_relative_to_the_manifest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("proj");
        tokio::fs::create_dir_all(root.join("assets"))
            .await
            .expect("mkdir");
        tokio::fs::write(root.join("assets/watch.png"), b"png")
            .await
            .expect("write");
        let manifest = SAMPLE.replace(
            r#"sheet: "an antique brass pocket watch""#,
            "image: assets/watch.png",
        );
        tokio::fs::write(root.join("film.yaml"), &manifest)
            .await
            .expect("write");
        let f = Film::load(&root.join("film.yaml")).await.expect("load");
        let image = f
            .props
            .first()
            .and_then(|p| p.source.image())
            .expect("image");
        assert!(
            image.ends_with("proj/assets/watch.png"),
            "{}",
            image.display()
        );
        let missing = Film::load(&root.join("nope.yaml")).await;
        assert!(matches!(missing, Err(GfError::Usage(_))));
    }

    #[test]
    fn test_should_validate_ids() {
        assert!(Id::new("s01").is_ok());
        assert!(Id::new("a_b-c").is_ok());
        for bad in ["", "-a", "A", "a b", "a/b", &"x".repeat(33)] {
            assert!(Id::new(bad).is_err(), "{bad}");
        }
    }
}
