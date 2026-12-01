//! `ogiZ0b`: image generation (synchronous: the reply carries the finished images).

use std::{fmt, str::FromStr};

use serde::Serialize;
use serde_json::{Value, json};

use super::common::{RecaptchaToken, project_context};
use crate::{Envelope, MediaId, ProjectId, RpcCall, WireError, is_uuid, jspb};

const RPC: &str = "ogiZ0b";

/// An image model Flow serves on the direct path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum ImageModel {
    /// Nano Banana 2.1 (wire `BELUGA`): the default; any aspect, 1–4 images, references.
    Nano2,
    /// Nano Banana Pro (wire `GEM_PIX_2`): daily capped.
    NanoPro,
    /// Nano Banana 2 Lite (wire `HARBOR_SEAL`).
    Nano2Lite,
}

impl ImageModel {
    /// Every model.
    pub const ALL: [Self; 3] = [Self::Nano2, Self::NanoPro, Self::Nano2Lite];

    /// The model key the request frame carries.
    #[must_use]
    pub const fn wire_key(self) -> &'static str {
        match self {
            Self::Nano2 => "BELUGA",
            Self::NanoPro => "GEM_PIX_2",
            Self::Nano2Lite => "HARBOR_SEAL",
        }
    }

    /// The CLI name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Nano2 => "nano2",
            Self::NanoPro => "nano-pro",
            Self::Nano2Lite => "nano2-lite",
        }
    }

    /// How many reference images the model accepts.
    #[must_use]
    pub const fn max_references(self) -> usize {
        match self {
            Self::Nano2 | Self::NanoPro => 10,
            Self::Nano2Lite => 3,
        }
    }
}

impl fmt::Display for ImageModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for ImageModel {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "nano2" | "nano21" | "nano2.1" => Ok(Self::Nano2),
            "nano-pro" | "nanopro" => Ok(Self::NanoPro),
            "nano2-lite" => Ok(Self::Nano2Lite),
            other => Err(format!(
                "unknown image model {other:?} (nano2, nano-pro, nano2-lite)"
            )),
        }
    }
}

/// Image aspect ratio and its wire value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[non_exhaustive]
pub enum ImageAspect {
    /// 1:1.
    #[serde(rename = "1:1")]
    Square,
    /// 9:16.
    #[serde(rename = "9:16")]
    Portrait,
    /// 16:9.
    #[serde(rename = "16:9")]
    Landscape,
    /// 3:4.
    #[serde(rename = "3:4")]
    Portrait34,
    /// 4:3.
    #[serde(rename = "4:3")]
    Landscape43,
}

impl ImageAspect {
    /// The ratio as written on the command line.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Square => "1:1",
            Self::Portrait => "9:16",
            Self::Landscape => "16:9",
            Self::Portrait34 => "3:4",
            Self::Landscape43 => "4:3",
        }
    }

    const fn wire(self) -> u8 {
        match self {
            Self::Square => 1,
            Self::Portrait => 2,
            Self::Landscape => 3,
            Self::Portrait34 => 4,
            Self::Landscape43 => 5,
        }
    }
}

impl FromStr for ImageAspect {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "1:1" => Ok(Self::Square),
            "9:16" => Ok(Self::Portrait),
            "16:9" => Ok(Self::Landscape),
            "3:4" => Ok(Self::Portrait34),
            "4:3" => Ok(Self::Landscape43),
            other => Err(format!(
                "unknown image aspect {other:?} (1:1, 9:16, 16:9, 3:4, 4:3)"
            )),
        }
    }
}

/// Most references measured in one Nano Banana 2.1 request: two on 2026-12-01 (`gf image gen`),
/// three the same day (a character, a set angle and a prop composed into one film keyframe).
pub const MEASURED_NANO2_REFERENCES: usize = 3;

/// An in-project image used as a reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageReference {
    /// The media id.
    pub media_id: MediaId,
    /// The display name Flow shows on the chip.
    pub display_name: String,
}

/// One `ogiZ0b` request: one entry (and one image) per seed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRequest {
    /// The prompt.
    pub prompt: String,
    /// The model.
    pub model: ImageModel,
    /// The aspect ratio.
    pub aspect: ImageAspect,
    /// One random seed per image (1–4 images).
    pub seeds: Vec<u32>,
    /// In-project reference images.
    pub references: Vec<ImageReference>,
}

