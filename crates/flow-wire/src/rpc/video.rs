//! `YhhmEf` (text-to-video), `eb1hJf` (image-to-video) and `p0UkFb` (1080p upscale).

use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::common::{RecaptchaToken, project_context};
use crate::{CropBox, MediaId, ProjectId, RpcCall, WorkflowId};

/// The upsampler key of the free 1080p export.
pub const UPSAMPLER_1080P: &str = "veo_3_1_upsampler_1080p";

/// Video aspect ratio; the wire's aspect slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum VideoAspect {
    /// 9:16 (slot 1).
    #[serde(rename = "9:16")]
    Portrait,
    /// 16:9 (slot 2).
    #[serde(rename = "16:9")]
    Landscape,
}

impl VideoAspect {
    /// The aspect slot the request item carries.
    #[must_use]
    pub const fn slot(self) -> u8 {
        match self {
            Self::Portrait => 1,
            Self::Landscape => 2,
        }
    }

    /// The ratio as written on the command line.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Portrait => "9:16",
            Self::Landscape => "16:9",
        }
    }
}

impl FromStr for VideoAspect {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "9:16" => Ok(Self::Portrait),
            "16:9" => Ok(Self::Landscape),
            other => Err(format!("unknown video aspect {other:?} (9:16, 16:9)")),
        }
    }
}

/// The start frame of an image-to-video request: an in-project media id and its crop box.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoStart {
    /// The uploaded frame.
    pub media_id: MediaId,
    /// Its centred crop to the video aspect.
    pub crop: CropBox,
}

/// What a video starts from.
///
/// Neither form carries a duration: the wire key names the length (`macaron_cookie_t2v_3s_360p`).
/// Measured 2026-12-01: without a duration slot, Omni 1.2 t2v 3 s and 4 s and i2v 3 s rendered at
/// exactly the key's length; with one, Flow answered `INVALID_ARGUMENT` for 3 s (t2v and i2v).
#[derive(Debug, Clone, PartialEq)]
pub enum VideoInput {
    /// Text-to-video (`YhhmEf`).
    Text,
    /// Image-to-video (`eb1hJf`) from a start frame.
    Frame(VideoStart),
}

/// One video generation. Which wire key to send is decided by the caller's measured catalog.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoRequest {
    /// The prompt.
    pub prompt: String,
    /// The model usage key, e.g. `macaron_cookie_t2v_4s_360p` or `veo_3_1_i2v_lite`.
    pub wire_key: String,
    /// The aspect ratio.
    pub aspect: VideoAspect,
    /// Text or a start frame.
    pub input: VideoInput,
    /// Two client request ids (upper-case UUIDs).
    pub request_ids: (String, String),
    /// The batch id (upper-case UUID).
    pub batch_id: String,
}

impl VideoRequest {
    /// The rpc id this request is sent as.
    #[must_use]
    pub const fn rpcid(&self) -> &'static str {
        match self.input {
            VideoInput::Text => "YhhmEf",
            VideoInput::Frame(_) => "eb1hJf",
        }
    }

    /// The call: `[[item], ctx, [batch_id, 1]]`.
    ///
    /// t2v item: `[[null, null, [[[prompt]]]], key, aspect, null, ids]`. i2v item: `[…, key,
    /// aspect, null, [null, start_media, null, null, null, crop], ids]` (Veo Lite measured
    /// 2026-11-27, Omni 1.2 on 2026-12-01).
    #[must_use]
    pub fn build(&self, project: &ProjectId, token: &RecaptchaToken) -> RpcCall {
        let prompt = json!([null, null, [[[self.prompt]]]]);
        let ids = json!([
            null,
            null,
            null,
            null,
            self.request_ids.0,
            self.request_ids.1
        ]);
        let mut item: Vec<Value> = vec![
            prompt,
            json!(self.wire_key),
            json!(self.aspect.slot()),
            Value::Null,
        ];
        match &self.input {
            VideoInput::Text => item.push(ids),
            VideoInput::Frame(start) => {
                item.push(json!([
                    null,
                    start.media_id.as_str(),
                    null,
                    null,
                    null,
                    start.crop.to_wire()
                ]));
                item.push(ids);
            }
        }
        let payload = json!([[item], project_context(project, token), [self.batch_id, 1]]);
        RpcCall::from_path(self.rpcid(), payload, format!("/project/{project}"))
    }
}

