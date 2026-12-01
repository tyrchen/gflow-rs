//! `maseQ`: upload an image into a project.

use std::fmt;

use base64::Engine;
use serde_json::json;

use super::common::{RecaptchaToken, project_context};
use crate::{Envelope, MediaId, ProjectId, RpcCall, WireError, is_uuid, jspb};

const RPC: &str = "maseQ";

/// An image type Flow accepts, recognised by its magic bytes (never by file extension).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum UploadMime {
    /// PNG.
    Png,
    /// JPEG.
    Jpeg,
    /// WebP.
    Webp,
    /// GIF.
    Gif,
}

impl UploadMime {
    /// Recognise the image type from its first bytes.
    ///
    /// ```
    /// use gflow_wire::rpc::UploadMime;
    /// assert_eq!(UploadMime::sniff(b"\x89PNG\r\n\x1a\n...."), Some(UploadMime::Png));
    /// assert_eq!(UploadMime::sniff(b"<svg"), None);
    /// ```
    #[must_use]
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, ..] => Some(Self::Png),
            [0xff, 0xd8, 0xff, ..] => Some(Self::Jpeg),
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => Some(Self::Webp),
            [b'G', b'I', b'F', b'8', ..] => Some(Self::Gif),
            _ => None,
        }
    }

    /// The MIME type string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
            Self::Gif => "image/gif",
        }
    }

    /// The usual file extension.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
            Self::Gif => "gif",
        }
    }
}

/// One `maseQ` upload.
#[derive(Clone, PartialEq, Eq)]
pub struct UploadRequest {
    /// The image bytes.
    pub bytes: Vec<u8>,
    /// Their type.
    pub mime: UploadMime,
    /// The name Flow shows for the asset (also what reference chips display).
    pub display_name: String,
    /// Two client-generated request ids (upper-case UUIDs).
    pub request_ids: (String, String),
}

impl fmt::Debug for UploadRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UploadRequest")
            .field("bytes", &self.bytes.len())
            .field("mime", &self.mime)
            .field("display_name", &self.display_name)
            .finish_non_exhaustive()
    }
}

impl UploadRequest {
    /// The `maseQ` call:
    /// `[ctx, <base64>, <mime>, 1, null, null, null, null, <name>, null, <id>, <id>]`.
    #[must_use]
    pub fn build(&self, project: &ProjectId, token: &RecaptchaToken) -> RpcCall {
        let data = base64::engine::general_purpose::STANDARD.encode(&self.bytes);
        let frame = json!([
            project_context(project, token),
            data,
            self.mime.as_str(),
            1,
            null,
            null,
            null,
            null,
            self.display_name,
            null,
            self.request_ids.0,
            self.request_ids.1
        ]);
        RpcCall::from_path(RPC, frame, format!("/project/{project}"))
    }
}

/// The new media id in a `maseQ` reply: its first UUID.
///
/// # Errors
///
/// [`WireError::Drift`] when the reply names no UUID.
pub fn parse_uploaded_media(envelope: &Envelope) -> Result<MediaId, WireError> {
    envelope
        .payload(RPC)
        .map_or_else(Vec::new, jspb::strings)
        .into_iter()
        .find(|s| is_uuid(s))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| WireError::drift(RPC, "no media id in the upload reply"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::envelope::tests::envelope;

    #[test]
    fn test_should_build_upload_frame_with_inline_base64() {
        let req = UploadRequest {
            bytes: b"\x89PNG\r\n\x1a\nabc".to_vec(),
            mime: UploadMime::Png,
            display_name: "plate_a.png".into(),
            request_ids: ("A".into(), "B".into()),
        };
        let project: ProjectId = "22222222-2222-4222-8222-222222222222".parse().expect("id");
        let call = req.build(&project, &RecaptchaToken::new("t".into()));
        assert_eq!(call.rpcid, "maseQ");
        assert_eq!(call.payload[1], json!("iVBORw0KGgphYmM="));
        assert_eq!(call.payload[2], json!("image/png"));
        assert_eq!(call.payload[8], json!("plate_a.png"));
        assert_eq!(call.payload[11], json!("B"));
    }

    #[test]
    fn test_should_parse_uploaded_media_id() {
        let env = Envelope::parse(&envelope(&[(
            RPC,
            json!([["33333333-3333-4333-8333-333333333333", "x"]]),
        )]));
        assert_eq!(
            parse_uploaded_media(&env).expect("id").as_str(),
            "33333333-3333-4333-8333-333333333333"
        );
    }
}