impl ImageRequest {
    /// Whether every slot of this request was measured on the live service: Nano Banana 2.1
    /// with any aspect, 1–4 images and at most [`MEASURED_NANO2_REFERENCES`] references (one
    /// chip segment each); the other models only as portrait text-to-image with one image.
    #[must_use]
    pub fn is_measured(&self) -> bool {
        let count_ok = (1..=4).contains(&self.seeds.len());
        count_ok
            && match self.model {
                ImageModel::Nano2 => self.references.len() <= MEASURED_NANO2_REFERENCES,
                ImageModel::NanoPro | ImageModel::Nano2Lite => {
                    self.aspect == ImageAspect::Portrait
                        && self.seeds.len() == 1
                        && self.references.is_empty()
                }
            }
    }

    /// The `ogiZ0b` call.
    ///
    /// # Errors
    ///
    /// [`WireError::Unmeasured`] for no seed, more than four, or more references than the
    /// model accepts.
    pub fn build(
        &self,
        project: &ProjectId,
        token: &RecaptchaToken,
        batch_id: &str,
    ) -> Result<RpcCall, WireError> {
        if !(1..=4).contains(&self.seeds.len()) {
            return Err(WireError::Unmeasured(format!(
                "{} images per request (1-4)",
                self.seeds.len()
            )));
        }
        if self.references.len() > self.model.max_references() {
            return Err(WireError::Unmeasured(format!(
                "{} references on {} (max {})",
                self.references.len(),
                self.model,
                self.model.max_references()
            )));
        }
        let ctx = project_context(project, token);
        let media = if self.references.is_empty() {
            Value::Null
        } else {
            Value::Array(
                self.references
                    .iter()
                    .map(|r| json!([r.media_id.as_str(), null, null, null, 1]))
                    .collect(),
            )
        };
        let document = self.document();
        let entries: Vec<Value> = self
            .seeds
            .iter()
            .map(|seed| {
                json!([
                    null,
                    null,
                    media,
                    seed,
                    self.aspect.wire(),
                    self.model.wire_key(),
                    null,
                    ctx,
                    document,
                    null,
                    null,
                    null
                ])
            })
            .collect();
        let inner = json!([null, entries, 1, ctx, [batch_id]]);
        Ok(RpcCall::from_path(
            RPC,
            inner,
            format!("/project/{project}"),
        ))
    }

    /// `entry[8]`: the prompt as the composer serialises it, chips first (the text then starts
    /// with two spaces).
    fn document(&self) -> Value {
        if self.references.is_empty() {
            return json!([[[self.prompt]]]);
        }
        let mut segments: Vec<Value> = self
            .references
            .iter()
            .map(|r| json!([null, [[r.media_id.as_str(), r.display_name]]]))
            .collect();
        segments.push(json!([format!("  {}", self.prompt)]));
        json!([segments])
    }
}

/// One finished image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageRecord {
    /// The media id.
    pub media_id: String,
    /// The workflow id.
    pub workflow_id: String,
    /// The project id.
    pub project_id: String,
    /// The seed Flow used.
    pub seed: i64,
    /// The prompt Flow recorded.
    pub prompt: String,
    /// Width and height in pixels.
    pub dimensions: (i64, i64),
    /// The display name, when the reply carries one.
    pub display_name: Option<String>,
    /// The signed image URL. A bearer credential: never log it.
    #[serde(skip)]
    pub image_url: String,
}

impl ImageRecord {
    /// Every finished image in an `ogiZ0b` reply.
    ///
    /// # Errors
    ///
    /// [`WireError::Drift`] when the reply holds no finished image.
    pub fn from_envelope(envelope: &Envelope) -> Result<Vec<Self>, WireError> {
        let records: Vec<_> = envelope.payloads(RPC).flat_map(image_records).collect();
        if records.is_empty() {
            return Err(WireError::drift(
                RPC,
                "no completed image record in the reply",
            ));
        }
        Ok(records)
    }
}

