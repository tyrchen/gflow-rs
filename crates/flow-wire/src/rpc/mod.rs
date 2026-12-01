//! Builders for every RPC gf sends, and parsers for their replies.
//!
//! | rpc id | purpose | kind |
//! |---|---|---|
//! | `nzlxg` | credit balance | read |
//! | `HTrJv` | model catalog | read |
//! | `UpteDb` / `ngNC2` / `Zzl0ze` | list projects / read one / project contents | read |
//! | `jwpduf` / `as29s` | generation status / result (signed mp4 URL) | read |
//! | `jHPbke` / `o8DA4` / `QI2zvc` | create / rename / delete a project | write, no token |
//! | `maseQ` | upload an image | write, reCAPTCHA `UPLOAD_IMAGE` |
//! | `ogiZ0b` | generate images (synchronous reply) | write, reCAPTCHA `IMAGE_GENERATION` |
//! | `YhhmEf` / `eb1hJf` | text-to-video / image-to-video | **billed**, reCAPTCHA `VIDEO_GENERATION` |
//! | `p0UkFb` | 1080p upscale (0 credits) | write, reCAPTCHA `VIDEO_GENERATION` |

mod catalog;
mod common;
mod credits;
pub mod image;
mod media;
mod project;
pub mod record;
mod upload;
mod video;

pub use catalog::{CivilDate, ModelFamily, Usage, find_usage, model_catalog, parse_model_catalog};
pub use common::{RecaptchaAction, RecaptchaToken, new_request_id};
pub use credits::{Credits, credits};
pub use image::{
    ImageAspect, ImageModel, ImageRecord, ImageReference, ImageRequest, MEASURED_NANO2_REFERENCES,
    image_records,
};
pub use media::{poll_status, project_contents, read_media};
pub use project::{
    ProjectSummary, create_project, delete_project, get_project, list_projects,
    parse_created_project, parse_project_list, rename_project,
};
pub use record::{
    GenerationRecord, GenerationStatus, PollState, original_video_url, poll_state, submitted_record,
};
pub use upload::{UploadMime, UploadRequest, parse_uploaded_media};
pub use video::{
    UPSAMPLER_1080P, UpscaleRequest, VideoAspect, VideoInput, VideoRequest, VideoStart,
};
