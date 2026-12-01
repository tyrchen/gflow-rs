//! Video requests: model, mode, duration and resolution, mapped to Flow's wire keys and priced
//! from the live model catalog.
//!
//! Flow names every priced variant with a usage key (`macaron_cookie_i2v_8s_360p`,
//! `veo_3_1_t2v_lite`) and its catalog (`HTrJv`) lists each key's price per pricing tier. The
//! catalog is therefore the authority on what is offered and what it costs; this module only
//! knows how a request becomes a key, and which request **body shapes** were measured live.

use std::{fmt, str::FromStr};

use gflow_wire::rpc::{ModelFamily, VideoAspect, find_usage};
use serde::{Deserialize, Serialize};

use crate::{GfError, Result};

/// A video model gf drives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VideoModel {
    /// Omni 1.2 Flash (`macaron_cookie`): 3–15 s, 360p or 720p.
    #[serde(rename = "omni-1.2", alias = "omni")]
    Omni12,
    /// Veo 3.1 Lite (`veo_3_1_lite`): 4, 6 or 8 s at 720p.
    #[serde(rename = "veo-lite", alias = "lite")]
    VeoLite,
}

impl VideoModel {
    /// The CLI name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Omni12 => "omni-1.2",
            Self::VeoLite => "veo-lite",
        }
    }
}

impl fmt::Display for VideoModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for VideoModel {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "omni-1.2" | "omni" | "omni-1.2-flash" => Ok(Self::Omni12),
            "veo-lite" | "lite" => Ok(Self::VeoLite),
            other => Err(format!(
                "unknown video model {other:?} (omni-1.2, veo-lite)"
            )),
        }
    }
}

/// Output resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Resolution {
    /// 720p (Omni at 3 credits a second, Veo Lite's only resolution).
    #[serde(rename = "720p")]
    P720,
    /// 360p (Omni only, 1 credit a second): drafts.
    #[serde(rename = "360p")]
    P360,
}

impl FromStr for Resolution {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "720p" => Ok(Self::P720),
            "360p" => Ok(Self::P360),
            other => Err(format!("unknown resolution {other:?} (720p, 360p)")),
        }
    }
}

/// What to generate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoSpec {
    /// The model.
    pub model: VideoModel,
    /// The aspect ratio.
    pub aspect: VideoAspect,
    /// The clip length in seconds.
    pub duration_s: u8,
    /// The resolution.
    pub resolution: Resolution,
    /// Image-to-video (a start frame) rather than text-to-video.
    pub image_to_video: bool,
}

/// What a request will cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quote {
    /// The wire key sent.
    pub wire_key: String,
    /// Its price on the account's tier.
    pub credits: u64,
    /// The account's pricing tier.
    pub tier: u8,
}

impl VideoSpec {
    /// Check the combination against the model's limits.
    ///
    /// # Errors
    ///
    /// [`GfError::Usage`] for a duration or resolution the model does not offer.
    pub fn validate(&self) -> Result<()> {
        match self.model {
            VideoModel::Omni12 if !(3..=15).contains(&self.duration_s) => Err(GfError::Usage(
                format!("omni-1.2 makes 3-15 s clips, not {} s", self.duration_s),
            )),
            VideoModel::VeoLite if ![4, 6, 8].contains(&self.duration_s) => {
                Err(GfError::Usage(format!(
                    "veo-lite makes 4, 6 or 8 s clips, not {} s",
                    self.duration_s
                )))
            }
            VideoModel::VeoLite if self.resolution == Resolution::P360 => Err(GfError::Usage(
                "veo-lite renders 720p only; use omni-1.2 for 360p drafts".into(),
            )),
            _ => Ok(()),
        }
    }

    /// The usage key Flow prices and renders this request under.
    #[must_use]
    pub fn wire_key(&self) -> String {
        let d = self.duration_s;
        match (self.model, self.image_to_video) {
            (VideoModel::Omni12, i2v) => {
                let mode = if i2v { "i2v" } else { "t2v" };
                let res = if self.resolution == Resolution::P360 {
                    "_360p"
                } else {
                    ""
                };
                format!("macaron_cookie_{mode}_{d}s{res}")
            }
            (VideoModel::VeoLite, false) if d == 8 => "veo_3_1_t2v_lite".into(),
            (VideoModel::VeoLite, false) => format!("veo_3_1_t2v_lite_{d}s"),
            (VideoModel::VeoLite, true) if d == 8 => "veo_3_1_i2v_lite".into(),
            (VideoModel::VeoLite, true) => format!("veo_3_1_i2v_s_lite_{d}s"),
        }
    }