/// Every finished image under `payload`, located by shape: UUID media/workflow ids at slots
/// 0/2, details at `[6][0]` with a signed URL at slot 13, integer dimensions at `[6][2]`; the
/// sibling workflow tuple `[workflow, _, _, [title…], project]` supplies project and title.
#[must_use]
pub fn image_records(payload: &Value) -> Vec<ImageRecord> {
    let lists = jspb::lists(payload);
    let workflows: std::collections::HashMap<&str, (&str, Option<&str>)> = lists
        .iter()
        .filter_map(|node| {
            let workflow = node.first()?.as_str().filter(|s| is_uuid(s))?;
            let meta = node.get(3)?.as_array()?;
            let project = node.get(4)?.as_str().filter(|s| is_uuid(s))?;
            Some((workflow, (project, meta.first().and_then(Value::as_str))))
        })
        .collect();
    lists
        .iter()
        .filter_map(|node| {
            let media_id = node.first()?.as_str().filter(|s| is_uuid(s))?;
            let workflow_id = node.get(2)?.as_str().filter(|s| is_uuid(s))?;
            let container = node.get(6)?;
            let details = jspb::at(container, &[0])?
                .as_array()
                .filter(|d| d.len() > 13)?;
            let dims = jspb::at(container, &[2])?;
            let image_url = details
                .get(13)?
                .as_str()
                .filter(|u| u.starts_with("https://"))?;
            let (project, title) = workflows.get(workflow_id)?;
            Some(ImageRecord {
                media_id: media_id.to_owned(),
                workflow_id: workflow_id.to_owned(),
                project_id: (*project).to_owned(),
                seed: details.get(1)?.as_i64()?,
                prompt: details.get(7)?.as_str()?.to_owned(),
                dimensions: (jspb::i64_at(dims, &[0])?, jspb::i64_at(dims, &[1])?),
                display_name: title.map(str::to_owned),
                image_url: image_url.to_owned(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::envelope::tests::envelope;

    const P: &str = "22222222-2222-4222-8222-222222222222";
    const M: &str = "33333333-3333-4333-8333-333333333333";
    const WF: &str = "44444444-4444-4444-8444-444444444444";

    fn request(references: Vec<ImageReference>) -> ImageRequest {
        ImageRequest {
            prompt: "a crane".into(),
            model: ImageModel::Nano2,
            aspect: ImageAspect::Landscape,
            seeds: vec![7, 9],
            references,
        }
    }

    #[test]
    fn test_should_build_measured_t2i_frame() {
        let project: ProjectId = P.parse().expect("id");
        let call = request(vec![])
            .build(&project, &RecaptchaToken::new("tok".into()), "BATCH")
            .expect("build");
        let ctx = json!([
            null,
            22,
            null,
            null,
            null,
            P,
            null,
            null,
            null,
            null,
            ["tok", 1]
        ]);
        let entry = |seed: u32| {
            json!([
                null,
                null,
                null,
                seed,
                3,
                "BELUGA",
                null,
                ctx,
                [[["a crane"]]],
                null,
                null,
                null
            ])
        };
        assert_eq!(
            call.payload,
            json!([null, [entry(7), entry(9)], 1, ctx, ["BATCH"]])
        );
        assert_eq!(call.source_path, format!("/project/{P}"));
    }

    #[test]
    fn test_should_put_reference_chip_before_two_space_prompt() {
        let project: ProjectId = P.parse().expect("id");
        let reference = ImageReference {
            media_id: M.parse().expect("id"),
            display_name: "plate_a".into(),
        };
        let call = request(vec![reference])
            .build(&project, &RecaptchaToken::new("t".into()), "B")
            .expect("build");
        assert_eq!(call.payload[1][0][2], json!([[M, null, null, null, 1]]));
        assert_eq!(
            call.payload[1][0][8],
            json!([[[null, [[M, "plate_a"]]], ["  a crane"]]])
        );
    }

    #[test]
    fn test_should_give_each_reference_its_own_chip_segment() {
        let project: ProjectId = P.parse().expect("id");
        let a = ImageReference {
            media_id: M.parse().expect("id"),
            display_name: "a".into(),
        };
        let b = ImageReference {
            media_id: WF.parse().expect("id"),
            display_name: "b".into(),
        };
        let call = request(vec![a, b])
            .build(&project, &RecaptchaToken::new("t".into()), "B")
            .expect("build");
        assert_eq!(
            call.payload[1][0][8],
            json!([[[null, [[M, "a"]]], [null, [[WF, "b"]]], ["  a crane"]]])
        );
    }

    #[test]
    fn test_should_mark_unmeasured_shapes() {
        let mut r = request(vec![]);
        assert!(r.is_measured());
        r.model = ImageModel::NanoPro;
        assert!(!r.is_measured());
        r.seeds = vec![];
        assert!(
            r.build(
                &P.parse().expect("id"),
                &RecaptchaToken::new("t".into()),
                "B"
            )
            .is_err()
        );
    }

    #[test]
    fn test_should_parse_image_records_by_shape() {
        let mut details = vec![json!(null); 14];
        details[1] = json!(308_519);
        details[7] = json!("a crane");
        details[13] = json!("https://flow-content.google/image/x?Signature=s");
        let media = json!([M, null, WF, null, null, null, [details, null, [768, 1376]]]);
        let workflow = json!([WF, null, null, ["Crane on table"], P]);
        let env = Envelope::parse(&envelope(&[(RPC, json!([null, [[media]], [[workflow]]]))]));
        let records = ImageRecord::from_envelope(&env).expect("records");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].dimensions, (768, 1376));
        assert_eq!(records[0].display_name.as_deref(), Some("Crane on table"));
        assert_eq!(records[0].project_id, P);
    }
}
