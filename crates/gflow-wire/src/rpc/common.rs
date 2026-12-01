//! Values shared by the token-bearing writes.

use std::fmt;

use serde_json::{Value, json};

use crate::ProjectId;

/// The reCAPTCHA Enterprise action a write's token must be minted for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RecaptchaAction {
    /// `ogiZ0b` image generation.
    ImageGeneration,
    /// `maseQ` image upload.
    UploadImage,
    /// `YhhmEf` / `eb1hJf` video generation and `p0UkFb` upscale.
    VideoGeneration,
}

impl RecaptchaAction {
    /// The action string passed to `grecaptcha.enterprise.execute`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ImageGeneration => "IMAGE_GENERATION",
            Self::UploadImage => "UPLOAD_IMAGE",
            Self::VideoGeneration => "VIDEO_GENERATION",
        }
    }
}

/// A single-use reCAPTCHA Enterprise token (about two minutes of validity).
#[derive(Clone, PartialEq, Eq)]
pub struct RecaptchaToken(String);

impl RecaptchaToken {
    /// Wrap a minted token.
    #[must_use]
    pub fn new(token: String) -> Self {
        Self(token)
    }

    /// The raw token, for the request frame only.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for RecaptchaToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RecaptchaToken(<{} bytes>)", self.0.len())
    }
}

/// The project context every token-bearing write carries:
/// `[null, 22, null, null, null, <project>, null, null, null, null, [<token>, 1]]`.
pub(crate) fn project_context(project: &ProjectId, token: &RecaptchaToken) -> Value {
    json!([
        null,
        22,
        null,
        null,
        null,
        project.as_str(),
        null,
        null,
        null,
        null,
        [token.expose(), 1]
    ])
}

/// An upper-case UUID string from 16 random bytes, the form the app uses for client ids.
///
/// ```
/// let id = gflow_wire::rpc::new_request_id([0xab; 16]);
/// assert_eq!(id, "ABABABAB-ABAB-4BAB-ABAB-ABABABABABAB");
/// assert!(gflow_wire::is_uuid(&id));
/// ```
#[must_use]
pub fn new_request_id(bytes: [u8; 16]) -> String {
    let mut n = u128::from_be_bytes(bytes);
    n = (n & !(0xf << 76)) | (0x4 << 76); // version 4: the high nibble of byte 6
    n = (n & !(0x3 << 62)) | (0x2 << 62); // RFC 4122 variant: the top bits of byte 8
    format!(
        "{:08X}-{:04X}-{:04X}-{:04X}-{:012X}",
        n >> 96,
        (n >> 80) & 0xffff,
        (n >> 64) & 0xffff,
        (n >> 48) & 0xffff,
        n & 0xffff_ffff_ffff
    )
}