    /// Whether this request's body shape was measured on the live service: Omni 1.2 text- and
    /// image-to-video (any length, both resolutions: only the key changes), and Veo 3.1 Lite's
    /// 8 s text- and image-to-video.
    #[must_use]
    pub fn is_measured(&self) -> bool {
        match self.model {
            VideoModel::Omni12 => true,
            VideoModel::VeoLite => self.duration_s == 8,
        }
    }

    /// The price of this request on `tier`, from the live catalog.
    ///
    /// # Errors
    ///
    /// [`GfError::Credits`] when the account's tier is not offered the key;
    /// [`GfError::Usage`] when the catalog does not list the key at all.
    pub fn quote(&self, families: &[ModelFamily], tier: u8) -> Result<Quote> {
        let wire_key = self.wire_key();
        let usage = find_usage(families, &wire_key)
            .ok_or_else(|| GfError::Usage(format!("Flow's catalog does not offer {wire_key}")))?;
        let credits = usage.cost_on(tier).ok_or_else(|| {
            GfError::Credits(format!(
                "{wire_key} is not offered on this account's plan (pricing tier {tier})"
            ))
        })?;
        Ok(Quote {
            wire_key,
            credits,
            tier,
        })
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::Value;

    use super::*;

    fn spec(model: VideoModel, i2v: bool, d: u8, resolution: Resolution) -> VideoSpec {
        VideoSpec {
            model,
            aspect: VideoAspect::Landscape,
            duration_s: d,
            resolution,
            image_to_video: i2v,
        }
    }

    #[rstest]
    #[case(
        VideoModel::Omni12,
        false,
        4,
        Resolution::P360,
        "macaron_cookie_t2v_4s_360p"
    )]
    #[case(VideoModel::Omni12, true, 8, Resolution::P720, "macaron_cookie_i2v_8s")]
    #[case(VideoModel::VeoLite, false, 8, Resolution::P720, "veo_3_1_t2v_lite")]
    #[case(VideoModel::VeoLite, true, 8, Resolution::P720, "veo_3_1_i2v_lite")]
    #[case(
        VideoModel::VeoLite,
        true,
        4,
        Resolution::P720,
        "veo_3_1_i2v_s_lite_4s"
    )]
    #[case(VideoModel::VeoLite, false, 6, Resolution::P720, "veo_3_1_t2v_lite_6s")]
    fn test_should_map_specs_to_catalog_keys(
        #[case] model: VideoModel,
        #[case] i2v: bool,
        #[case] d: u8,
        #[case] res: Resolution,
        #[case] key: &str,
    ) {
        assert_eq!(spec(model, i2v, d, res).wire_key(), key);
    }

    #[test]
    fn test_should_reject_combinations_the_model_does_not_offer() {
        assert!(
            spec(VideoModel::Omni12, false, 2, Resolution::P720)
                .validate()
                .is_err()
        );
        assert!(
            spec(VideoModel::Omni12, false, 16, Resolution::P720)
                .validate()
                .is_err()
        );
        assert!(
            spec(VideoModel::VeoLite, false, 5, Resolution::P720)
                .validate()
                .is_err()
        );
        assert!(
            spec(VideoModel::VeoLite, false, 8, Resolution::P360)
                .validate()
                .is_err()
        );
        assert!(
            spec(VideoModel::Omni12, true, 15, Resolution::P360)
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn test_should_price_from_the_recorded_catalog() {
        let payload: Value = serde_json::from_str(include_str!(
            "../../gflow-wire/fixtures/htrjv-2026-12-01.json"
        ))
        .expect("fixture");
        let envelope = gflow_wire::Envelope {
            frames: vec![gflow_wire::Frame {
                rpcid: "HTrJv".into(),
                payload: Some(payload),
            }],
            errors: vec![],
        };
        let families = gflow_wire::rpc::parse_model_catalog(&envelope).expect("catalog");
        let q = spec(VideoModel::Omni12, true, 8, Resolution::P720)
            .quote(&families, 3)
            .expect("quote");
        assert_eq!(
            (q.credits, q.wire_key.as_str()),
            (24, "macaron_cookie_i2v_8s")
        );
        assert_eq!(
            spec(VideoModel::Omni12, false, 3, Resolution::P360)
                .quote(&families, 1)
                .expect("q")
                .credits,
            3
        );
        assert_eq!(
            spec(VideoModel::VeoLite, true, 8, Resolution::P720)
                .quote(&families, 3)
                .expect("q")
                .credits,
            5
        );
        let not_offered = spec(VideoModel::Omni12, false, 15, Resolution::P720).quote(&families, 1);
        assert!(matches!(not_offered, Err(GfError::Credits(_))));
    }
}