/// A free 1080p export of a finished clip. Produces the record `<workflow>_upsampled`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpscaleRequest {
    /// The source clip's workflow id.
    pub workflow_id: WorkflowId,
    /// The source clip's media id.
    pub media_id: MediaId,
    /// The source clip's aspect (16:9 is the measured one).
    pub aspect: VideoAspect,
    /// A client request id.
    pub request_id: String,
    /// The batch id.
    pub batch_id: String,
}

impl UpscaleRequest {
    /// The record id the export appears under.
    #[must_use]
    pub fn result_record_id(&self) -> String {
        format!("{}_upsampled", self.workflow_id)
    }

    /// The `p0UkFb` call: a 32-slot item, sent from the clip's edit page.
    #[must_use]
    pub fn build(&self, project: &ProjectId, token: &RecaptchaToken) -> RpcCall {
        let item: Vec<Value> = (0..32)
            .map(|slot| match slot {
                0 => json!([null, self.workflow_id.as_str()]),
                2 => json!(self.aspect.slot()),
                4 => json!([null, self.media_id.as_str(), null, null, self.request_id]),
                6 => json!(2),
                31 => json!(UPSAMPLER_1080P),
                _ => Value::Null,
            })
            .collect();
        let payload = json!([[item], project_context(project, token), [self.batch_id]]);
        RpcCall::from_path(
            "p0UkFb",
            payload,
            format!("/project/{project}/edit/{}", self.media_id),
        )
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{centred_crop, rpc::RecaptchaToken};

    const P: &str = "22222222-2222-4222-8222-222222222222";
    const M: &str = "33333333-3333-4333-8333-333333333333";

    fn request(input: VideoInput) -> VideoRequest {
        VideoRequest {
            prompt: "rain on a window".into(),
            wire_key: "macaron_cookie_t2v_4s_360p".into(),
            aspect: VideoAspect::Landscape,
            input,
            request_ids: ("R1".into(), "R2".into()),
            batch_id: "B".into(),
        }
    }

    #[test]
    fn test_should_build_t2v_frame_without_duration() {
        let call = request(VideoInput::Text)
            .build(&P.parse().expect("id"), &RecaptchaToken::new("t".into()));
        assert_eq!(call.rpcid, "YhhmEf");
        let item = json!([
            [null, null, [[["rain on a window"]]]],
            "macaron_cookie_t2v_4s_360p",
            2,
            null,
            [null, null, null, null, "R1", "R2"]
        ]);
        assert_eq!(call.payload[0], json!([item]));
        assert_eq!(call.payload[2], json!(["B", 1]));
    }

    #[test]
    fn test_should_build_i2v_frame_with_start_and_crop() {
        let start = VideoStart {
            media_id: M.parse().expect("id"),
            crop: centred_crop(720, 1280, VideoAspect::Portrait),
        };
        let mut req = request(VideoInput::Frame(start));
        req.aspect = VideoAspect::Portrait;
        req.wire_key = "veo_3_1_i2v_lite".into();
        let call = req.build(&P.parse().expect("id"), &RecaptchaToken::new("t".into()));
        assert_eq!(call.rpcid, "eb1hJf");
        assert_eq!(
            call.payload[0][0][4],
            json!([null, M, null, null, null, [null, null, 1, 1]])
        );
        assert_eq!(call.payload[0][0].as_array().map(Vec::len), Some(6));
    }

    #[test]
    fn test_should_build_upscale_item_from_edit_page() {
        let req = UpscaleRequest {
            workflow_id: "11111111-1111-4111-8111-111111111111".parse().expect("id"),
            media_id: M.parse().expect("id"),
            aspect: VideoAspect::Landscape,
            request_id: "R".into(),
            batch_id: "B".into(),
        };
        let call = req.build(&P.parse().expect("id"), &RecaptchaToken::new("t".into()));
        assert_eq!(call.payload[0][0][31], json!(UPSAMPLER_1080P));
        assert_eq!(call.source_path, format!("/project/{P}/edit/{M}"));
        assert_eq!(
            req.result_record_id(),
            "11111111-1111-4111-8111-111111111111_upsampled"
        );
    }
}
